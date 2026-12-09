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

use crate::agents::{self, Agent, AgentEvent, Options, Status};
use crate::harness;
use crate::hub::{self, About, Hub, Posted, Role, SYSTEM, cut, elapsed, for_each_mention, valid_name};
use crate::paths::Paths;
use crate::prompt::Prompt;
use crate::store::{self, HeldKind, Paid, Refusal};
use crate::{md, server};

mod ci;
mod diags;
mod gitdiff;
mod matches;
mod refs;
mod secrets;
mod setup;
mod signin;
mod term;
mod testrun;
mod tsp;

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
    SignedOut(harness::login::Provider, Result<String, String>),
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
    /// (`openai::limits::read_limits`).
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
    /// Unread in My messages: a restart keeps it so (semih #6804).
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
/// them, its answer, and the room left (task 1012), the buffer as `route`
/// compacts.
fn requested(a: &Agent, route: harness::openai::auth::Route) -> Option<Usage> {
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
    let buffer = (a.window - harness::openai::turn::compact_at(Some(a.window), route)).min(a.window.saturating_sub(input + output));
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
/// no request in this conversation (task 992).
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

#[cfg(test)]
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
    side_runs: Vec<thread::JoinHandle<()>>,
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
    /// only when a response says new ones, not each frame (task 1058).
    api_limits_line: std::cell::RefCell<Option<(harness::openai::responses::ApiLimits, String)>>,
    /// The member picked in tern's Members window, by name (none: the
    /// first): its model and effort are the window's to switch.
    crew: Option<String>,
    /// tern's Work Tape is open (the tray's Tape button).
    tape: bool,
    /// The Work Tape's first lane shown and how many fit, as it was last
    /// drawn: ↑↓, PgUp/PgDn and the wheel move the first (Fable #12).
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
    /// What the group spent on each of the last DAYS days, by date, the
    /// last the day it was read: the Spend sheet's, read at the start and
    /// as each turn ends.
    days: Vec<(chrono::NaiveDate, f64)>,
    /// The /rewind picker's picked row: a turn's index.
    rewind_pick: String,
    /// The /rewind picker asks to confirm (semih #9716): the message it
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
    /// changed (App::paid_now, task 1094).
    paying: HashMap<String, (Paid, u32)>,
    /// Counts the times a part became its member's work (Part::order).
    works: u64,
    /// Members whose turn has a done or a give-back: what they work on
    /// next starts at that turn's end (App::work_on).
    leaving: Vec<String>,
    /// The user's /assigns in a member's turn whose notice is not seen
    /// yet: member, task, and the end of that turn once it ended
    /// (task 1105).
    assigned: Vec<(String, i64, Option<store::TurnEnd>)>,
    /// Each member's last turn end in this run.
    ended: HashMap<String, store::At>,
    /// What all the members had spent at the last merge: the next one
    /// keeps what the group spent since.
    spent_merged: f64,
    checked: Option<std::time::Instant>,
    /// The 15 s git read runs on its thread: the next waits for it.
    reading_git: bool,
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
    /// they sign in again, here or outside (task 1007).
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
    logout_ask: Option<(harness::login::Provider, Instant)>,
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
/// difference of two members' totals (task 1093).
#[derive(Default)]
struct Claim {
    /// Its first claim; none when that is not known.
    at: Option<Instant>,
    /// Who holds it now, from its claim; none once given back.
    owner: Option<Part>,
    /// What the owners before spent on it, in the parts ended (App::given
    /// has those not yet).
    earlier: f64,
    /// How those parts were paid; none before the first ends (task 1094).
    paid: Option<Paid>,
    /// The turn ends between which the owners before worked on it, in
    /// those parts: their tokens, as `earlier` is their dollars.
    spans: Vec<Worked>,
    /// A part of an owner before has no price: the task's cost is not
    /// known.
    unknown: bool,
}

/// A member and two of its turn ends: what it used between them went to
/// a task (task 1103).
type Worked = (String, store::At, store::At);

/// A done waiting on a part given back (App::due).
type Due = (i64, usize, i64, Option<Priced>, Vec<Worked>);

/// A part's dollars and how they were paid.
type Priced = (f64, Paid);

/// An owner's hold of a task, from its claim. A member's turn goes to one
/// task: the one it works on, which it claimed or had sent back last of
/// those it holds not in review; the others wait (task 1103).
struct Part {
    who: String,
    /// What it had spent in all at its claim, less what it spent while the
    /// part waited.
    since: f64,
    /// How it paid then, and how many times its way to pay had changed
    /// (App::paid_now): a change since makes the part Mixed (task 1094).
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
    /// while it does: its tokens (task 1103).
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
/// `now` (App::paid_now): a change between makes it Mixed (task 1094).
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
        // the codex wrapper is no choice: its models run on OpenAI (task 1030)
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

fn sign_in_choice(id: &str) -> Option<harness::login::Provider> {
    harness::login::Provider::named(id.strip_prefix("login:")?)
}

/// Why no OpenAI model is listed, when none is: the plan's list comes
/// with a sign-in.
fn unlisted() -> Option<&'static str> {
    harness::openai::models::kept().is_empty().then_some("sign in to see the plan's models")
}

/// Whether /model and /spawn accept this choice.
fn known_model(m: &str) -> bool {
    let m = harness::openai_of(m);
    m == "default" || harness::Kind::of(Some(&m)).features().accepts(&m)
}

/// A model as the screen names it, company/model (semih #7321, #7431):
/// Claude Code's aliases are kept bare, as it takes them.
fn shown(m: &str) -> String {
    if m == "default" || m.contains('/') { m.to_owned() } else { format!("{}{m}", harness::Kind::of(Some(m)).features().prefix) }
}

/// A typed model as it is kept: anthropic/opus is Claude Code's opus, and
/// the old OpenAI alias and the wrapper's codex/X are openai/X (tasks 1030, 1039).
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

/// The effort levels a member can think at (/effort), least first; default:
/// Claude Code's own.
const EFFORTS: [&str; 6] = ["low", "medium", "high", "xhigh", "max", "default"];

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
        "clear every member's context and the stream; /clear @ann: only ann's context. A member in a turn is cleared after it; tasks, branches, spend and the board stay",
    ),
    ("/copy", "copy a recent message, or a code block, command, sha or link in it"),
    ("/uses", "how often you used each command and button, kept on this machine only; the commands never used last"),
    ("/spend", "what the group spent: in all, a merge and a task on average, the limits, each day, each member's context, who worked when"),
    ("/tape", "the Work Tape: each member's calls and each task's stages in time; a member's name opens its stream"),
    ("/help", "this list"),
    ("/quit", "stop every member and leave (Ctrl+D too)"),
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

/// Finishes the /rename a stopped collab left half done (Alice #8249):
/// its branch, worktree, env file, rows and kept members and picks all
/// under the new name. The rename, (old, new); none when none was left.
/// One that cannot be finished stops the start, its record kept for the
/// next (Alice #8271): no member starts half moved.
fn finish_rename(paths: &Paths, hub: &Hub) -> io::Result<Option<(String, String)>> {
    let Some((old, new)) = paths.pending_rename()? else {
        return Ok(None);
    };
    // its rows under the new name already when the old has none
    agents::finish_tree(paths, &old, &new)
        .and_then(|()| hub.write(|s| if s.known(&old)? { s.rename_member(&old, &new) } else { Ok(()) }).map_err(|e| e.to_string()))
        .and_then(|()| paths.rename_kept(&old, &new).map_err(|e| e.to_string()))
        .map_err(|e| io::Error::other(format!("finishing the rename of @{old} to @{new}, which collab stopped in: {e}")))?;
    paths.end_rename();
    agents::keep_renamed(paths, &old, &new);
    rename_context(paths, &old, &new);
    crate::log!("collab: finished renaming @{old} to @{new}");
    Ok(Some((old, new)))
}

/// Whether member `n` starts in plan mode: a plan of its own waits, or
/// it called plan_mode and a restart came before its plan post.
fn kept_planning(paths: &Paths, hub: &Hub, n: &str) -> bool {
    let waits = hub.write(|s| s.planning(n)).unwrap_or_else(|e| {
        crate::log!("collab: @{n}'s plan: {e}");
        false
    });
    waits || crate::paths::planning_file(&paths.data, n).exists()
}

/// Runs the screen until the user quits. Returns whether the user asked
/// for /restart.
/// The roles the person set, kept in the data, into the hub: a start does
/// it, as a test of a restarted collab does.
fn load_roles(paths: &Paths, hub: &Hub) {
    hub.set_roles(paths.roles().into_iter().filter_map(|(n, r)| Some((n, Role::parse(&r)?))).collect());
}

/// The model and effort the person picked for member `a`, before a
/// restart, and its program by them (`default`: `--model`).
fn kept_pick(a: &mut Agent, paths: &Paths, default: Option<&str>) {
    (a.model, a.effort) = paths.picks(&a.name);
    a.harness = harness::Kind::of(a.model.as_deref().or(default));
}

pub fn run(paths: Paths, mut names: Vec<String>, mut opts: Options, setup: bool) -> io::Result<bool> {
    let mut tsp = tsp::connect();
    signin::in_tern(tsp.is_some());
    let start = if setup { setup::run(tsp.as_mut())? } else { setup::Start::Claude };
    let first_model = match start {
        setup::Start::Exit => {
            if let Some(session) = tsp {
                session.close().map_err(io::Error::other)?;
            }
            return Ok(false);
        }
        setup::Start::Claude => None,
        setup::Start::OpenAi(model) => {
            names.truncate(1);
            Some(model)
        }
    };
    paths.make_data()?;
    if let Some(model) = first_model.as_deref() {
        paths.keep_picks(names.iter().map(|name| (name.as_str(), Some(model), None)))?;
    }
    opts.name = std::fs::read_to_string(paths.data.join(NAME_FILE)).ok().map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
    crate::log::to_file(&paths.data.join("collab.log"))?;
    let (hub, server) = crate::server::start(&paths)?;
    // a start that fails from here closes the database too
    let mut starting = Starting(Some(server));
    hub.load_api_spend().map_err(io::Error::other)?;
    // the kept credential's route, so a restored card has its model's
    // window on that route before its first turn (astra on task 1068)
    let _ = harness::openai::auth::effective(Some(&hub));
    let route = if hub.api_spend.is_api() { harness::openai::auth::Route::Api } else { harness::openai::auth::Route::Plan };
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
    watch_sign_in(tx.clone(), SIGN_EVERY, || (harness::login::Provider::Codex.changed_at(), harness::openai::api_key::changed_at()))?;
    // a newer release, installed in the background, hourly till one is:
    // the restart seg then offers it
    if crate::update::automatic() {
        thread::Builder::new().name("update".into()).spawn(|| {
            loop {
                match crate::update::once() {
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
            match hub.write(|s| stoolap::Result::Ok((s.turns(n, agents::CONTEXTS)?, s.turn_base(n)?))) {
                Ok((turns, base)) => {
                    a.carry(&turns, base);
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
    if let Some((head, notes)) = std::fs::read_to_string(&version).ok().and_then(|last| crate::update::news(&last, crate::update::notes)) {
        app.update_notice("news", head, notes);
    }
    let _ = std::fs::write(&version, env!("CARGO_PKG_VERSION"));
    app.read_days();
    app.reclaim();
    // a large group history: said once a start, to the person alone, not
    // to the members (task 1078)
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
    // signed out before this start: the OpenAI members wait (task 1007)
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
        eprintln!("collab: exited without a final checkpoint; the next start uses WAL recovery");
        // Dropping the last Stoolap handle would also attempt a checkpoint.
        // The terminal is already restored and the restart marker is not set.
        std::process::exit(0);
    }
    if result.is_ok() && app.restart {
        let _ = std::fs::write(app.paths.data.join(RESTARTED_FILE), app.asked.as_deref().unwrap_or_default());
        crate::agents::clean_builds(&app.paths, crate::agents::BUILD_LIMIT);
    }
    result.map(|()| app.restart)
}

/// The server while collab starts: a start that fails or panics before
/// the screen takes it stops, drains and closes it, so the database's
/// lock and checkpoint do not wait on the threads that hold the hub
/// (astra on task 1092).
struct Starting(Option<server::Server>);

impl Drop for Starting {
    fn drop(&mut self) {
        if let Some(server) = self.0.take()
            && let Err(e) = server.close()
        {
            crate::log!("collab: closing the database after a failed start: {e}");
        }
    }
}

const DRAINING: u8 = 0;
const CHECKPOINT: u8 = 1;
const ABANDONED: u8 = 2;

struct Closing {
    phase: Arc<AtomicU8>,
    result: Receiver<io::Result<()>>,
}

impl Closing {
    fn line(&self) -> &'static str {
        if self.phase.load(Ordering::Acquire) == CHECKPOINT {
            "Closing database: writing the final checkpoint…"
        } else {
            "Closing: waiting for started work to finish. Ctrl+C to exit without a checkpoint."
        }
    }

    fn abort(&self) -> bool {
        self.phase.compare_exchange(DRAINING, ABANDONED, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }

    fn wait(self) -> io::Result<()> {
        self.result.recv().map_err(io::Error::other)?
    }

    fn poll(&self) -> Option<io::Result<()>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(e) => Some(Err(io::Error::other(e))),
        }
    }
}

fn closing_abort(k: KeyEvent) -> bool {
    k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL)
}

impl App {
    fn begin_close(&mut self, mut server: server::Server) -> io::Result<Closing> {
        // what members hold stays theirs, to go on with when collab starts again
        self.sign_in = None;
        self.hub.stop();
        self.logout_stop.store(true, Ordering::Relaxed);
        let processes: Vec<_> = self.agents.iter_mut().filter_map(Agent::take_process).collect();
        let shells = std::mem::take(&mut self.shells);
        let side_runs = std::mem::take(&mut self.side_runs);
        if self.restart && !self.input.is_empty() {
            let _ = std::fs::write(self.paths.data.join(DRAFT_FILE), self.input.text());
        }
        // the stream too, also on /quit: the next start shows it again
        if let Err(e) = self.keep() {
            crate::log!("collab: keeping the stream: {e}");
        }
        // also on /quit: the next start delivers them
        if !self.held.is_empty() {
            let lines: Vec<String> = self.held.iter().filter_map(|h| serde_json::to_string(h).ok()).collect();
            let _ = std::fs::write(self.paths.data.join(WAKES_FILE), lines.join("\n"));
        }
        let (tx, result) = mpsc::channel();
        let phase = Arc::new(AtomicU8::new(DRAINING));
        let worker = phase.clone();
        thread::Builder::new().name("close".into()).spawn(move || {
            let stop = server.stop();
            let mut processes = processes;
            for p in &mut processes {
                p.kill();
            }
            let _ = crate::proc::kill_groups(&shells, false);
            for p in &mut processes {
                p.wait();
            }
            // the hub stops: each /btw kills its process and ends
            for t in side_runs {
                let _ = t.join();
            }
            let close = server.close_if(|| worker.compare_exchange(DRAINING, CHECKPOINT, Ordering::AcqRel, Ordering::Acquire).is_ok());
            let _ = tx.send(stop.and(close));
        })?;
        Ok(Closing { phase, result })
    }

    fn close_term(&mut self, term: &mut ratatui::DefaultTerminal, rx: &Receiver<Ev>, server: &mut Option<server::Server>, forced: &mut bool) -> io::Result<()> {
        let closing = self.begin_close(server.take().ok_or_else(|| io::Error::other("missing server"))?)?;
        loop {
            if let Some(result) = closing.poll() {
                return result;
            }
            if let Err(e) = term.draw(|f| f.render_widget(Paragraph::new(closing.line()).wrap(Wrap { trim: true }), f.area())) {
                return closing.wait().and(Err(e));
            }
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Ev::Key(k)) if closing_abort(k) && closing.abort() => {
                    *forced = true;
                    return Ok(());
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return closing.wait(),
                _ => {}
            }
        }
    }
}

/// The terminal's keys, pastes, clicks and wheel as events, on a thread.
fn read_keys(tx: Sender<Ev>) -> io::Result<()> {
    thread::Builder::new().name("keys".into()).spawn(move || {
        while let Ok(e) = event::read() {
            let ev = match e {
                TermEvent::Key(k) if k.kind != KeyEventKind::Release => Ev::Key(k),
                TermEvent::Paste(s) => Ev::Paste(s),
                TermEvent::Resize(..) => Ev::Redraw,
                TermEvent::Mouse(m) => match m.kind {
                    MouseEventKind::Down(MouseButton::Left) => Ev::Click(m.column, m.row),
                    MouseEventKind::ScrollUp => Ev::Scroll(-1),
                    MouseEventKind::ScrollDown => Ev::Scroll(1),
                    _ => continue,
                },
                _ => continue,
            };
            if tx.send(ev).is_err() {
                break;
            }
        }
    })?;
    Ok(())
}

/// How often `watch_sign_in` looks at the kept sign-in.
const SIGN_EVERY: Duration = Duration::from_secs(1);

/// Sends Ev::SignChanged when `stamp` (the kept sign-in's time and size)
/// changes, looked at each `every`: a sign-in or sign-out in another
/// session or the CLI moves the members without a message (task 1025).
/// One stat each time, on a thread of its own; it ends at the first change
/// after the screen has gone. The first stamp is read here, before it
/// returns: a change made after that is seen, however late the thread
/// starts (astra #10914).
fn watch_sign_in<T: PartialEq + Send + 'static>(tx: Sender<Ev>, every: Duration, stamp: impl Fn() -> T + Send + 'static) -> io::Result<()> {
    let mut last = stamp();
    thread::Builder::new().name("sign-in".into()).spawn(move || {
        loop {
            thread::sleep(every);
            let now = stamp();
            if now != last {
                last = now;
                if tx.send(Ev::SignChanged).is_err() {
                    break;
                }
            }
        }
    })?;
    Ok(())
}

fn forward<T: Send + 'static>(rx: Receiver<T>, tx: Sender<Ev>, f: impl Fn(T) -> Ev + Send + 'static) {
    thread::spawn(move || {
        for v in rx {
            if tx.send(f(v)).is_err() {
                break;
            }
        }
    });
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

/// What member `a` spent: dollars, or for a Codex member its plan, whose
/// share /spend's Codex limits show; before it, the dollars of one moved
/// there from another company's model, which the total counts.
fn spent(a: &Agent) -> String {
    let mut s = match a.harness.features().plan_price {
        Some(plan) if a.cost() >= 0.005 => format!("${:.2} + {plan}", a.cost()),
        // An OpenAI member's tokens and plan both appear in the Spend sheet.
        Some(plan) => plan.to_owned(),
        None => format!("${:.2}", a.cost()),
    };
    if let Some(used) = requests(a) {
        if !s.is_empty() {
            s.push_str(" · ");
        }
        s.push_str(&used);
    }
    s
}

/// An API key's limits as a response's head said them: "tokens 963k of
/// 1M left · resets in 2s · requests 4,999 of 5,000 left". A reset under
/// half a second is left out (task 1058).
fn api_limit_words(limits: &harness::openai::responses::ApiLimits) -> String {
    use std::fmt::Write as _;
    let mut words = String::new();
    let tokens = [("tokens", limits.tokens), ("project tokens", limits.project_tokens)].map(|(name, l)| (name, l, short_count as fn(u64) -> String));
    for (name, l, n) in tokens.into_iter().chain([("requests", limits.requests, grouped as fn(u64) -> String)]) {
        let sep = if words.is_empty() { "" } else { " · " };
        let _ = match (l.remaining, l.limit) {
            (Some(left), Some(limit)) => write!(words, "{sep}{name} {} of {} left", n(left), n(limit)),
            (Some(left), None) => write!(words, "{sep}{name} {} left", n(left)),
            (None, Some(limit)) => write!(words, "{sep}{name} limit {}", n(limit)),
            _ => continue,
        };
        let secs = l.reset.map_or(0, |r| r.as_secs_f64().round() as u64);
        let _ = match secs {
            0 => Ok(()),
            1..60 => write!(words, " · resets in {secs}s"),
            60..3600 => write!(words, " · resets in {}m {}s", secs / 60, secs % 60),
            _ => write!(words, " · resets in {}h {}m", secs / 3600, secs % 3600 / 60),
        };
    }
    words
}

/// Fewer than a tenth of the key's tokens are left.
fn api_tokens_low(limits: &harness::openai::responses::ApiLimits) -> bool {
    matches!((limits.tokens.remaining, limits.tokens.limit), (Some(left), Some(limit)) if left.saturating_mul(10) < limit)
}

/// A count of tokens, short: "950", "962k", "1M", "1.5M".
fn short_count(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{}k", n / 1000),
        _ => {
            let m = format!("{:.1}", n as f64 / 1e6);
            format!("{}M", m.strip_suffix(".0").unwrap_or(&m))
        }
    }
}

/// A count with a comma each three digits: "4,999".
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(d);
    }
    out
}

/// A member's context on Spend's Members row: "2% · 23k of 1.1m tokens"
/// once its window and tokens are known, the share first (task 1068).
fn spend_context(a: &Agent) -> String {
    match context_span(a.context, a.window) {
        _ if a.window == 0 => "context unknown".into(),
        Some((share, _)) => format!("{share} · {} tokens", of_window(a)),
        None => format!("{} tokens", of_window(a)),
    }
}

fn api_estimate(estimate: harness::openai::pricing::Estimate) -> String {
    if estimate.requests == 0 {
        return "no recorded requests".into();
    } else if estimate.unpriced == estimate.requests {
        return "price unknown".into();
    }
    let cents = estimate.whole_cents();
    let amount =
        if cents == 0 && estimate.dollars() > 0.0 { "less than $0.01 recorded".into() } else { format!("at least ${}.{:02}", cents / 100, cents % 100) };
    if estimate.unpriced > 0 { format!("{amount} · {} unpriced", estimate.unpriced) } else { amount }
}

const API_EXCLUSIONS: &str = "List-price estimate excludes unpriced models, web search fees, and image charges.";
const API_LONG_CONTEXT: &str = "The estimate also excludes the long-context surcharge.";
/// Spend's OpenAI line while a member is on the ChatGPT plan now; an
/// earlier plan request does not keep it (task 1100).
const PLAN_USAGE: &str = "ChatGPT plan · subscription";

/// An OpenAI member's session's tokens and requests, as its card and the
/// Spend sheet say them; none before its first request (task 966).
fn requests(a: &Agent) -> Option<String> {
    let [requests, input, cached, output] = a.tokens;
    // the count last: a narrow line cuts it before the tokens
    let calls = if requests == 1 { "request" } else { "requests" };
    (requests > 0).then(|| format!("{} in, {} cached, {} out in {} {calls}", count(input), count(cached), count(output), count(requests)))
}

/// How an OpenAI member's usage limit's name starts (task 980).
const OPENAI_LIMIT: &str = crate::harness::openai::responses::LIMIT;

/// How a limit the codex program read starts (semih #7493).
const CODEX_LIMIT: &str = "codex_";

/// The usage limits Spend shows: a window the codex program read only when
/// no OpenAI answer said the same window, as both are the ChatGPT plan's
/// (task 1039; astra: the other windows stay).
fn shown_limits(limits: &[agents::Limit]) -> impl Iterator<Item = &agents::Limit> {
    limits.iter().filter(|l| {
        let Some(window) = l.name.strip_prefix(CODEX_LIMIT) else { return true };
        !limits.iter().any(|n| n.name.strip_prefix(OPENAI_LIMIT) == Some(window))
    })
}

/// The ChatGPT plan's usage on an OpenAI member's card, "plan 5-hour 12% ·
/// 7-day 40% · resets at 14:30" (the reset of the window used most), as
/// a OpenAI answer's head said it (task 980); none until one says it. A
/// Codex member's limits are not its: they can be another account's
/// (astra #10149).
fn plan_words(a: &Agent, limits: &[agents::Limit]) -> Option<String> {
    if a.harness != harness::Kind::OpenAi {
        return None;
    }
    let mut words = String::new();
    let mut most: Option<&agents::Limit> = None;
    for l in limits.iter().filter(|l| l.name.starts_with(OPENAI_LIMIT)) {
        words.push_str(&format!("{} {} {:.0}%", if words.is_empty() { "plan" } else { " ·" }, limit_window(&l.name).1, l.used * 100.0));
        most = most.filter(|m| m.used >= l.used).or(Some(l));
    }
    let most = most?;
    if most.resets > 0 {
        words.push_str(&format!(" · resets {}", resets_at(most.resets)));
    }
    Some(words)
}

/// An OpenAI member's card as it was before a restart, until its first turn
/// after it: its session's context after its last answered request of the
/// conversation, of its model's window, and its session's requests (task
/// 966). Others' come with their turns. The window is its model's on
/// `route`, the kept credential's.
fn openai_card(a: &mut Agent, hub: &Hub, default: Option<&str>, route: harness::openai::auth::Route) {
    let Some(session) = a.session.clone().filter(|_| a.harness == harness::Kind::OpenAi) else { return };
    a.window = harness::openai::member::window(a.model.as_deref().or(default).unwrap_or_default(), route);
    let after = counted_to(a, &session);
    let (new, last) = hub.write(|s| stoolap::Result::Ok((s.requests_in(&session, after)?, s.last_in(&session)?))).unwrap_or_default();
    add_requests(a, &session, new);
    (a.last_compact, a.last, a.last_at) = (last.compact, last.tokens, last.at);
    a.context = crate::store::context_of(last);
    kept_prompt(a, hub, &session);
}

/// Reads `session`'s kept prompt into `a.prompt_tokens`, its size: once a
/// session, and again after a compaction, when the prompt may change
/// (fable #10612).
fn kept_prompt(a: &mut Agent, hub: &Hub, session: &str) {
    if !a.last_compact && a.prompt_tokens.as_ref().is_some_and(|p| p.0 == session) {
        return;
    }
    // a session from before prompts were kept (950) has none: read once too
    if let Ok(kept) = hub.write(|s| s.prompt_of(session)) {
        let parts = kept.map_or([0; 4], |(text, tools)| harness::openai::member::prompt_tokens(&text, tools));
        a.prompt_tokens = Some((session.to_owned(), parts));
    }
}

/// The id of the last request of `session` that `a`'s tokens count: 0 for
/// none or another session's (task 1004).
fn counted_to(a: &Agent, session: &str) -> i64 {
    a.tokens_to.as_ref().filter(|t| t.0 == session).map_or(0, |t| t.1)
}

/// Adds `session`'s requests after counted_to, up to request `to`, to
/// `a`'s tokens.
fn add_requests(a: &mut Agent, session: &str, (to, new): (i64, [u64; 4])) {
    match &mut a.tokens_to {
        Some((s, last)) if s == session => {
            *last = to;
            for (t, n) in a.tokens.iter_mut().zip(new) {
                *t += n;
            }
        }
        _ => (a.tokens_to, a.tokens) = (Some((session.to_owned(), to)), new),
    }
}

/// A count of tokens, short: "950", "12K", "3.4M".
fn count(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{}K", n / 1000),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

/// A usage limit's window as said, by its company: "five_hour" is "Claude
/// 5-hour"; the ChatGPT plan's, an OpenAI member's "openai_five_hour"
/// (task 980) and the codex program's "codex_five_hour" (semih #7493),
/// "OpenAI 5-hour" (task 1039).
fn limit_name(name: &str) -> String {
    let (company, window) = limit_window(name);
    format!("{company} {window}")
}

fn limit_window(name: &str) -> (&'static str, String) {
    let (company, name) = match name.strip_prefix(CODEX_LIMIT).or_else(|| name.strip_prefix(OPENAI_LIMIT)) {
        Some(n) => ("OpenAI", n),
        None => ("Claude", name),
    };
    let window = match name {
        "five_hour" => "5-hour".into(),
        "seven_day" => "7-day".into(),
        "seven_day_overage_included" => "7-day included overage".into(),
        _ => name.replace('_', " "),
    };
    (company, window)
}

/// When a usage limit resets (unix seconds), local time: its time within a
/// day, its weekday and time after.
fn resets_at(secs: i64) -> String {
    let Some(at) = chrono::DateTime::from_timestamp(secs, 0) else { return "later".into() };
    let at = at.with_timezone(&chrono::Local);
    let fmt = if at - chrono::Local::now() < chrono::TimeDelta::hours(24) { "at %H:%M" } else { "%a %H:%M" };
    at.format(fmt).to_string()
}

/// Whether a Claude Code member pays by an API key, as its process said
/// at its start; a member not started yet is not (task 1072).
fn claude_on_api_key(a: &Agent) -> bool {
    a.harness == harness::Kind::Claude && a.init.as_ref().is_some_and(agents::Init::on_api_key)
}

/// Spend's line where the Claude limits would be, when every started
/// Claude member pays by an API key: Claude Code sends its limits
/// (`rate_limit_event`) only on a subscription (task 1072).
/// It sits under the Claude heading (task 1100).
const CLAUDE_NO_LIMITS: &str = "API key: Claude Code sends no limit data on this route";

/// Whether Spend says CLAUDE_NO_LIMITS in place of the Claude limit rows.
fn claude_limits_unknown(members: &[&Agent]) -> bool {
    let mut started = members.iter().filter(|a| a.harness == harness::Kind::Claude && a.init.is_some()).peekable();
    started.peek().is_some() && started.all(|a| claude_on_api_key(a))
}

/// The start's line when the group has more than store::MESSAGES_WARN
/// messages (task 1078).
fn many_messages(n: i64) -> Option<String> {
    (n > crate::store::MESSAGES_WARN)
        .then(|| format!("The group has {n} messages. collab deletes none of them; `collab doctor` shows the size of the database."))
}

/// Sets the terminal's title; not from tests, which run in someone's terminal.
fn set_title(t: &str) {
    if !cfg!(test) {
        let _ = crossterm::execute!(io::stdout(), crossterm::terminal::SetTitle(t));
    }
}

impl App {
    fn uses_api(&self, a: &Agent) -> bool {
        a.harness == harness::Kind::OpenAi && self.hub.api_spend.is_api()
    }

    fn route(&self, a: &Agent) -> harness::openai::auth::Route {
        if self.uses_api(a) { harness::openai::auth::Route::Api } else { harness::openai::auth::Route::Plan }
    }

    fn openai_limits(&self, a: &Agent) -> Option<String> {
        if !self.uses_api(a) {
            return plan_words(a, &self.limits);
        }
        let model = a.model.as_deref().or(self.opts.model.as_deref()).or(a.init.as_ref().map(|i| i.model.as_str()))?;
        let model = model.strip_prefix("openai/").unwrap_or(model);
        let words = api_limit_words(&self.hub.api_spend.limits(&a.name, model)?);
        (!words.is_empty()).then(|| format!("API limits · {words}"))
    }

    /// Spend's one line of the key's limits, from the newest response of
    /// any member, and whether its tokens run low.
    fn api_limits_line(&self) -> Option<(String, bool)> {
        let limits = self.hub.api_spend.latest()?;
        let mut held = self.api_limits_line.borrow_mut();
        if held.as_ref().is_none_or(|(l, _)| *l != limits) {
            *held = Some((limits, api_limit_words(&limits)));
        }
        let words = &held.as_ref()?.1;
        (!words.is_empty()).then(|| (words.clone(), api_tokens_low(&limits)))
    }

    /// A member's one Spend value: what it spent, then how it paid, as
    /// "$90.29 · on API key", "$90.29 + plan", "$1.20 API + plan", "API · price unknown",
    /// "at least $1.20 API + plan · 1 unpriced" or "ChatGPT plan" (task 1058).
    fn spend_member_value(&self, a: &Agent) -> String {
        if a.harness != harness::Kind::OpenAi {
            // Claude Code's own dollars, sessions before included: their
            // route is not kept, so the key shows as the route now
            let api = if claude_on_api_key(a) { " · on API key" } else { "" };
            return format!("${:.2}{api}", a.cost());
        }
        let total = self.hub.api_spend.member(&a.name);
        let mut parts = Vec::new();
        if a.cost() >= 0.005 {
            parts.push(format!("${:.2}", a.cost()));
        }
        let api = total.api;
        if api.requests > 0 || self.uses_api(a) {
            let cents = api.whole_cents();
            // with unpriced requests the dollars are a lower bound, never the whole cost
            let least = if api.unpriced > 0 { "at least " } else { "" };
            parts.push(if api.requests == api.unpriced || (cents == 0 && api.unpriced > 0) {
                "API".into()
            } else if cents == 0 {
                "<$0.01 API".into()
            } else {
                format!("{least}${}.{:02} API", cents / 100, cents % 100)
            });
        }
        // a member with no request yet is on the login it would use
        if total.plan_requests > 0 || (api.requests == 0 && !self.uses_api(a)) {
            parts.push("plan".into());
        }
        let value = match parts.as_slice() {
            [only] if only == "plan" => "ChatGPT plan".into(),
            _ => parts.join(" + "),
        };
        match api.unpriced {
            0 => value,
            n if n == api.requests => format!("{value} · price unknown"),
            n => format!("{value} · {n} unpriced"),
        }
    }

    fn spend_api(&self, a: &Agent) -> Option<String> {
        let estimate = self.hub.api_spend.member(&a.name).api;
        (estimate.requests > 0 || self.uses_api(a)).then(|| api_estimate(estimate))
    }

    fn spend_plan_active(members: &[&Agent], api_active: bool) -> bool {
        !api_active && members.iter().any(|a| a.harness == harness::Kind::OpenAi)
    }

    fn spend_members(&self) -> Vec<(usize, &Agent)> {
        let mut members: Vec<_> = self.agents.iter().enumerate().filter(|(_, a)| !a.removed).collect();
        members.sort_unstable_by(|(_, a), (_, b)| {
            a.harness
                .features()
                .plan_price
                .is_some()
                .cmp(&b.harness.features().plan_price.is_some())
                .then_with(|| b.cost().total_cmp(&a.cost()))
                .then_with(|| a.name.cmp(&b.name))
        });
        members
    }

    fn toggle_spend_detail(&mut self, i: usize) {
        if matches!(self.panel, Some((Panel::Spend, _))) && self.agents.get(i).is_some_and(|a| !a.removed && a.tokens[0] > 0) {
            self.spend_detail = (self.spend_detail != Some(i)).then_some(i);
        }
    }

    fn next_spend_detail(&mut self, back: bool) {
        let mut rows: Vec<_> = self.spend_members().into_iter().enumerate().filter_map(|(n, (i, a))| (a.tokens[0] > 0).then_some((n, i))).collect();
        if back {
            rows.reverse();
        }
        if !rows.is_empty() {
            let at = rows.iter().position(|&(_, i)| Some(i) == self.spend_detail);
            let (line, i) = rows[at.map_or(0, |n| (n + 1) % rows.len())];
            self.spend_detail = Some(i);
            self.panel = Some((Panel::Spend, self.spend_list_top.get().saturating_add(line as u16)));
        }
    }

    /// The tab shows the terminal's title, else the command line: the
    /// person's /rename name, else what a member's `title` named the
    /// session by its work, else Collab; in tern and
    /// outside it.
    fn retitle(&mut self) {
        let title = match &self.opts.name {
            Some(n) => n.clone(),
            None => std::fs::read_to_string(self.paths.data.join(TITLE_FILE))
                .ok()
                .map(|t| t.trim().to_owned())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "collab".into()),
        };
        if title != self.title {
            set_title(&title);
            self.title = title;
        }
    }

    fn run(&mut self, term: &mut ratatui::DefaultTerminal, rx: &Receiver<Ev>) -> io::Result<()> {
        // in tern, what collab waits on shows in its tab, inbox and Agents widget
        let tern = std::env::var_os("TERM_PROGRAM").is_some_and(|t| t == "tern");
        let (mut reported, mut status, mut scratch) = (String::new(), String::new(), String::new());
        while !self.quit {
            self.poll_sign_in();
            self.tick_api_waits();
            self.publish();
            if tern {
                self.program_status(&mut status, &mut scratch);
                if status != reported {
                    let mut out = io::stdout();
                    let _ = out.write_all(status.as_bytes());
                    let _ = out.flush();
                    std::mem::swap(&mut status, &mut reported);
                }
            }
            if self.checked.is_none_or(|t| t.elapsed() > Duration::from_secs(15)) {
                self.announce_update();
                self.refresh_git();
                self.retitle();
                // kept as it goes too, so a crash loses no more than this
                let _ = self.keep();
                self.checked = Some(std::time::Instant::now());
            }
            // My messages closed, however: it opens on its list again
            if !matches!(self.panel, Some((Panel::Inbox, _))) && self.reading.take().is_some() {
                self.left_post();
            }
            // a note half written goes with the Diff or Plan panel, the
            // draft back, as in tern (Fable #11)
            if !matches!(self.panel, Some((Panel::Diff | Panel::Plan, _))) {
                self.drop_note();
            }
            term.draw(|f| self.draw(f))?;
            // a working member's spinner and turn time move on their own,
            // and a check's bar
            // the welcome's logo blooms in frames of 34ms
            let bloom = self.blooming().is_some();
            let ev = if self.sign_in.is_some() || self.agents.iter().any(|a| a.since.is_some()) || !self.hub.checks().is_empty() || bloom {
                // the spinner's comet steps a dot each 100ms
                match rx.recv_timeout(Duration::from_millis(if bloom { 34 } else { 100 })) {
                    Ok(ev) => ev,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        // a waiting restart gives up on time, with no event
                        self.restart_if_idle();
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            } else {
                let Ok(ev) = rx.recv() else { break };
                ev
            };
            self.handle(ev);
            // take everything already waiting before drawing again
            while let Ok(ev) = rx.try_recv() {
                self.handle(ev);
                if self.quit {
                    break;
                }
            }
            self.restart_if_idle();
        }
        if tern {
            let _ = io::stdout().write_all(b"\x1b]7501;state=idle:app=collab\x1b\\");
        }
        Ok(())
    }

    /// Writes the OSC 7501 program status report to `out`: blocked on a
    /// permission ask, a plan or a message for the person, working while a member
    /// works, else idle. Its message is base64, as the protocol has it.
    fn program_status(&self, out: &mut String, msg: &mut String) {
        use std::fmt::Write as _;
        msg.clear();
        let state = if let Some(&i) = self.asks.front() {
            let e = &self.entries[i];
            let _ = write!(msg, "@{} asks: {}", e.who, e.text.lines().next().unwrap_or(""));
            "blocked:kind=permission"
        } else if let Some(p) = (0..self.entries.len()).rev().find(|&p| self.plan_waiting(p)) {
            // an approval, as a member's ask is, not one more message
            let e = &self.entries[p];
            let _ = write!(msg, "@{}'s plan #{} waits for your approval", e.who, e.post);
            "blocked:kind=permission"
        } else if !self.unread.is_empty() {
            let n = self.unread.len();
            let _ = write!(msg, "{n} message{} for you", if n == 1 { "" } else { "s" });
            "blocked:kind=question"
        } else if self.agents.iter().any(|a| a.since.is_some()) {
            for a in self.agents.iter().filter(|a| a.since.is_some()) {
                let _ = write!(msg, "@{} ", a.name);
            }
            msg.push_str("working");
            "working"
        } else {
            "idle"
        };
        out.clear();
        out.push_str("\x1b]7501;state=");
        out.push_str(state);
        out.push_str(":app=collab");
        if let Some(n) = &self.opts.name {
            out.push_str(":title=");
            base64(n, out);
        }
        if !msg.is_empty() {
            // the protocol takes at most 2048 bytes
            let mut end = msg.len().min(1024);
            while !msg.is_char_boundary(end) {
                end -= 1;
            }
            out.push_str(":msg=");
            base64(&msg[..end], out);
        }
        out.push_str("\x1b\\");
    }

    fn push(&mut self, mut e: Entry) -> usize {
        // no key on screen; the person's own message keeps its detail, which
        // taking it back puts in the composer again
        e.text = secrets::mask(&e.text);
        if e.kind != Kind::Mine {
            e.detail = secrets::mask(&e.detail);
        }
        // drop the oldest half
        if self.entries.len() >= MAX_ENTRIES {
            self.drop_oldest(MAX_ENTRIES / 2);
        }
        self.entries.push(e);
        self.entries.len() - 1
    }

    /// Drops the oldest `n` entries, but never a pending ask or what follows
    /// it: its member waits on it; indexes held elsewhere move down with them.
    fn drop_oldest(&mut self, n: usize) {
        let cut = self.asks.iter().copied().fold(n, usize::min);
        if cut > 0 {
            self.entries.drain(..cut);
            self.tools.retain(|_, i| {
                *i = i.wrapping_sub(cut);
                *i < MAX_ENTRIES
            });
            self.unread.retain_mut(|i| {
                *i = i.wrapping_sub(cut);
                *i < MAX_ENTRIES
            });
            self.opened.retain_mut(|i| {
                *i = i.wrapping_sub(cut);
                *i < MAX_ENTRIES
            });
            self.asks.retain_mut(|i| {
                *i = i.wrapping_sub(cut);
                *i < MAX_ENTRIES
            });
            for t in &mut self.turns {
                t.1 = t.1.and_then(|i| i.checked_sub(cut));
            }
            for r in self.runs.iter_mut().chain(&mut self.live) {
                *r = r.and_then(|i| i.checked_sub(cut));
            }
            self.sel = self.sel.and_then(|s| s.checked_sub(cut));
            self.reading = self.reading.and_then(|r| r.checked_sub(cut));
            self.detail = self.detail.and_then(|(d, s)| d.checked_sub(cut).map(|d| (d, s)));
            self.plan = self.plan.take().and_then(|(i, notes)| Some((i.checked_sub(cut)?, notes)));
        }
    }

    fn entry(&mut self, who: &str, agent: Option<usize>, kind: Kind, text: String, detail: String) -> usize {
        let attempt =
            if matches!(kind, Kind::Text | Kind::Thinking | Kind::Tool(_)) && agent.and_then(|i| self.agents.get(i)).is_some_and(|a| a.api_attempt.is_some()) {
                AttemptLine::Pending
            } else {
                AttemptLine::Kept
            };
        self.push(Entry {
            at: now(),
            who: who.to_owned(),
            agent,
            kind,
            text,
            detail,
            ask: None,
            fold: false,
            hidden: false,
            attempt,
            run: 0,
            diff: Vec::new(),
            since: Instant::now(),
            topic: String::new(),
            about: About::default(),
            took: None,
            post: 0,
            tests: None,
            diffs: Vec::new(),
            ci: None,
            diags: None,
            matches: None,
            sub: None,
            bg: None,
            call: String::new(),
            under: String::new(),
        })
    }

    /// What a member's turn did, once it ends: how long, how many tool
    /// calls, the files it changed; none for a turn without a call. Its
    /// detail holds the numbers, then the files, a line each, for tern;
    /// `verb` how it ended: finished, stopped or failed.
    fn turn_receipt(&mut self, i: usize, since: Instant, verb: &str) {
        let mut calls = 0;
        let mut files: Vec<&str> = Vec::new();
        for e in
            self.entries.iter().rev().take_while(|e| e.since >= since).filter(|e| e.agent == Some(i) && e.under.is_empty() && matches!(e.kind, Kind::Tool(_)))
        {
            calls += 1;
            let (tool, rest) = e.text.split_once(' ').unwrap_or((&e.text, ""));
            let file = rest.split("  +").next().unwrap_or_default();
            if matches!(tool, "Edit" | "MultiEdit" | "Write" | "NotebookEdit") && !file.is_empty() && !files.contains(&file) {
                files.push(file);
            }
        }
        if calls == 0 {
            return;
        }
        let numbers = format!("{} · {calls} tool call{}", elapsed(since.elapsed()), if calls == 1 { "" } else { "s" });
        let changed = if files.is_empty() {
            String::new()
        } else {
            format!("changed {}", files.iter().rev().map(|f| f.rsplit('/').next().unwrap_or(f)).collect::<Vec<_>>().join(", "))
        };
        let name = self.agents[i].name.clone();
        let text = [format!("@{name} {verb} · {numbers}"), changed.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
        let ix = self.entry(&name, Some(i), Kind::Info, text, format!("{numbers}\n{changed}"));
        self.entries[ix].topic = if verb == "finished" { "receipt".into() } else { format!("receipt {verb}") };
    }

    fn info(&mut self, text: String) {
        self.entry("collab", None, Kind::Info, text, String::new());
    }

    /// The Spend sheet's days, read as collab starts.
    fn read_days(&mut self) {
        match self.hub.write(|s| s.days(DAYS)) {
            Ok(days) => {
                let today = chrono::Local::now().date_naive();
                self.days = days.into_iter().enumerate().map(|(i, d)| (today - chrono::Days::new((DAYS - 1 - i) as u64), d)).collect();
            }
            Err(e) => crate::log!("collab: the days' spend: {e}"),
        }
    }

    /// Counts one use of a command or button of the person's.
    fn used(&self, name: &str) {
        if let Err(e) = self.hub.write(|s| s.used(name)) {
            crate::log!("collab: counting {name}: {e}");
        }
    }

    /// /uses: what the person used, the most first, then the commands
    /// never used.
    fn uses(&mut self) {
        let uses = match self.hub.write(|s| s.uses()) {
            Ok(u) => u,
            Err(e) => return self.error(format!("database error: {e}")),
        };
        let used = uses.iter().map(|(name, n)| format!("{name} {n}")).collect::<Vec<_>>().join(" · ");
        let never: Vec<&str> = COMMANDS.iter().filter_map(|(c, _)| c.split(' ').next()).filter(|c| !uses.iter().any(|(name, _)| name == c)).collect();
        self.info(format!("Used: {used}\nNever used: {}", never.join(", ")));
    }

    /// A notice of collab's own release, as omp's: "update", a newer one
    /// installed; "news", the first start on one, its notes the detail.
    fn update_notice(&mut self, topic: &str, text: String, detail: String) {
        let ix = self.entry("collab", None, Kind::Info, text, detail);
        self.entries[ix].topic = topic.into();
    }

    /// The release the background update installed, said once in the stream.
    fn announce_update(&mut self) {
        if let Some(v) = crate::update::announce() {
            self.update_notice("update", format!("Update installed · collab {} is ready: /restart to use it", crate::update::shown(v)), String::new());
        }
    }

    fn bell(&self) {
        if self.quiet {
            return;
        }
        let mut out = io::stdout();
        let _ = out.write_all(b"\x07");
        let _ = out.flush();
    }

    fn error(&mut self, text: String) {
        self.entry("collab", None, Kind::Error, text, String::new());
    }

    fn handle(&mut self, ev: Ev) {
        match ev {
            Ev::SignedOut(provider, got) => self.signed_out_ended(provider, got),
            Ev::SignChanged => {
                // a sign-in outside may bring the plan's list, before what
                // waited starts the members moved off the wrapper
                self.fit_openai();
                self.sign_state();
            }
            Ev::Built(Ok(())) => {
                if !self.sign_in.as_ref().is_some_and(|group| group.window.using_api_key()) {
                    self.sign_in = None;
                }
                self.building = false;
                if self.asked.is_some() {
                    self.waiting = true;
                    self.hub.set_restarting(true);
                    self.info("built; collab restarts once every member's turn has ended".into());
                } else {
                    self.restart = true;
                    self.quit = true;
                }
            }
            Ev::Built(Err(out)) => {
                self.building = false;
                if let Some(who) = self.asked.take() {
                    let tail: Vec<&str> = out.lines().rev().take(20).collect();
                    let body = format!(
                        "@{who} the build for your restart failed; collab goes on as it is:\n{}",
                        tail.into_iter().rev().collect::<Vec<_>>().join("\n")
                    );
                    let _ = self.hub.notice_to("restart", &body, Some(&who), About::of(&who, None, Some("restart.failed")));
                }
                // the person's /restart over a member's waiting one: neither restarts now
                if self.waiting {
                    self.waiting = false;
                    self.hub.set_restarting(false);
                    self.waited = None;
                    if !self.paused {
                        self.deliver_held();
                    }
                }
                self.entry(SYSTEM, None, Kind::Error, "/restart: the build failed; collab goes on as it is (Enter shows why)".into(), out);
            }
            // as in tern: ↑↓ walk what was sent, Alt+↑ takes back a queued
            // post; Shift+↑↓ and PgUp/PgDn pick an entry
            Ev::Key(k) => {
                if self.sign_in.is_some() || (!self.edit_queued(&k) && !self.recall(&k)) {
                    self.key(k)
                }
            }
            Ev::Click(column, row) => self.click(Position { x: column, y: row }),
            // the Work Tape over the screen takes the wheel, a lane a step
            Ev::Scroll(by) if self.tape => self.scroll_tape(by),
            // where a panel has a row picked the wheel moves it as ↑↓ do,
            // to that panel's own end, not another's (Fable #8; the Diff
            // panel's change did not scroll, semih #6133): 3 lines a step
            // in a change or a plan, a row in a list
            Ev::Scroll(by)
                if !self.tern
                    && match self.panel {
                        Some((Panel::Diff | Panel::Plan, _)) => self.noting.is_none(),
                        Some((Panel::Members | Panel::Model(_) | Panel::Effort(_) | Panel::Rewind(_), _)) => true,
                        Some((Panel::Inbox, _)) => self.reading.is_none(),
                        _ => false,
                    } =>
            {
                let lines = if matches!(self.panel, Some((Panel::Diff | Panel::Plan, _))) { 3 } else { 1 };
                for _ in 0..by.unsigned_abs() * lines {
                    self.key(KeyEvent::from(if by < 0 { KeyCode::Up } else { KeyCode::Down }));
                }
            }
            Ev::Scroll(by) => match &mut self.panel {
                // a member's sheet counts up from its newest, as does a
                // conversation in My messages (Fable #5)
                Some((open, scroll))
                    if !self.tern && (matches!(open, Panel::Member(_) | Panel::Steps) || (*open == Panel::Inbox && self.reading.is_some())) =>
                {
                    *scroll = scroll.saturating_add_signed(-by as i16 * 3).min(self.panel_end.get())
                }
                Some((_, scroll)) => *scroll = scroll.saturating_add_signed(by as i16 * 3).min(self.panel_end.get()),
                // an entry's box scrolls as its arrows do
                None if self.detail.is_some() => self.scroll_detail(by * 3),
                // the wheel moves the stream three rows a step, as a
                // terminal's scrollback; down at its end it goes on with
                // the selection, to the newest
                None => match self.lift.get() {
                    0 if by > 0 => {
                        self.view.set(None);
                        self.select(by * 3)
                    }
                    lift => self.lift.set(lift.saturating_add_signed(-by * 3)),
                },
            },
            Ev::Paste(s) if self.sign_in.is_some() => {
                if let Some(group) = &mut self.sign_in {
                    group.window.paste(s);
                }
            }
            Ev::Paste(s) if harness::login::Provider::is_return_address(&s) => self.error(harness::login::CLOSED_ADDRESS.into()),
            Ev::Paste(s) => {
                // terminals paste line ends as \r, as insert_str mends them
                let s = s.replace("\r\n", "\n").replace('\r', "\n");
                match image_path(&s) {
                    Some(path) => {
                        let name = Path::new(&path).file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
                        let mark = format!("[image {name}]");
                        self.input.insert_str(&mark);
                        self.pasted.push((mark, format!("[image: {path} (open it with Read)]")));
                    }
                    // a long text fits the composer as a short mark, as in
                    // Claude Code
                    None if s.lines().count() > PASTE_LINES || s.len() > PASTE_BYTES => {
                        let n = self.pasted.iter().filter(|(m, _)| m.starts_with("[Pasted")).count() + 1;
                        let lines = s.lines().count();
                        let mark =
                            if lines > 1 { format!("[Pasted text #{n} +{lines} lines]") } else { format!("[Pasted text #{n} {} chars]", s.chars().count()) };
                        self.input.insert_str(&mark);
                        self.pasted.push((mark, s));
                    }
                    None => self.input.insert_str(&s),
                }
                self.sel = None;
            }
            Ev::Redraw => {}
            Ev::Pr(url, read) => {
                self.pr_reading.remove(&url);
                if let Some(read) = read {
                    self.pr_seen.insert(url, read);
                }
            }
            Ev::Refs(read) => {
                let mut c = self.gh_refs.borrow_mut();
                (c.refs, c.read_at, c.reading) = (read, Some(std::time::Instant::now()), false);
            }
            // read again while the shell waits on it; a shell ended leaves
            Ev::Run(r, args, jobs) => {
                let waits = self.agents.iter().any(|a| a.jobs.iter().any(|j| format!("{}/{}", a.name, j.id) == r));
                if !waits {
                    self.watched.remove(&r);
                    return;
                }
                if jobs.is_some() {
                    self.watched.insert(r.clone(), jobs);
                }
                self.read_run(r, args, RUN_EVERY);
            }
            Ev::Btw(name, question, answer) => self.btw_answer(&name, question, answer),
            Ev::CodexLimits(limits) => self.take_limits(limits),
            Ev::CodexMissing => self.codex_missing = true,
            // its card, unless it was dropped as the stream grew
            Ev::Shell(id, ok, mut text) => {
                self.shells.retain(|pid| id != format!("$ {pid}"));
                if self.stopped.remove(&id) && !text.starts_with("stopped") {
                    text = format!("stopped\n{}", text.split_once('\n').map_or("", |(_, out)| out));
                }
                if let Some(ix) = self.tools.remove(&id) {
                    self.tool_ended(ix, !ok, &text);
                }
            }
            Ev::Post(p) => self.posted(p),
            Ev::Agent(i, e) => self.agent_event(i, e),
            // as Retry, unless the person pressed it or a turn ended since
            Ev::Retry(name, n) => {
                if self.retries.get(&name) == Some(&n)
                    && let Some(i) = agents::find(&self.agents, &name)
                    && !self.agents[i].limited
                    && let Some(ix) = self.entries.iter().rposition(|e| e.agent == Some(i))
                {
                    self.retry(ix);
                }
            }
            // idle since, its cache about to end: a big context is compacted
            // while it is warm, at a boundary as at a turn's end
            Ev::Idle(name, at) => {
                if let Some(i) = agents::find(&self.agents, &name)
                    && self.agents[i].status == Status::Idle
                    && self.agents[i].cache.is_some_and(|(t, _)| t == at)
                    && self.agents[i].context >= IDLE_COMPACT_AT
                    && !self.waiting
                    && !self.paused
                    && !self.works_on(&name)
                    && let Err(e) = self.agents[i].compact()
                {
                    self.error(format!("could not reach @{name}: {e}"));
                }
            }
            Ev::Joined(i, started) => self.joined(i, started),
            Ev::Git(stale, branches, reviews) => {
                self.reading_git = false;
                (self.stale, self.branches, self.reviews) = (stale, branches, reviews);
            }
        }
    }

    /// The last posts before this start, then a rule where it begins: a
    /// restart keeps what was said in sight. False when there
    /// was nothing before.
    fn replay(&mut self) -> bool {
        // ↑ walks what was sent before it too
        if let Some(sent) = std::fs::read_to_string(self.paths.data.join(SENT_FILE)).ok().and_then(|t| serde_json::from_str(&t).ok()) {
            self.sent = sent;
        }
        // the stream as the last collab left it, the members' work too;
        // none is posted while no collab runs, so its posts
        // are all there are
        let kept = self.paths.data.join(STREAM_FILE).exists();
        if !self.restore() {
            // kept empty: it was cleared, so it starts at the welcome
            if kept {
                return false;
            }
            let mut recent = Vec::new();
            if let Err(e) = self.hub.write(|s| s.recent(REPLAY, &mut recent)) {
                crate::log!("collab: the posts before: {e}");
            }
            if recent.is_empty() {
                return false;
            }
            for p in recent {
                self.replayed(p);
            }
        }
        let ix = self.entry(SYSTEM, None, Kind::Info, "collab started again".into(), String::new());
        self.entries[ix].topic = "restarted".into();
        true
    }

    /// Keeps the stream's last KEPT entries, and what the person sent, for
    /// the next start.
    fn keep(&self) -> io::Result<()> {
        std::fs::write(self.paths.data.join(SENT_FILE), serde_json::to_string(&self.sent)?)?;
        let mut out = String::new();
        // a subagent's steps go with its sheet
        let kept = |e: &Entry| e.under.is_empty() && e.attempt == AttemptLine::Kept;
        let from = self.entries.iter().enumerate().rev().filter(|(_, e)| kept(e)).nth(KEPT - 1).map_or(0, |(i, _)| i);
        for (i, e) in self.entries.iter().enumerate().skip(from).filter(|(_, e)| kept(e)) {
            let kept = Kept {
                at: e.at.clone(),
                who: e.who.clone(),
                agent: e.agent.map(|i| self.agents[i].name.clone()),
                kind: e.kind,
                text: e.text.clone(),
                detail: e.detail.clone(),
                fold: e.fold,
                hidden: e.hidden,
                run: e.run,
                diff: e.diff.clone(),
                topic: e.topic.clone(),
                took: e.took,
                post: e.post,
                about: e.about.clone(),
                unread: self.unread.contains(&i),
            };
            out.push_str(&serde_json::to_string(&kept)?);
            out.push('\n');
        }
        std::fs::write(self.paths.data.join(STREAM_FILE), out)
    }

    /// The stream a last collab kept, if any, as it was but nothing live:
    /// an ask unanswered is withdrawn, a call still running failed.
    fn restore(&mut self) -> bool {
        let file = self.paths.data.join(STREAM_FILE);
        let Ok(text) = std::fs::read_to_string(&file) else { return false };
        let _ = std::fs::remove_file(&file);
        let mut any = false;
        for mut k in text.lines().filter_map(|l| serde_json::from_str::<Kept>(l).ok()) {
            // a start's own lines come again with this one, not once per
            // restart; what /clear said was for then
            if k.who == SYSTEM && k.kind == Kind::Info && (matches!(k.topic.as_str(), "restarted" | "cleared") || k.text.starts_with("collab for ")) {
                continue;
            }
            let kind = match k.kind {
                Kind::Ask(AskState::Pending) => Kind::Ask(AskState::Withdrawn),
                Kind::Tool(ToolState::Running) => Kind::Tool(ToolState::Failed),
                kind => kind,
            };
            let agent = k.agent.and_then(|n| agents::find(&self.agents, &n));
            // whom a post reached ("→ after their turn: @bob"), a line collab
            // no longer adds: a stream kept with it shows the post without
            if k.post > 0
                && let Some(n) = k.text.rfind("\n→ ")
                && !k.text[n + 1..].contains('\n')
                && (k.text[n + 5..].starts_with('@') || k.text[n + 5..].starts_with("after "))
            {
                k.text.truncate(n);
            }
            let out = shell_output(&k.text, &k.detail);
            let tests = out.and_then(testrun::TestRun::read);
            let diffs = out.map(gitdiff::read).unwrap_or_default();
            let ci = out.filter(|_| k.text.contains("gh ")).and_then(ci::read);
            let diags = out.filter(|_| k.text.contains("cargo ")).and_then(diags::read);
            let matches = out.filter(|_| k.text.strip_prefix("Bash ").is_some_and(matches::search)).and_then(matches::Matches::read);
            // a subagent's type, from its call's input
            let sub = (matches!(k.kind, Kind::Tool(_)) && (k.text.starts_with("Agent ") || k.text.starts_with("Task ")))
                .then(|| k.detail.split("\n\n── result ──\n").next().and_then(|i| serde_json::from_str::<Value>(i).ok()))
                .flatten()
                .map(|i| (i["subagent_type"].as_str().unwrap_or_default().to_owned(), String::new()));
            // a member's plan, as its last TodoWrite left it
            if let Some(a) = agent.filter(|_| k.text.starts_with("TodoWrite"))
                && let Some(input) = k.detail.split("\n\n── result ──\n").next().and_then(|i| serde_json::from_str::<Value>(i).ok())
            {
                self.agents[a].plan = agents::plan(&input);
            }
            let ix = self.push(Entry {
                at: k.at,
                who: k.who,
                agent,
                kind,
                text: k.text,
                detail: k.detail,
                ask: None,
                fold: k.fold,
                hidden: k.hidden,
                attempt: AttemptLine::Kept,
                run: k.run,
                diff: k.diff,
                since: Instant::now(),
                topic: k.topic,
                about: k.about,
                took: k.took,
                post: k.post,
                tests,
                diffs,
                ci,
                diags,
                matches,
                sub,
                bg: None,
                call: String::new(),
                under: String::new(),
            });
            if k.unread {
                self.unread.push(ix);
            }
            if self.entries[ix].who == SYSTEM && kind == Kind::Notice {
                if let Some((id, title)) = tsp::task_named(&self.entries[ix].text).filter(|_| matches!(self.entries[ix].topic.as_str(), "task" | "claim")) {
                    self.titles.insert(id, title.to_owned());
                }
                self.answered(ix);
            }
            any = true;
        }
        any
    }

    /// A post from before this start, as `posted` shows it but with nothing
    /// done again: no bell, not unread, no merge, restart or wake.
    fn replayed(&mut self, p: crate::store::Recent) {
        let human = self.opts.human.clone();
        let kind = if p.author == human {
            Kind::Mine
        } else if p.author == SYSTEM {
            Kind::Notice
        } else {
            let mut to_me = false;
            for_each_mention(&p.body, |m| to_me |= m == human || m == "all");
            Kind::Post { to_me: to_me || self.answers_mine(&p.body) }
        };
        let text = match kind {
            Kind::Post { .. } => format!("[{}] {}", p.kind, p.body),
            _ => p.body.clone(),
        };
        let ix = self.entry(&p.author, None, kind, text, p.body);
        let e = &mut self.entries[ix];
        e.post = p.id;
        if let Some(at) = p.at {
            e.at = at.with_timezone(&chrono::Local).format("%H:%M").to_string();
        }
        if p.author == SYSTEM {
            e.topic = p.kind;
            e.about = p.about;
            if (e.topic == "task" || e.topic == "claim")
                && let Some((id, title)) = tsp::task_named(&e.text)
            {
                self.titles.insert(id, title.to_owned());
            }
            self.answered(ix);
            let (body, about) = (self.entries[ix].text.clone(), self.entries[ix].about.clone());
            self.plan_waits(&body, &about);
        }
    }

    /// collab's notice that a plan now waits for the person: the plan post
    /// itself is for them from now, in My messages with its Approve, as no
    /// member posts them a second message for it (semih #6513). Its entry.
    fn plan_waits(&mut self, body: &str, about: &crate::store::About) -> Option<usize> {
        if about.step.as_deref() != Some(crate::server::PLAN_WAITS) {
            return None;
        }
        let n: i64 = body.split_once("plan #")?.1.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()?;
        let ix = self.entries.iter().rposition(|e| e.post == n && is_plan(e))?;
        self.entries[ix].kind = Kind::Post { to_me: true };
        self.waiting_plans.insert(n);
        Some(ix)
    }

    /// Settles the notice an earlier one of the same task or branch waited
    /// on; a restart asked or a poll closed waits on no one.
    fn answered(&mut self, ix: usize) {
        let e = &self.entries[ix];
        match tsp::subject(&e.topic, &e.text, &e.about) {
            Some(s) => {
                if let Some(before) = self.waits.insert(s, e.post) {
                    self.settled.insert(before);
                }
            }
            None if e.topic == "restart" || e.topic == "poll" => {
                self.settled.insert(e.post);
            }
            None => {}
        }
    }

    fn posted(&mut self, p: Posted) {
        // a measurement changes no board line: the Tasks panel's lines again
        if p.kind == "metric" {
            self.phases.borrow_mut().0.clear();
        }
        let human = self.opts.human.clone();
        let kind = if p.author == human {
            Kind::Mine
        } else if p.author == SYSTEM {
            Kind::Notice
        } else {
            let to_me = p.mentions.iter().any(|m| *m == human || m == "all") || self.answers_mine(&p.body);
            if to_me {
                self.bell();
            }
            Kind::Post { to_me }
        };
        let text = match kind {
            Kind::Post { .. } => format!("[{}] {}", p.kind, p.body),
            _ => p.body.clone(),
        };
        let ix = self.entry(&p.author, None, kind, text, p.body.clone());
        self.entries[ix].post = p.id;
        if p.author == SYSTEM {
            self.entries[ix].topic.clone_from(&p.kind);
            self.entries[ix].about = p.about.clone();
            self.receipt(ix, &p);
            self.answered(ix);
            if (p.kind == "task" || p.kind == "claim")
                && let Some((id, title)) = tsp::task_named(&p.body)
            {
                self.titles.insert(id, title.to_owned());
            }
        } else if p.kind == "assign" {
            // the user's /assign: its member's part opens as with a claim
            self.receipt(ix, &p);
        }
        // one in the conversation open in My messages is read as it comes
        let open = matches!(self.panel, Some((Panel::Inbox, _))) && self.reading.is_some_and(|r| self.thread(r).contains(&ix));
        if kind == (Kind::Post { to_me: true }) && !open {
            self.unread.push(ix);
        }
        if p.author == SYSTEM
            && let Some(plan) = self.plan_waits(&p.body, &p.about)
        {
            self.bell();
            self.unread.push(plan);
        }
        // a task the person reviews, as no member can, is theirs once its
        // reviewer would be woken: its done notice, unread in My messages
        if p.author == SYSTEM
            && p.about.whom.as_deref() == Some(human.as_str())
            && matches!(p.about.step.as_deref(), Some("done.review" | "check.pass"))
            && let Some(done) = self.entries.iter().rposition(|e| e.topic == "done" && tsp::done_task(e) == p.about.task)
        {
            self.bell();
            self.unread.push(done);
        }
        if let Some(i) = self.agents.iter().position(|a| a.name == p.author) {
            // only what the member says after its post repeats it
            self.turns[i] = (true, None);
            self.runs[i] = None;
        }
        // a task went into review or out of it: the review cards follow now
        if p.kind == "done" || p.kind == "review" {
            self.checked = None;
        }
        // a branch marked ready (its work approved) is merged at once
        if p.author == SYSTEM
            && p.kind == "ready"
            && let Some(who) = actor(&p)
        {
            self.merge(&format!("@{who}"));
        }
        // an ask, not the notice of a failed build or a wait given up, also kind restart
        if p.author == SYSTEM
            && p.kind == "restart"
            && let Some(who) = actor(&p)
            && p.about
                .step
                .as_deref()
                .map_or_else(|| p.body.get(1 + who.len()..).is_some_and(|r| r.starts_with(" asks collab to restart")), |s| s == "restart.ask")
        {
            self.restart_asked(who);
        }
        // collab's notices wake only the member they are for (a reviewer, an owner)
        if p.author == SYSTEM && p.mentions.is_empty() {
            return;
        }
        // wake the members mentioned, other than the author; the user's
        // message that mentions no one is for everyone, and wakes the
        // advisors first when one runs: they plan it and add its tasks, the
        // others read it in their next read (semih #8973, fable #8993).
        // The hub names such a message "all" for the waits (hub.rs post),
        // as it names one that says @all: only the latter's body addresses
        // someone (#9253); one with no @ is read no further
        let to_all = |p: &Posted| p.mentions.iter().any(|m| m == "all") && (!p.body.contains('@') || !self.hub.addresses(&p.body));
        let all = p.author == human && (p.mentions.is_empty() || to_all(&p));
        // a member's design that mentions no one is for the advisors
        // alone: it wakes no one when none runs, nor when its author is
        // one, whose design is for the others to read (plan #9215)
        let design = p.kind == "design" && p.author != human && p.mentions.is_empty();
        let mut targets: Vec<usize> = if all || design { (0..self.agents.len()).collect() } else { Vec::new() };
        targets.retain(|&i| !self.agents[i].removed);
        let advisors: Vec<usize> = if design && self.hub.role(&p.author) == Some(Role::Advisor) {
            Vec::new()
        } else {
            targets.iter().copied().filter(|&i| self.plans(&self.agents[i])).collect()
        };
        let plan = all && !advisors.is_empty();
        if plan || design {
            targets = advisors;
        }
        for m in p.mentions.iter().filter(|_| !all) {
            for (i, a) in self.agents.iter().enumerate() {
                if !a.removed && a.name != p.author && (m == "all" || *m == a.name) && !targets.contains(&i) {
                    targets.push(i);
                }
            }
        }
        // a post an idle member got at once cannot be taken back; one that
        // waits (a turn under way, a restart) the dock's queue row shows
        let got = !self.waiting && !self.paused && targets.iter().any(|&i| !matches!(self.agents[i].status, Status::Working | Status::Asking));
        if p.author == human && got {
            self.reached.insert(p.id);
        }
        let whom = if plan {
            agents::FOR_PLAN
        } else if all || p.mentions.iter().any(|m| m == "all") {
            "everyone"
        } else {
            "you"
        };
        let plan_it = if plan { agents::PLAN_IT } else { "" };
        for i in targets {
            // sized once: the text is built in one allocation
            use std::fmt::Write as _;
            let mut text = String::with_capacity(64 + p.author.len() + p.body.len() + plan_it.len() + agents::READ_FIRST.len());
            let _ = writeln!(text, "[collab] #{} @{} wrote to {whom}:", p.id, p.author);
            text.push_str(&p.body);
            text.push_str(plan_it);
            text.push_str(agents::READ_FIRST);
            // the person's own post: a turn they may want a next message
            // after; collab's wakes cost a guess for no one (fable #9972)
            if p.author == human {
                self.agents[i].asked.push((p.id, human.clone()));
            }
            self.tell(i, p.id, text);
        }
    }

    /// A claim notice starts a task's clock; a done notice gets the size of
    /// its change, how long since and what its owner spent ("· +184 −41 ·
    /// 14m · $1.20").
    fn receipt(&mut self, ix: usize, p: &Posted) {
        use std::fmt::Write as _;
        if p.kind == "review" {
            if p.about.step.as_deref() == Some("review.back")
                && let (Some(owner), Some(id)) = (p.about.whom.as_deref(), p.about.task)
            {
                self.sent_back(owner, id);
            }
            return;
        }
        // a rebase's failed check gives the task back to its owner, as no
        // review sends it back; one that changed nothing (check.fail) is not
        if p.kind == "check" {
            if p.about.step.as_deref() == Some("check.back")
                && let (Some(owner), Some(id)) = (p.about.actor.as_deref(), p.about.task)
            {
                self.sent_back(owner, id);
            }
            return;
        }
        let Some(who) = actor(p) else { return };
        let verb = match p.kind.as_str() {
            "claim" | "assign" => "claimed task ",
            "done" => "finished task ",
            "drop" => "",
            _ => return,
        };
        // "@who finished task 7 at 1a2b3c4 …": read in a notice from before collab kept its task and sha
        let rest = p.body.get(1 + who.len()..).and_then(|r| r.strip_prefix(' ')).and_then(|r| r.strip_prefix(verb));
        let id = rest.and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next()).and_then(|n| n.parse::<i64>().ok());
        let Some(id) = p.about.task.or(id) else { return };
        let Some(a) = self.agents.iter().find(|a| a.name == who) else { return };
        let (spent, on_plan, removed) = (a.cost(), a.harness.features().plan_price.is_some(), a.removed);
        let idle = !matches!(a.status, Status::Working | Status::Asking);
        if p.kind == "drop" {
            // given back: its owner's part ends with its turn, when its
            // spend is known
            if let Some(part) = self.claims.get_mut(&id).and_then(|c| c.owner.take_if(|o| o.who == who)) {
                self.given.push((id, part));
                // one removed left no turn end: its part is not known
                if idle {
                    self.end_parts(who, (!removed).then_some(spent), on_plan);
                    let end = self.turn_end(who, spent);
                    self.work_on(who, end);
                } else if !self.leaving.iter().any(|w| w == who) {
                    // its turn is the task's: what it works on next
                    // starts at its end
                    self.leaving.push(who.to_owned());
                }
            }
            return;
        }
        if matches!(p.kind.as_str(), "claim" | "assign") {
            // a task sent back and claimed again keeps its first clock;
            // a new owner's spend counts from its own claim
            let paid = self.paid_now(who);
            self.works += 1;
            let order = self.works;
            let c = self.claims.entry(id).or_insert_with(|| Claim { at: Some(Instant::now()), ..Claim::default() });
            match c.owner.as_mut() {
                Some(o) if o.who == who => (o.order, o.done) = (order, false),
                _ => {
                    if let Some(before) = c.owner.replace(Part::new(who, spent, paid, order)) {
                        // a give-back not seen: its part ends with its turn
                        self.given.push((id, before));
                    }
                }
            }
            // a turn with a done or a give-back is theirs; one an /assign
            // came in is the task's it had, and the one assigned is next
            let busy = p.about.step.as_deref() == Some("assign.busy");
            // its turn may have ended before this notice: the one assigned
            // goes on from that end, as a start reads it
            let ended = busy.then(|| self.assigned.iter().position(|a| a.0 == who && a.1 == id)).flatten().and_then(|k| self.assigned.swap_remove(k).2);
            if !self.leaving.iter().any(|w| w == who) {
                if let Some(end) = ended {
                    self.work_on(who, end);
                } else if busy {
                    self.leaving.push(who.to_owned());
                } else {
                    let end = self.turn_end(who, spent);
                    self.work_on(who, end);
                }
            }
            return;
        }
        // the turn it is done in is the task's, and what it works on next
        // starts at that turn's end
        if !self.leaving.iter().any(|w| w == who) {
            if let Some(o) = self.claims.get_mut(&id).and_then(|c| c.owner.as_mut()).filter(|o| o.who == who) {
                self.works += 1;
                o.order = self.works;
            }
            let end = self.turn_end(who, spent);
            self.work_on(who, end);
            self.leaving.push(who.to_owned());
        }
        // in review: it waits from that turn's end, unless sent back
        if let Some(o) = self.claims.get_mut(&id).and_then(|c| c.owner.as_mut()).filter(|o| o.who == who) {
            o.done = true;
        }
        let mut line = String::new();
        // the change from where it parts from the checkout
        let at = || rest?.trim_start_matches(|c: char| c.is_ascii_digit()).strip_prefix(" at ")?.split([' ', ';']).next().filter(|s| !s.is_empty());
        if let Some(sha) = p.about.sha.as_deref().or_else(at)
            && let Some(size) = crate::server::git(&self.paths.root, &["diff", "--shortstat", &format!("HEAD...{sha}")]).and_then(|s| shortstat(&s))
        {
            let _ = write!(line, " · {size}");
        }
        if let Some(at) = self.claims.get(&id).and_then(|c| c.at) {
            let _ = write!(line, " · {}", elapsed(at.elapsed()));
        }
        if let Some(line) = line.strip_prefix(' ') {
            let _ = write!(self.entries[ix].text, "\n{line}");
        }
        // what it cost and used: Claude Code and Codex count a turn's only
        // at its end, so a done in a turn is costed when that turn ends; a
        // start rebuilds what the claims before it cost (tasks 943, 952,
        // 1093)
        self.unpriced.push((who.to_owned(), id, ix, p.id));
        if idle {
            self.costed(who);
        }
    }

    /// The tasks held now, their clocks and their owners' parts as the
    /// claims, give-backs and kept parts before this start left them: a
    /// receipt keeps them live only in memory. A give-back with no part
    /// kept ended in the run before or never had a price: its task's cost
    /// is not known (task 1093).
    fn reclaim(&mut self) {
        let (held, parts) = match self.hub.read(|s| s.held_claims()) {
            Ok(held) => held,
            Err(e) => return crate::log!("collab: the claims before this start: {e}"),
        };
        let now = (Instant::now(), chrono::Utc::now());
        // each task's give-backs less its parts kept
        let mut open: HashMap<i64, i64> = HashMap::new();
        // as receipt does: a member whose turn had a done or a give-back
        // works on what is next from that turn's end, if one was kept
        let mut leaving: HashMap<String, Option<store::TurnEnd>> = HashMap::new();
        for h in held {
            // a member with no turn before had spent nothing
            let before = h.before.unwrap_or((0.0, h.at.unwrap_or(now.1)));
            if let Some(end) = leaving.get(&h.who).copied()
                && end.is_none_or(|e| e.1 <= before.1)
            {
                leaving.remove(&h.who);
                self.work_on(&h.who, end.unwrap_or(before));
            }
            let leaves = leaving.contains_key(&h.who);
            self.works += 1;
            let order = self.works;
            let c = self
                .claims
                .entry(h.task)
                .or_insert_with(|| Claim { at: h.at.and_then(|at| now.0.checked_sub((now.1 - at).to_std().ok()?)), ..Claim::default() });
            let mine = c.owner.as_mut().filter(|o| o.who == h.who);
            // a part given back ends with its turn: its tokens with it
            let mut gave = None;
            match h.kind {
                HeldKind::Claim | HeldKind::Busy => match mine {
                    Some(o) => (o.order, o.done) = (order, false),
                    // how it paid then is not kept (task 1094); a give-back
                    // not seen ends at this claim
                    None => gave = c.owner.replace(Part::new(&h.who, before.0, (Paid::Unknown, 0), order)).zip(h.at),
                },
                HeldKind::Back => {
                    if let Some(o) = mine {
                        (o.order, o.done) = (order, false);
                    }
                }
                HeldKind::Done => {
                    if let Some(o) = mine
                        && !leaves
                    {
                        o.order = order;
                    }
                }
                // a turn not ended before this start: its part has no price
                HeldKind::Drop => gave = c.owner.take_if(|o| o.who == h.who).map(|p| (p, h.after.map_or(now.1, |e| e.1))),
            }
            if let Some((part, end)) = gave {
                c.spans.extend(part.spans_to(end));
                *open.entry(h.task).or_default() += 1;
            }
            // a give-back's turn goes on as it was until its end
            if !leaves && !matches!(h.kind, HeldKind::Drop | HeldKind::Busy) {
                self.work_on(&h.who, before);
            }
            if h.kind == HeldKind::Done
                && let Some(o) = self.claims.get_mut(&h.task).and_then(|c| c.owner.as_mut()).filter(|o| o.who == h.who)
            {
                o.done = true;
            }
            // an /assign in a turn: that turn stays with the task it had
            if matches!(h.kind, HeldKind::Done | HeldKind::Drop | HeldKind::Busy) && !leaves {
                leaving.insert(h.who, h.after);
            }
        }
        for (who, end) in leaving {
            match end {
                Some(end) => self.work_on(&who, end),
                // its turn ends in this run
                None => self.leaving.push(who),
            }
        }
        for (task, value, paid) in parts {
            if let Some(c) = self.claims.get_mut(&task) {
                c.earlier += value;
                c.paid = Some(c.paid.map_or(paid, |p| p.and(paid)));
                *open.entry(task).or_default() -= 1;
            }
        }
        for (task, n) in open {
            if let Some(c) = self.claims.get_mut(&task) {
                c.unknown = n > 0;
            }
        }
    }

    /// Member `who`'s turn ended at `spent` (none: it left or has no
    /// price): the parts it gave back end, each kept with its task as a
    /// COST_PART, and a done that waited for the last of its task's goes
    /// out (task 1093).
    fn end_parts(&mut self, who: &str, spent: Option<f64>, on_plan: bool) {
        // the common case: none given back
        if !self.given.iter().any(|g| g.1.who == who) {
            return;
        }
        let now = self.paid_now(who);
        // the turn end it ends at: its tokens to there
        let at = self.turn_end(who, 0.0).1;
        let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.given).into_iter().partition(|g| g.1.who == who);
        self.given = rest;
        for (id, given) in mine {
            let c = self.claims.entry(id).or_default();
            match spent.and_then(|spent| part(&given, spent, on_plan)) {
                Some(part) => {
                    let paid = given.paid(now);
                    c.earlier += part;
                    c.paid = Some(c.paid.map_or(paid, |p| p.and(paid)));
                    c.spans.extend(given.spans_to(at));
                    let _ = self.hub.add_cost_part(id, part, paid);
                }
                None => c.unknown = true,
            }
            if !self.given.iter().any(|g| g.0 == id) {
                self.priced(id);
            }
        }
    }

    /// How member `who` pays now (task 1094), and how many times that
    /// changed since collab started: a part that sees a change is Mixed.
    /// An OpenAI member by the key or the plan collab uses; a Claude
    /// member by its init's `apiKeySource`, not known before it.
    fn paid_now(&mut self, who: &str) -> (Paid, u32) {
        let Some(a) = self.agents.iter().find(|a| a.name == who) else { return (Paid::Unknown, 0) };
        let now = match a.harness {
            harness::Kind::OpenAi if self.uses_api(a) => Paid::Api,
            harness::Kind::OpenAi => Paid::Plan,
            harness::Kind::Claude => a.init.as_ref().map_or(Paid::Unknown, |i| if i.on_api_key() { Paid::Api } else { Paid::Plan }),
            harness::Kind::Wrapper => Paid::Unknown,
        };
        match self.paying.get_mut(who) {
            Some(seen) => {
                if seen.0 != now {
                    *seen = (now, seen.1 + 1);
                }
                *seen
            }
            None => *self.paying.entry(who.to_owned()).or_insert((now, 0)),
        }
    }

    /// Task `id`'s parts given back all ended: its dones that waited get
    /// their cost, or none when a part has no price.
    fn priced(&mut self, id: i64) {
        use std::fmt::Write as _;
        if !self.due.iter().any(|w| w.0 == id) {
            return;
        }
        let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.due).into_iter().partition(|w| w.0 == id);
        self.due = rest;
        let Some(c) = self.claims.get(&id).filter(|c| !c.unknown) else { return };
        for (_, ix, post, own, spans) in mine {
            // its tokens in the turns its owners worked on it, as its
            // dollars: an OpenAI member's requests and the turns of Claude
            // Code and Codex, as one sum when one moved between them
            let sum = self.hub.read(|s| {
                let mut sum = [0; 4];
                for (who, from, to) in c.spans.iter().chain(&spans) {
                    let (openai, turns) = (s.requests_between(who, *from, *to)?, s.turns_between(who, *from, *to)?);
                    for k in 0..4 {
                        sum[k] += openai[k] + turns[k];
                    }
                }
                stoolap::Result::Ok(sum)
            });
            if let Ok(sum) = sum {
                let _ = used(&self.hub, id, sum);
            }
            let Some((own, paid)) = own else { continue };
            let (cost, paid) = (c.earlier + own, c.paid.map_or(paid, |p| p.and(paid)));
            // kept with the task too, to weigh a change to what members
            // spend, with how it was paid: a budget weighs a member's
            // spend by the tasks paid as it pays (task 1094)
            let _ = self.hub.add_metric(id, SYSTEM, "cost", cost, Some("$"), None, paid.note());
            // its card, unless dropped from the stream since; one paid
            // both ways in the words Spend uses
            if let Some(e) = self.entries.get_mut(ix).filter(|e| e.post == post) {
                let _ = write!(e.text, " · ${cost:.2}");
                if paid == Paid::Mixed {
                    e.text.push_str(" · plan + API key");
                }
            }
        }
    }

    /// What task `id` has cost while member `who` holds it: the parts
    /// ended, the ones given back still running and its own; none when
    /// another holds it or a part is not known. With how its parts were
    /// paid as one (task 1094).
    fn task_cost(&mut self, id: i64, who: &str) -> Option<Priced> {
        let mut gave = Vec::new();
        for (_, given) in self.given.iter().filter(|g| g.0 == id) {
            gave.push((given.who.clone(), given.spent(spent_by(&self.agents, &given.who)?), given.paid));
        }
        let now = self.paid_now(who);
        let c = self.claims.get(&id).filter(|c| !c.unknown)?;
        let owner = c.owner.as_ref().filter(|o| o.who == who)?;
        let mut cost = c.earlier + owner.spent(spent_by(&self.agents, who)?);
        let mut paid = c.paid.map_or(owner.paid(now), |p| p.and(owner.paid(now)));
        for (giver, spent, was) in gave {
            cost += spent;
            paid = paid.and(paid_as(was, self.paid_now(&giver)));
        }
        Some((cost, paid))
    }

    /// Member `who`'s last turn end in this run, at its spend in all
    /// `spent`: now, when none.
    fn turn_end(&self, who: &str, spent: f64) -> store::TurnEnd {
        (spent, self.ended.get(who).copied().unwrap_or_else(chrono::Utc::now))
    }

    /// Member `who` works on the part it holds not in review that it
    /// claimed or had sent back last, from the turn end `end`; its other
    /// parts wait from there (task 1103).
    fn work_on(&mut self, who: &str, end: store::TurnEnd) {
        let mine = || self.claims.values().filter_map(|c| c.owner.as_ref()).filter(|o| o.who == who);
        let work = mine().filter(|o| !o.done).map(|o| o.order).max();
        for o in self.claims.values_mut().filter_map(|c| c.owner.as_mut()).filter(|o| o.who == who) {
            if Some(o.order) == work { o.go_on(end) } else { o.wait(end) }
        }
    }

    /// Task `id` sent back to its owner `who`: it works on it again, from
    /// its last turn end or, in a turn with a done or a give-back, from
    /// that turn's end (task 1103).
    fn sent_back(&mut self, who: &str, id: i64) {
        let Some(o) = self.claims.get_mut(&id).and_then(|c| c.owner.as_mut()).filter(|o| o.who == who) else { return };
        self.works += 1;
        (o.order, o.done) = (self.works, false);
        if !self.leaving.iter().any(|w| w == who)
            && let Some(spent) = spent_by(&self.agents, who)
        {
            let end = self.turn_end(who, spent);
            self.work_on(who, end);
        }
    }

    /// A plan's member `i`: what openai_requests holds of its session, its
    /// card's tokens (task 943).
    fn tokens(&mut self, i: usize) {
        let a = &self.agents[i];
        if a.harness.features().plan_price.is_none() {
            return;
        }
        let Some(session) = a.session.clone() else { return };
        let after = counted_to(a, &session);
        if let Ok((new, last)) = self.hub.write(|s| stoolap::Result::Ok((s.requests_in(&session, after)?, s.last_in(&session)?))) {
            let a = &mut self.agents[i];
            add_requests(a, &session, new);
            (a.last_compact, a.last, a.last_at) = (last.compact, last.tokens, last.at);
            if a.harness == harness::Kind::OpenAi {
                kept_prompt(a, &self.hub, &session);
            }
        }
    }

    /// Member `who`'s turn ended (or it had none): each done of its that
    /// waits on its spend gets it, on the receipt and as the task's cost.
    /// Keeps member `i`'s turn as it ended, so a restart carries on from
    /// it: its spend, its context and what its requests used.
    /// Keeps member i's turn, and adds its spend to today's on the Spend
    /// sheet: the days are read in all only as collab starts (task 1001).
    fn keep_turn(&mut self, i: usize) {
        let a = &mut self.agents[i];
        let (spent, base, context, used) = (a.cost(), a.base(), a.context, std::mem::take(&mut a.used));
        let name = &a.name;
        match self.hub.write(|s| s.add_turn(name, spent, base, context, used)) {
            Ok(turn) => {
                // after the turn's own time: a task's tokens are the turns
                // after one of its member's turn ends (task 1103)
                let now = chrono::Utc::now();
                self.ended.insert(name.clone(), now);
                // the turn an /assign came in ended before its notice
                for a in self.assigned.iter_mut().filter(|a| a.0 == *name && a.2.is_none()) {
                    a.2 = Some((spent, now));
                }
                // a new day: the window moves on in memory, the days
                // skipped at $0
                let today = chrono::Local::now().date_naive();
                if self.days.last().is_none_or(|&(day, _)| day != today) {
                    let old = std::mem::take(&mut self.days);
                    self.days = (0..DAYS)
                        .rev()
                        .map(|back| today - chrono::Days::new(back as u64))
                        .map(|day| (day, old.iter().find(|&&(d, _)| d == day).map_or(0.0, |&(_, v)| v)))
                        .collect();
                }
                if let Some((_, d)) = self.days.last_mut() {
                    *d += turn;
                }
            }
            Err(e) => crate::log!("collab: @{name}'s turn: {e}"),
        }
    }

    fn costed(&mut self, who: &str) {
        let Some(a) = self.agents.iter().find(|a| a.name == who) else { return };
        let (spent, on_plan) = (a.cost(), a.harness.features().plan_price.is_some());
        // how it pays, at each turn end: a part over a change is Mixed
        let now = self.paid_now(who);
        // a part it gave back ends with this turn
        self.end_parts(who, Some(spent), on_plan);
        let (mine, rest) = std::mem::take(&mut self.unpriced).into_iter().partition(|u| u.0 == who);
        self.unpriced = rest;
        // now, read once and only when used, as most turn ends have no
        // done: a process that ended keeps no turn end
        let mut now_at = None;
        let mut at = || *now_at.get_or_insert_with(chrono::Utc::now);
        for (_, id, ix, post) in mine {
            // its own part, fixed now: what the owners before gave back
            // may end later; a claim before collab started has none known.
            // What one moved to a plan spent on the task before the move
            // is its part still.
            let Some(owner) = self.claims.get(&id).and_then(|c| c.owner.as_ref()).filter(|o| o.who == who) else { continue };
            // its turns on it so far: its tokens, kept with its dollars
            // once the parts given back end
            let spans = owner.spans_to(at()).collect();
            let own = part(owner, spent, on_plan).map(|own| (own, owner.paid(now)));
            self.due.push((id, ix, post, own, spans));
            if !self.given.iter().any(|g| g.0 == id) {
                self.priced(id);
            }
        }
        // a turn with a done or a give-back was its task's: what it works
        // on next starts at its end
        if let Some(k) = self.leaving.iter().position(|w| w == who) {
            self.leaving.swap_remove(k);
            self.work_on(who, (spent, at()));
        }
    }

    /// The task budget (omp's goal budget): a task member `i` holds whose
    /// spend since its claim passes BUDGET times the median cost of the
    /// finished tasks (once BUDGET_KNOWN of them have one) has its owner
    /// told, once, to wrap it up.
    fn over_budget(&mut self, i: usize) {
        // weighed by the tasks paid as it pays now: a plan's estimates and
        // a key's dollars are not one scale; a mixed task, one from before
        // collab kept how it was paid and a member's own `cost` metric are
        // in no median (task 1094)
        let name = self.agents[i].name.clone();
        let paid = match self.paid_now(&name).0 {
            paid @ (Paid::Api | Paid::Plan) => paid,
            Paid::Mixed | Paid::Unknown => return,
        };
        let mut costs: Vec<f64> = self
            .hub
            .measured(|all| all.iter().filter(|m| m.name == "cost").filter_map(|m| m.paid.filter(|p| p.0 == paid).map(|p| p.1)).collect())
            .unwrap_or_default();
        if costs.len() < BUDGET_KNOWN {
            return;
        }
        let half = costs.len() / 2;
        let line = BUDGET * *costs.select_nth_unstable_by(half, f64::total_cmp).1;
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let me = format!("@{name}");
        // its own claim, not one in review
        let held: Vec<i64> = board.lines().filter_map(board_item).filter(|(_, state, _)| *state == me).filter_map(|(id, ..)| id.parse::<i64>().ok()).collect();
        // a task with a part paid another way is on no one scale
        let over: Vec<(i64, f64)> =
            held.into_iter().filter_map(|id| Some((id, self.task_cost(id, &name).filter(|c| c.1 == paid)?.0))).filter(|&(_, cost)| cost > line).collect();
        for &(id, cost) in &over {
            if self.agents[i].over.iter().any(|&(t, _)| t == id) {
                continue;
            }
            let body = format!(
                "@{name}: task {id} has cost ${cost:.2}, more than {BUDGET} times a finished task's median (${:.2}). Start nothing new on it: \
                 commit what works and done it, split what is left into tasks, or drop it with reopen and a handoff note",
                line / BUDGET
            );
            let _ = self.hub.notice_to("budget", &body, Some(&name), About::of(&name, Some(id), None));
        }
        self.agents[i].over = over;
    }

    /// Tells the hub who the members are, for picking reviewers, and keeps
    /// them for the next start.
    fn sync_roster(&self) {
        let names: Vec<String> = self.agents.iter().filter(|a| !a.removed).map(|a| a.name.clone()).collect();
        // a convenience: without it `collab` alone starts the first three
        let _ = self.paths.keep_members(&names);
        self.hub.set_roster(names);
    }

    /// Wakes the members that hold tasks from an earlier run of collab, to
    /// go on with them. After a restart (`asked`: who asked for it, empty
    /// for the person) of the rest as many are woken as there are open
    /// tasks to take, one at least, to go on with the work rather than wait
    /// for the person; but not those `waking` already for what they were
    /// told while it waited, nor, with no open task, one that nobody has
    /// said anything to since its read.
    ///
    /// First, what members that are not in the group any more held goes
    /// back: their tasks reopen, their reviews go to others (woken then).
    fn resume_held(&mut self, asked: Option<&str>, waking: &[&str]) {
        let (mut held, mut waits) = (Vec::new(), Vec::new());
        if let Err(e) = self.hub.write(|s| s.held(&mut held).and_then(|()| s.scheduled_for(&mut waits))) {
            return self.error(format!("database error: {e}"));
        }
        let member = |n: &str| self.agents.iter().any(|a| !a.removed && a.name == n);
        let mut gone: Vec<(String, bool)> = Vec::new();
        // a scheduled task held for one that left is no one's either
        let whose = held.iter().map(|h| if h.review { (h.reviewer.clone(), true) } else { (Some(h.owner.clone()), false) });
        for (who, review) in whose.chain(waits.into_iter().map(|w| (Some(w), false))) {
            if let Some(w) = who.filter(|w| !member(w))
                && !gone.contains(&(w.clone(), review))
            {
                gone.push((w, review));
            }
        }
        let mut handed = Vec::new();
        for (name, review) in gone {
            let result = if review {
                crate::server::hand_over_reviews(&self.hub, &name).map(|ids| handed.extend(ids))
            } else {
                let mut ids = Vec::new();
                self.hub.write(|s| s.release(&name, &mut ids)).and_then(|()| {
                    if ids.is_empty() {
                        return Ok(());
                    }
                    let ids: Vec<String> = ids.iter().map(i64::to_string).collect();
                    self.hub.post(SYSTEM, "leave", &format!("@{name} is not a member; reopened task {}", ids.join(", "))).map(drop)
                })
            };
            if let Err(e) = result {
                self.error(format!("database error: {e}"));
            }
        }
        held.clear();
        if let Err(e) = self.hub.write(|s| s.held(&mut held)) {
            return self.error(format!("database error: {e}"));
        }
        // of those holding nothing, as many go on as there are open tasks to
        // take, one at least to find the next: not each for nothing
        let open = self.hub.write(|s| s.open_leaves()).unwrap_or(0);
        let mut idle = open.max(1);
        // what the person keeps gives one with nothing its direction (poll 18)
        let mut kept = Vec::new();
        if let Err(e) = self.hub.read(|s| s.kept(&mut kept)) {
            crate::log!("collab: reading the kept decisions: {e}");
        }
        let next = if kept.is_empty() {
            "take open work".to_owned()
        } else {
            let list: String = kept.iter().map(|m| format!("\n- #{}: {}", m.id, m.body.lines().next().unwrap_or_default())).collect();
            format!(
                "take open work; else, if one of these the user keeps is a goal, open a task for its next step and invent no other work:{list}\n\nWith no goal among them (a rule is not one), there is nothing"
            )
        };
        for i in 0..self.agents.len() {
            let name = self.agents[i].name.clone();
            let mut lines = String::new();
            // a review whose check runs again wakes its reviewer by its pass, once
            let mut checked = false;
            for h in &held {
                if !h.review && h.owner == name {
                    lines.push_str(&format!("\n- task {} is yours: {}", h.id, h.title));
                } else if h.review && h.reviewer.as_deref() == Some(&name) && !handed.contains(&h.id) {
                    if self.hub.checking(h.id) {
                        checked = true;
                    } else {
                        lines.push_str(&format!("\n- you review task {} by @{}: {}", h.id, h.owner, h.title));
                    }
                }
            }
            if !lines.is_empty() {
                let text = format!("[collab] collab started again; what you held is still yours:{lines}\n\nGo on where you left off.");
                // with its read, as a message's wake
                self.agents[i].read_due = true;
                self.tell(i, 0, text);
            } else if let Some(who) = asked.filter(|_| !checked && !waking.contains(&name.as_str()) && !self.agents[i].removed && idle > 0)
                // an empty board, and no goal kept or nothing said since its read: a wake would find nothing
                && (open > 0 || (!kept.is_empty() && self.said_since_read(&name)))
            {
                idle -= 1;
                let by = if who.is_empty() { String::new() } else { format!(" (@{who} asked for it)") };
                let text = format!(
                    "[collab] collab restarted{by} and runs what was merged since. Nothing on the board is yours.\n\nGo on: {next}. If there is nothing, end your turn."
                );
                self.agents[i].read_due = true;
                self.tell(i, 0, text);
            }
        }
    }

    /// Whether `name` holds a claimed task: one in review is not under way.
    fn works_on(&self, name: &str) -> bool {
        let mut held = Vec::new();
        if let Err(e) = self.hub.write(|s| s.held(&mut held)) {
            crate::log!("collab: reading what @{name} holds: {e}");
            return true;
        }
        held.iter().any(|h| !h.review && h.owner == name)
    }

    /// Whether anyone but collab and `name` itself posted after the last
    /// message `name` read.
    fn said_since_read(&self, name: &str) -> bool {
        let mut msgs = Vec::new();
        let read = self.hub.read(|s| {
            let seen = s.seen_of(name)?;
            s.messages_after(seen, 1000, &mut msgs)
        });
        read.is_ok() && msgs.iter().any(|m| m.author != SYSTEM && m.author != name)
    }

    /// Of the wakes held over a restart, those about a message the member
    /// read while the restart waited go, as a turn's end flushes none it
    /// read: else an old review's wake comes for a task done long before.
    fn unread_wakes(&self, told: &mut Vec<(String, i64, String)>) {
        told.retain(|(name, about, _)| *about == 0 || self.hub.write(|s| s.seen_of(name)).is_ok_and(|seen| *about > seen));
    }

    /// Retry on a member's failed turn: it is told to go on where it
    /// stopped, once.
    fn retry(&mut self, ix: usize) {
        let Some(e) = self.entries.get_mut(ix).filter(|e| e.topic == "failed" || e.topic == "btw failed") else { return };
        let Some(i) = e.agent.filter(|&i| !self.agents[i].removed) else { return };
        // a side question's: it is asked again aside, and the member's
        // conversation is told nothing (astra #9902)
        if e.topic == "btw failed" {
            e.topic = "btw retried".into();
            let ask = format!("@{} {}", self.agents[i].name, e.text);
            self.agents[i].limited = false;
            return self.btw(&ask);
        }
        e.topic = "retried".into();
        let text = format!("[collab] Your last turn failed ({}). Go on from where you stopped.", e.detail);
        // the person's Retry ends a usage limit's hold: what waited goes too
        self.agents[i].limited = false;
        self.tell(i, 0, text);
    }

    /// The person's verdict on message `post`: when it is a plan from plan
    /// mode not yet approved, approved its author leaves plan mode, sent back
    /// it stays. Some(ok) then; None for any other message.
    fn plan_settled(&mut self, post: i64, ok: bool) -> Option<bool> {
        let author = match self.hub.write(|s| s.plan(post)) {
            Ok(Some((author, step, _))) if step != "plan.approved" => author,
            Ok(_) => return None,
            Err(e) => {
                self.error(format!("could not settle plan #{post}: {e}"));
                return None;
            }
        };
        // approved: its plan_mode call holds it in plan mode no more. The
        // marker goes before the approval is kept: a stop between them
        // finds the plan waiting, and the person approves it again.
        if ok
            && let Err(e) = std::fs::remove_file(crate::paths::planning_file(&self.paths.data, &author))
            && e.kind() != std::io::ErrorKind::NotFound
        {
            self.error(format!("could not settle plan #{post}: its plan mode marker: {e}"));
            return None;
        }
        if let Err(e) = self.hub.write(|s| s.set_plan(post, if ok { "plan.approved" } else { "plan.back" })) {
            self.error(format!("could not settle plan #{post}: {e}"));
            return None;
        }
        if ok
            && let Some(a) = self.agents.iter_mut().find(|a| a.name == author)
            && let Err(e) = a.leave_plan(&self.opts)
        {
            self.error(format!("could not take @{author} out of plan mode: {e}"));
        }
        Some(ok)
    }

    /// The person's verdict `text` on plan `post`, as sent to its author:
    /// a plan from plan mode is settled, and its author told what follows.
    fn plan_answer(&mut self, post: i64, ok: bool, mut text: String) -> String {
        match self.plan_settled(post, ok) {
            Some(true) => text.push_str("\n\ncollab took you out of plan mode: go on with it."),
            Some(false) => text.push_str("\n\nYou stay in plan mode: change the plan, then call ExitPlanMode again."),
            None => {}
        }
        text
    }

    /// The plan a "plan #N waits for your approval" notice names: its
    /// entry, so the notice opens it as the plan's own card does.
    fn approval_plan(&self, e: &Entry) -> Option<usize> {
        let (n, tail) = e.text.split_once("'s plan #")?.1.split_once(' ')?;
        let n: i64 = n.parse().ok().filter(|_| tail.starts_with("waits for your approval"))?;
        self.entries.iter().rposition(|p| p.post == n && p.text.starts_with("[plan] "))
    }

    fn tell(&mut self, i: usize, about: i64, text: String) {
        if self.agents[i].removed {
            return;
        }
        // signed out on purpose, here or outside: it waits for the sign-in;
        // only the person's own message opens the window (fable #10488);
        // a sign-in outside sends what waits with the next message to one
        let provider = self.provider_of(i);
        if provider.is_some() {
            self.sign_state();
        }
        if let Some(provider) = provider
            && self.signed_out
        {
            if about != 0 && self.agents[i].asked.iter().any(|(id, _)| *id == about) {
                self.open_sign_in(provider);
                if let Some(group) = self.sign_in.as_mut().filter(|g| g.window.provider == provider) {
                    group.window.need = harness::login::Need::Missing;
                }
            }
            self.held.push((self.agents[i].name.clone(), about, text));
            return;
        }
        let a = &mut self.agents[i];
        // a waiting restart or a pause starts no new turn: it is told after
        if (self.waiting || self.paused) && !matches!(a.status, Status::Working | Status::Asking) {
            self.held.push((a.name.clone(), about, text));
            return;
        }
        if matches!(a.status, Status::NotStarted | Status::Exited) && a.session.is_none() {
            // a new conversation has read none of the group
            self.hub.rewind(&a.name, REREAD);
        }
        // its new turn makes what it thought comes next past
        self.ghosts.retain(|g| !g.strip_prefix('@').and_then(|g| g.strip_prefix(a.name.as_str())).is_some_and(|g| g.starts_with(' ')));
        // a point to rewind to: its conversation and its read just before
        // this, once it has a reply to fork at; one told mid-turn waits for
        // that turn's end, its last reply then (no uuid till its TurnEnd)
        if !a.last_reply.is_empty() {
            let uuid = if matches!(a.status, Status::Working | Status::Asking) { String::new() } else { a.last_reply.clone() };
            let turn = agents::Turn { text: text.clone(), at: now(), seen: self.hub.seen(&a.name), uuid };
            a.turns.push(turn);
        }
        // an idle member's wake goes now, with its read
        let now = a.status == Status::Idle && a.joining.is_none() && !a.limited;
        let text = match ((about > 0 || a.read_due) && now).then(|| server::read_for(&self.hub, &a.name, a.harness.features().diff_by_command)).flatten() {
            Some(read) => agents::woken(&[(about, text)], &read),
            None if now && std::mem::take(&mut a.read_due) => text + agents::READ_FIRST,
            None => text,
        };
        if now {
            a.read_due = false;
        }
        let waited = a.joining;
        if let Err(e) = a.tell(about, text, &self.paths, &self.opts, i, &self.agent_tx) {
            let name = a.name.clone();
            self.error(format!("could not reach @{name}: {e}"));
        }
        // just started for this wake: it goes once its collab server joins,
        // with its read, or after JOIN_WAIT without
        if let Some(started) = self.agents[i].joining.filter(|_| waited.is_none()) {
            let (hub, name) = (self.hub.clone(), self.agents[i].name.clone());
            match self.tx.clone() {
                Some(tx) => {
                    let _ = thread::Builder::new().name("join".into()).spawn(move || {
                        let start = Instant::now();
                        while hub.online_slot(&name).is_none() && start.elapsed() < JOIN_WAIT {
                            thread::sleep(Duration::from_millis(100));
                        }
                        let _ = tx.send(Ev::Joined(i, started));
                    });
                }
                None => self.joined(i, started),
            }
        }
    }

    /// Member `i`'s collab server joined, or waiting for it gave up: the
    /// wakes that waited go, with its read when it has one.
    fn joined(&mut self, i: usize, started: Instant) {
        if self.agents[i].joining != Some(started) {
            return;
        }
        self.agents[i].joining = None;
        self.flush_member(i);
    }

    /// Member `i`'s kept /context table against the model it runs now: of
    /// it, its context size is the member's, and its tokens while none is
    /// known (a compaction since); of another (a model changed since), it
    /// is gone, and the size unknown until a turn's end gives it (semih
    /// #10533, task 1011).
    fn its_model(&mut self, i: usize) {
        let a = &mut self.agents[i];
        match self.usages.get(&a.name) {
            Some(u) if of_its_model(a, u) => {
                (a.told_window, a.window) = (u.window, u.window);
                if a.context == 0 {
                    a.context = u.used;
                }
            }
            Some(_) => {
                self.usages.remove(&a.name);
                let _ = std::fs::remove_file(context_file(&self.paths, &a.name));
                (a.window, a.told_window) = (0, 0);
            }
            None => a.told_window = 0,
        }
    }

    /// Starts member `i` on a new conversation, or once its turn ends.
    fn clear_member(&mut self, i: usize) {
        let name = self.agents[i].name.clone();
        if !self.agents[i].clear() {
            return self.info(format!("@{name} starts a new conversation once its turn ends"));
        }
        if let Err(e) = self.hub.write(|s| s.forget_session(&name)) {
            self.error(format!("could not forget @{name}'s session: {e}"));
        }
        // the old conversation's table is not the new one's
        self.usages.remove(&name);
        let _ = std::fs::remove_file(context_file(&self.paths, &name));
        self.info(format!("@{name} starts a new conversation; its tasks, branch and worktree stay"));
    }

    fn flush_member(&mut self, i: usize) {
        if self.agents[i].clear_due && self.agents[i].status == Status::Idle {
            return self.clear_member(i);
        }
        let a = &mut self.agents[i];
        let name = a.name.clone();
        let by_command = a.harness.features().diff_by_command;
        let seen = self.hub.seen(&name);
        let hub = &self.hub;
        if let Err(e) = self.agents[i].flush(seen, || server::read_for(hub, &name, by_command)) {
            self.error(format!("could not reach @{name}: {e}"));
        }
    }

    /// A tool call's card `ix` ended with `text`: its state, how long it
    /// took, why it failed, and what its output shows (tests, a diff, CI
    /// jobs, cargo's errors, matches).
    fn tool_ended(&mut self, ix: usize, is_error: bool, text: &str) {
        let text = &secrets::mask(text);
        let e = &mut self.entries[ix];
        e.kind = Kind::Tool(if is_error { ToolState::Failed } else { ToolState::Ok });
        // a failure is worth seeing even after later calls
        e.hidden &= !is_error;
        e.took = Some(e.since.elapsed());
        if let Some(t) = took(e.since.elapsed()) {
            e.text.push_str(" · ");
            e.text.push_str(&t);
        }
        if is_error {
            let why = failure(text);
            if !why.is_empty() {
                e.text.push_str(" → ");
                e.text.push_str(&why);
            }
        }
        e.detail.push_str("\n\n── result ──\n");
        let room = MAX_DETAIL.saturating_sub(e.detail.len());
        let cut = text.floor_char_boundary(room.min(text.len()));
        e.detail.push_str(&text[..cut]);
        let out = shell_output(&e.text, &e.detail);
        e.tests = out.and_then(testrun::TestRun::read);
        e.diffs = out.map(gitdiff::read).unwrap_or_default();
        e.ci = out.filter(|_| e.text.contains("gh ")).and_then(ci::read);
        e.diags = out.filter(|_| e.text.contains("cargo ")).and_then(diags::read);
        e.matches = out.filter(|_| e.text.strip_prefix("Bash ").is_some_and(matches::search)).and_then(matches::Matches::read);
    }

    /// `$ command`: the person's own shell command, run in the project; its
    /// card shows in the stream as a member's Bash call does, its output
    /// read the same way. No member is told or spends on it.
    fn shell(&mut self, cmd: &str) {
        let human = self.opts.human.clone();
        let detail = serde_json::to_string_pretty(&serde_json::json!({ "command": cmd })).unwrap_or_default();
        let ix = self.entry(&human, None, Kind::Tool(ToolState::Running), format!("Bash {cmd}"), detail);
        let Some(tx) = self.tx.clone() else { return };
        // its errors in order with its output, as a member's shell gives
        // them; in a process group of its own, so /stop $ ends what it started
        let child = crate::proc::spawn_group(
            crate::shell::merged(cmd).current_dir(&self.paths.root).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()),
        );
        let child = match child {
            Ok(c) => c,
            Err(e) => return self.tool_ended(ix, true, &format!("could not run sh: {e}")),
        };
        // held as a member's call is, so the card moves when old entries go;
        // its id names its process group, for /stop $
        let id = format!("$ {}", child.id());
        self.tools.insert(id.clone(), ix);
        self.shells.push(child.id());
        let _ = thread::Builder::new().name("shell".into()).spawn(move || {
            let pid = child.id();
            let out = child.wait_with_output();
            crate::proc::ended(pid);
            let (ok, text) = match out {
                Ok(o) if o.status.success() => (true, String::from_utf8_lossy(&o.stdout).into_owned()),
                Ok(o) => match o.status.code() {
                    Some(code) => (false, format!("Exit code {code}\n{}", String::from_utf8_lossy(&o.stdout))),
                    None => (false, format!("stopped\n{}", String::from_utf8_lossy(&o.stdout))),
                },
                Err(e) => (false, format!("could not run sh: {e}")),
            };
            let _ = tx.send(Ev::Shell(id, ok, text));
        });
    }

    /// `/stop $`: the person's running `$` commands end, with what they
    /// started.
    fn stop_shells(&mut self) {
        if self.shells.is_empty() {
            return self.info("no command of yours runs".into());
        }
        self.stopped.extend(self.shells.iter().map(|pid| format!("$ {pid}")));
        if let Err(e) = crate::proc::kill_groups(&self.shells, true) {
            self.error(format!("could not stop: {e}"));
        }
    }

    /// The loop guard: member `i` finished call `key` with `result`. The
    /// same call with the same result LOOP times in a row is kept for its
    /// hook to refuse once more; another call forgets it, also one kept by
    /// an earlier run of collab. Results are compared without their digits:
    /// a test's run says how long it took.
    fn repeated(&mut self, i: usize, key: String, result: &str) {
        let a = &mut self.agents[i];
        let same: String = result.chars().filter(|c| !c.is_ascii_digit()).collect();
        let n = match &a.repeat {
            Some((k, r, n)) if *k == key && *r == same => n + 1,
            _ => 1,
        };
        let name = a.name.clone();
        let kept = match n {
            1 => None,
            n if n == crate::rules::LOOP => Some((key.as_str(), result)),
            _ => {
                a.repeat = Some((key, same, n));
                return;
            }
        };
        if let Err(e) = crate::rules::keep_loop(&self.paths.data, &name, kept) {
            self.error(format!("could not keep @{name}'s loop: {e}"));
        }
        if kept.is_some() {
            let tool = key.split(' ').next().unwrap_or_default();
            self.info(format!("@{name} made the same {tool} call {} times with the same result: its hook refuses it if it comes again", crate::rules::LOOP));
        }
        self.agents[i].repeat = Some((key, same, n));
    }

    /// A member's tool call as a running card: what it does, and the change
    /// it writes with its "+3 −1", no key in either.
    /// The mode a Claude member's Move Lines request `request_id` is
    /// answered in: the stricter of the one its hook saw and collab's own
    /// for it; "unknown" when either is not one collab knows.
    fn move_mode(&self, i: usize, request_id: &str) -> &'static str {
        let hook = crate::move_lines::hook_mode(request_id);
        let rank = |m: Option<&str>| match m {
            Some("acceptEdits") => (2, "acceptEdits"),
            Some("auto") => (2, "auto"),
            Some("default") => (1, "default"),
            Some("plan") => (0, "plan"),
            _ => (-1, "unknown"),
        };
        rank(hook.as_deref()).min(rank(Some(self.agents[i].mode(&self.opts)))).1
    }

    fn call_entry(&mut self, i: usize, tool: &str, input: &Value) -> usize {
        let mut s = secrets::mask(&agents::summary(tool, input, &self.agents[i].dir));
        let mut diff = edit_diff(tool, input);
        secrets::mask_lines(diff.iter_mut().map(|(_, l)| l));
        if !diff.is_empty() {
            let count = |m: Mark| diff.iter().filter(|(k, _)| *k == m).count();
            // a Write's "+29", not "+29 −0"; a removal's "−3", not "+0 −3"
            let counts: Vec<String> =
                [("+", count(Mark::Add)), ("−", count(Mark::Del))].into_iter().filter(|(_, n)| *n > 0).map(|(c, n)| format!("{c}{n}")).collect();
            if !counts.is_empty() {
                s = format!("{s}  {}", counts.join(" "));
            }
        }
        // a Move Lines call's summary says all of it but the guard lines
        let detail = if diff.is_empty() && tool != "mcp__collab__move_lines" { serde_json::to_string_pretty(input).unwrap_or_default() } else { String::new() };
        let name = self.agents[i].name.clone();
        let ix = self.entry(&name, Some(i), Kind::Tool(ToolState::Running), s, detail);
        self.entries[ix].diff = diff;
        ix
    }

    fn tick_api_waits(&mut self) {
        let now = Instant::now();
        for a in &mut self.agents {
            if let Some((until, seconds, text)) = &mut a.api_wait {
                let next = until.saturating_duration_since(now).as_millis().div_ceil(1000) as u64;
                if *seconds != next {
                    *seconds = next;
                    *text = format!("API limit · retry in {next}s");
                }
            }
        }
    }

    fn api_attempt(&mut self, i: usize, attempt: agents::ApiAttempt) {
        use agents::ApiAttempt;
        if matches!(attempt, ApiAttempt::Begin) {
            self.agents[i].api_attempt = Some(Instant::now());
            self.agents[i].api_wait = None;
            self.runs[i] = None;
            return;
        }
        let a = &mut self.agents[i];
        a.api_wait = match attempt {
            ApiAttempt::Discard(Some(until)) => Some((until, u64::MAX, String::new())),
            _ => None,
        };
        if let Some(start) = a.api_attempt.take() {
            let mut last_text = None;
            for (ix, entry) in self.entries.iter_mut().enumerate().rev().take_while(|(_, e)| e.since >= start) {
                if entry.agent != Some(i) || entry.attempt != AttemptLine::Pending {
                    continue;
                }
                if matches!(attempt, ApiAttempt::Commit) {
                    entry.attempt = AttemptLine::Kept;
                    if last_text.is_none() && entry.kind == Kind::Text && self.live[i] != Some(ix) {
                        last_text = Some(ix);
                    }
                } else {
                    entry.attempt = AttemptLine::Discarded;
                    entry.text.clear();
                    entry.detail.clear();
                    if self.detail.is_some_and(|(at, _)| at == ix) {
                        self.detail = None;
                    }
                    if self.sel == Some(ix) {
                        self.sel = None;
                    }
                }
            }
            if matches!(attempt, ApiAttempt::Discard(_)) {
                self.live[i] = None;
            } else if last_text.is_some() {
                self.turns[i].1 = last_text;
            }
        }
        self.tick_api_waits();
    }

    fn agent_event(&mut self, i: usize, e: AgentEvent) {
        if matches!(e, AgentEvent::Exited | AgentEvent::TurnEnd { .. }) && (self.agents[i].api_attempt.is_some() || self.agents[i].api_wait.is_some()) {
            self.api_attempt(i, agents::ApiAttempt::Discard(None));
        }
        let name = self.agents[i].name.clone();
        // a turn collab did not start, as Claude Code's own on a background
        // shell's end: it works, and what comes for it waits for the turn's end
        let a = &mut self.agents[i];
        if a.status == Status::Idle && matches!(e, AgentEvent::Delta(_) | AgentEvent::Text(_) | AgentEvent::Thinking(_) | AgentEvent::ToolUse { .. }) {
            a.status = Status::Working;
            a.since.get_or_insert_with(Instant::now);
        }
        match e {
            AgentEvent::ApiAttempt(attempt) => self.api_attempt(i, attempt),
            AgentEvent::LoginNeeded(provider, need, reply) => {
                // signed out on purpose: no wake opens the window; the
                // turn ends, and what comes next waits (fable #10488)
                self.sign_state();
                if !self.signed_out && !self.waiting && !self.quit && !self.agents[i].removed && !self.agents[i].stopped {
                    self.open_sign_in(provider);
                    if let Some(group) = self.sign_in.as_mut().filter(|g| g.window.provider == provider) {
                        // the member's reason, not the /login's that opened it
                        group.window.need = need;
                        group.waiters.push((i, reply));
                    }
                }
            }
            // the /context the person asked for: its table goes to the
            // sheet, not the stream
            AgentEvent::Delta(_) if self.agents[i].context_asked => {}
            AgentEvent::Text(t) if self.agents[i].context_asked && t.starts_with("## Context Usage") => {
                // one collab cannot read: as it came
                let Some(u) = usage(&t) else {
                    self.entry(&name, Some(i), Kind::Text, t.clone(), t);
                    return;
                };
                // into the Context picker, open since it was asked: a reply
                // after its turn does not open it minutes later; the
                // terminal's /context @name says it in the stream too
                if !self.tern && !matches!(self.panel, Some((Panel::Context, _))) {
                    let rows = u.rows.iter().map(|(c, n, share)| format!("{c} {} ({share}%)", k(*n))).collect::<Vec<_>>().join(" · ");
                    self.info(format!("@{name}'s context: {} of {} · {rows}", k(u.used), k(u.window)));
                }
                let file = context_file(&self.paths, &name);
                if let Err(e) = std::fs::create_dir_all(file.parent().unwrap_or(&self.paths.data)).and_then(|()| std::fs::write(&file, &t)) {
                    crate::log!("collab: @{name}'s context table: {e}");
                }
                self.usages.insert(name, u);
                self.its_model(i);
            }
            AgentEvent::Delta(d) => match self.live[i] {
                Some(ix) => {
                    self.entries[ix].text.push_str(&d);
                    self.entries[ix].detail.push_str(&d);
                }
                None if d.trim().is_empty() => {}
                None => {
                    self.live[i] = Some(self.entry(&name, Some(i), Kind::Text, d.clone(), d));
                    self.runs[i] = None;
                }
            },
            AgentEvent::Text(t) => {
                // the whole text takes the place of the one written so far
                let ix = match self.live[i].take() {
                    Some(ix) => {
                        // its deltas showed a key a moment; the whole hides it
                        let t = secrets::mask(&t);
                        self.entries[ix].text.clone_from(&t);
                        self.entries[ix].detail = t;
                        ix
                    }
                    None => {
                        let first = t.clone();
                        self.entry(&name, Some(i), Kind::Text, first, t)
                    }
                };
                if self.agents[i].api_attempt.is_none() {
                    self.turns[i].1 = Some(ix);
                }
                self.runs[i] = None;
            }
            // a thought between tool calls leaves their run whole
            AgentEvent::Thinking(t) => {
                self.entry(&name, Some(i), Kind::Thinking, t, String::new());
            }
            // Only service-run searches occur inside an API attempt. Show
            // them without changing the local tool run or tool counters.
            AgentEvent::ToolUse { name: tool, input, .. } if self.agents[i].api_attempt.is_some() => {
                let ix = self.call_entry(i, &tool, &input);
                self.entries[ix].kind = Kind::Tool(ToolState::Ok);
            }
            AgentEvent::ToolResult { .. } if self.agents[i].api_attempt.is_some() => {}
            AgentEvent::ToolUse { id, name: tool, input } => {
                // a Codex member's way into plan mode: its next turn is one
                // once the call succeeds (an OpenAI member's too: its calls
                // come named as Claude Code's)
                if tool == "mcp__collab__plan_mode" && self.agents[i].harness.features().plan_mode_tool && !self.agents[i].planning {
                    self.agents[i].plan_call = Some(id.clone());
                }
                if agents::is_quiet_tool(&tool) {
                    // a call still running stays what it is doing
                    // nor does it take a compaction's place (task 1019)
                    if self.agents[i].calls.is_empty() && self.agents[i].doing_since.is_none() {
                        self.agents[i].doing = Some(secrets::mask(&agents::summary(&tool, &input, &self.agents[i].dir)));
                    }
                    return;
                }
                self.agents[i].calls.insert(id.clone(), crate::rules::call_key(&tool, &input));
                // no key in what it is doing
                if self.agents[i].doing_since.is_none() {
                    self.agents[i].doing = Some(secrets::mask(&agents::summary(&tool, &input, &self.agents[i].dir)));
                }
                if tool == "TodoWrite" {
                    self.agents[i].plan = agents::plan(&input);
                }
                let ix = self.call_entry(i, &tool, &input);
                self.tools.insert(id.clone(), ix);
                // a subagent works on after later calls: it stays out of runs
                if matches!(tool.as_str(), "Agent" | "Task") {
                    self.entries[ix].call = id;
                    self.entries[ix].sub = Some((input["subagent_type"].as_str().unwrap_or_default().to_owned(), String::new()));
                    self.runs[i] = None;
                    return;
                }
                if !self.entries[ix].diff.is_empty() || tool == "mcp__collab__move_lines" {
                    // a change to the code is what the person wants to see: it stays out of runs
                    self.runs[i] = None;
                    return;
                }
                // so is the member's plan: its latest only, the earlier ones hide
                if tool == "TodoWrite" {
                    let earlier = (0..ix).rev().find(|&k| {
                        let e = &self.entries[k];
                        e.agent == Some(i) && !e.hidden && e.text.starts_with("TodoWrite") && matches!(e.kind, Kind::Tool(_))
                    });
                    if let Some(k) = earlier {
                        self.entries[k].hidden = true;
                    }
                    self.runs[i] = None;
                    return;
                }
                // the run shows as its latest call; a failed call stays out of it
                if let Some(prev) = self.runs[i].filter(|&p| self.entries[p].kind != Kind::Tool(ToolState::Failed)) {
                    self.entries[prev].hidden = true;
                    self.entries[ix].run = self.entries[prev].run + 1;
                }
                self.runs[i] = Some(ix);
            }
            AgentEvent::ToolResult { id, is_error, text } => {
                // its plan_mode call kept the marker: its next turn is in
                // plan mode; a refused call leaves its mode as it was
                if self.agents[i].plan_call.as_ref() == Some(&id) {
                    self.agents[i].plan_call = None;
                    if !is_error && !self.agents[i].planning {
                        self.agents[i].planning = true;
                        self.agents[i].queue.push((0, agents::PLAN_TURN.into()));
                    }
                }
                if let Some(key) = self.agents[i].calls.remove(&id) {
                    self.repeated(i, key, &text);
                }
                // every call answered: it thinks again, not runs its last tool
                if self.agents[i].calls.is_empty() && self.agents[i].doing_since.is_none() {
                    self.agents[i].doing = None;
                }
                // a shell sent to the background says where its output goes
                if let Some((job, out)) =
                    text.strip_prefix("Command running in background with ID: ").and_then(|t| t.split_once(". Output is being written to: "))
                    && let Some(j) = self.agents[i].jobs.iter_mut().find(|j| j.id == job)
                {
                    j.out = Some(out.split(". ").next().unwrap_or(out).trim_end_matches('.').into());
                    // one waiting on a CI run: collab reads the run's jobs itself
                    let r = format!("{name}/{job}");
                    if let Some(args) = self.tools.get(&id).and_then(|&ix| self.entries[ix].text.strip_prefix("Bash ")).and_then(ci::watched)
                        && !self.watched.contains_key(&r)
                    {
                        self.watched.insert(r.clone(), None);
                        self.read_run(r, args, Duration::ZERO);
                    }
                }
                // a subagent sent to the background: its call runs on until
                // its report comes
                if text.starts_with("Async agent launched")
                    && let Some(&ix) = self.tools.get(&id)
                    && self.entries[ix].sub.is_some()
                {
                    // agentId: a1 (internal ID - …)
                    let task = text.split("agentId: ").nth(1).and_then(|t| t.split_whitespace().next()).unwrap_or_default();
                    self.entries[ix].bg = Some(task.to_owned());
                    return;
                }
                let Some(ix) = self.tools.remove(&id) else { return };
                // its subagent's steps whose results never came (cut short,
                // refused) end with it
                if !self.entries[ix].call.is_empty() {
                    let call = self.entries[ix].call.clone();
                    let open: Vec<String> = self.tools.iter().filter(|&(_, &s)| self.entries[s].under == call).map(|(s, _)| s.clone()).collect();
                    for s in open {
                        let k = self.tools.remove(&s).expect("found");
                        self.tool_ended(k, true, "its subagent ended before its result");
                    }
                }
                // on GitHub every pull request is the person's: collab says
                // which member opened it
                if !is_error
                    && self.entries[ix].detail.contains("gh pr create")
                    && let Some(url) = pr_url(&text)
                {
                    let n = url.rsplit('/').next().unwrap_or_default();
                    let about = About::of(&name, None, None);
                    let _ = self.hub.notice_to("pr", &format!("@{name} opened PR #{n}: {url}"), None, about);
                }
                self.tool_ended(ix, is_error, &text);
            }
            // a plan goes to the group, not to a card: a member reviews it,
            // then the person approves it, and the member waits in plan mode
            AgentEvent::Ask { request_id, tool, input, .. } if tool == "ExitPlanMode" => {
                // the plan itself, or the plan file Claude Code keeps it in
                let file = || input["planFilePath"].as_str().and_then(|p| std::fs::read_to_string(p).ok());
                let plan = input["plan"].as_str().map(str::to_owned).or_else(file).unwrap_or_default();
                let answer = match Some(plan.trim()).filter(|p| !p.is_empty()).map(|p| crate::server::plan(&self.hub, &name, p)) {
                    None => "collab found no plan in your ExitPlanMode: call it again with the plan".into(),
                    // only a plan posted waits for an approval
                    Some(Ok(a)) => {
                        self.agents[i].planning = true;
                        // in plan mode no move allowed before runs
                        crate::move_lines::revoke(&name);
                        a
                    }
                    Some(Err(e)) => {
                        self.error(format!("could not post @{name}'s plan: {e}"));
                        "collab could not post your plan; post it yourself as a plan".into()
                    }
                };
                if let Err(e) = self.agents[i].refuse(&request_id, &answer) {
                    self.error(format!("could not answer @{name}: {e}"));
                }
            }
            // Claude Code asks of each Move Lines call (rules::hook): the
            // member's mode answers it as it answers an Edit, a card only in
            // default; collab keeps the answer for that call
            AgentEvent::Ask { request_id, tool, input, suggestions }
                if tool == "mcp__collab__move_lines" && self.agents[i].harness == harness::Kind::Claude && self.move_mode(i, &request_id) != "default" =>
            {
                let mode = self.move_mode(i, &request_id);
                let a = &mut self.agents[i];
                let answered = match mode {
                    "plan" => a.refuse(&request_id, "Move Lines cannot edit files in plan mode."),
                    "acceptEdits" | "auto" => a.answer(&request_id, &input, &suggestions, true, false),
                    _ => a.refuse(&request_id, "Move Lines cannot verify the edit permission mode."),
                };
                if let Err(e) = answered {
                    self.error(format!("could not answer @{name}: {e}"));
                }
            }
            AgentEvent::Ask { request_id, tool, input, suggestions } => {
                let s = secrets::mask(&agents::summary(&tool, &input, &self.agents[i].dir));
                let detail = if tool == "mcp__collab__post" && input["body"].as_str().is_some() {
                    format!("{}\n\n{}", s, secrets::mask(input["body"].as_str().unwrap_or_default()))
                } else if tool.starts_with("mcp__collab__") {
                    s.clone()
                } else {
                    serde_json::to_string_pretty(&input).unwrap_or_default()
                };
                // what the person allowed always for another member, or before
                // this member's session, is allowed again unasked
                let rules = agents::allow_rules(&suggestions);
                if !rules.is_empty() && rules.iter().all(|r| agents::allowed(&self.paths).contains(r)) {
                    if let Err(e) = self.agents[i].answer(&request_id, &input, &suggestions, true, true) {
                        self.error(format!("could not answer @{name}: {e}"));
                    }
                    return;
                }
                let ix = self.entry(&name, Some(i), Kind::Ask(AskState::Pending), s, detail);
                self.entries[ix].ask = Some(AskReq { request_id, input, suggestions });
                self.asks.push_back(ix);
                self.agents[i].status = Status::Asking;
                self.bell();
            }
            AgentEvent::AskWithdrawn { request_id } => {
                if let Some(pos) = self.asks.iter().position(|&ix| self.entries[ix].ask.as_ref().is_some_and(|a| a.request_id == request_id)) {
                    let ix = self.asks.remove(pos).expect("found");
                    self.settle(ix, AskState::Withdrawn);
                }
            }
            // a resume that failed ends its turn before it starts: the
            // process's exit starts a new session
            AgentEvent::TurnEnd { .. } if self.agents[i].resuming => {}
            AgentEvent::Used(used) => {
                let a = &mut self.agents[i];
                for (sum, n) in a.used.iter_mut().zip(used) {
                    *sum += n;
                }
            }
            AgentEvent::Context(tokens, ttl) => {
                let a = &mut self.agents[i];
                a.context = tokens;
                // a reply that only read the cache keeps it as long again
                if let Some(ttl) = ttl.or(a.cache.map(|c| c.1)) {
                    a.cache = Some((Instant::now(), ttl));
                }
                // an OpenAI member's request is kept before its context
                // comes: its session's count goes on in the turn too
                self.tokens(i);
            }
            AgentEvent::Window(window) => self.agents[i].window = window,
            AgentEvent::TurnEnd { is_error, cost, window, error } => {
                self.remove_sign_in_waiter(i);
                // a Move Lines allowance is its turn's only
                crate::move_lines::revoke(&name);
                // what it was told meanwhile goes now: after this turn's
                // last reply, and what it read in it
                let a = &mut self.agents[i];
                let seen = self.hub.seen(&a.name);
                for t in a.turns.iter_mut().filter(|t| t.uuid.is_empty()) {
                    t.uuid.clone_from(&a.last_reply);
                    t.seen = seen;
                }
                // a failure nobody asked for, not a /stop
                let failed = is_error && !self.agents[i].stopped && !error.is_empty();
                self.withdraw_asks(i);
                self.runs[i] = None;
                self.live[i] = None;
                if let (true, Some(ix)) = std::mem::take(&mut self.turns[i]) {
                    self.entries[ix].fold = true;
                }
                if let Some(since) = self.agents[i].since {
                    let verb = match (failed, is_error) {
                        (true, _) => "failed",
                        (_, true) => "stopped",
                        _ => "finished",
                    };
                    self.turn_receipt(i, since, verb);
                }
                let was_context = self.agents[i].context_asked;
                // a work boundary: its turn ended with no task of its own
                // under way, so a big context is compacted, as after a merge,
                // and each later call reads less (Fable via semih #6696)
                // on the API route the window is for the card alone: a turn
                // compacts as with no window known, at 100k (fable #11654)
                let w = if self.uses_api(&self.agents[i]) {
                    0
                } else if window > 0 {
                    window
                } else {
                    self.agents[i].window
                };
                // so is one whose session began with another system prompt
                // or tool list, which only a compaction brings it (#7099)
                if !is_error
                    && !self.waiting
                    && !self.paused
                    && (compacts(self.agents[i].context, w, TURN_COMPACT_AT) || self.agents[i].prompt_stale)
                    && !self.works_on(&name)
                    && let Err(e) = self.agents[i].compact()
                {
                    self.error(format!("could not reach @{name}: {e}"));
                }
                self.agents[i].on_turn_end(cost, window);
                self.tokens(i);
                // a long cache ends with an hour idle, and the next call
                // writes the whole context again at twice the input's price:
                // shortly before, a big one is compacted while it is warm
                // (Fable via semih #7099 §1.2); a 5m cache has no time for it
                if let (false, Some((at, ttl)), Some(tx)) = (is_error, self.agents[i].cache, self.tx.clone())
                    && ttl > IDLE_MARGIN * 2
                    && self.agents[i].context >= IDLE_COMPACT_AT
                {
                    let who = name.clone();
                    let _ = thread::Builder::new().name("idle".into()).spawn(move || {
                        thread::sleep(ttl - IDLE_MARGIN);
                        let _ = tx.send(Ev::Idle(who, at));
                    });
                }
                // tern: a member's /context table once, after its first
                // turn, so the Context picker has it at once from then on
                if self.tern
                    && self.agents[i].harness.features().context
                    && !was_context
                    && !is_error
                    && !self.waiting
                    && !self.paused
                    && !self.usages.contains_key(&name)
                    && !self.agents[i].context_waits()
                    && self.context_auto.insert(name.clone())
                    && let Err(e) = self.agents[i].ask_context()
                {
                    self.error(format!("could not reach @{name}: {e}"));
                }
                self.keep_turn(i);
                self.costed(&name);
                self.over_budget(i);
                // a turn ended since its last failure: that card's Retry and
                // its timer are past
                if let Some(ix) = self.entries.iter().rposition(|e| e.agent == Some(i) && e.topic == "failed") {
                    self.entries[ix].topic = "retried".into();
                }
                if failed {
                    // a failure nobody asked for: the member waits until told
                    // to go on, as Retry does; collab tells it on its own
                    // later when the error is one that passes
                    let tries = self.retries.get(&name).copied().unwrap_or(0);
                    let mut text = format!("@{name}'s turn failed: {error}");
                    // the ChatGPT plan's usage limit: no request until the
                    // person chooses Retry, as OpenAI's errors page asks
                    self.agents[i].limited = error.contains(harness::openai::USAGE_LIMIT);
                    if self.agents[i].limited {
                        // a timer from a failure before is spent: only the
                        // person's Retry ends the hold
                        self.retries.remove(&name);
                        text = format!("{text}; collab sends @{name} nothing until you choose Retry");
                    } else if let Some(after) = retry_after(&error, tries)
                        && let Some(tx) = self.tx.clone()
                    {
                        self.retries.insert(name.clone(), tries + 1);
                        let at = chrono::Local::now() + chrono::TimeDelta::from_std(after).unwrap_or_default();
                        text = format!("{text}; collab retries at {}", at.format("%H:%M"));
                        let who = name.clone();
                        let _ = thread::Builder::new().name("retry".into()).spawn(move || {
                            thread::sleep(after);
                            let _ = tx.send(Ev::Retry(who, tries + 1));
                        });
                    }
                    let ix = self.entry(&name, Some(i), Kind::Info, text, error);
                    self.entries[ix].topic = "failed".into();
                } else {
                    self.retries.remove(&name);
                }
                if is_error && !failed {
                    self.info(format!("@{name}'s turn ended early (interrupted or failed)"));
                }
                if self.waiting || self.paused {
                    // what came during the turn waits for the restart or /resume too
                    let queue = std::mem::take(&mut self.agents[i].queue);
                    self.held.extend(queue.into_iter().map(|(about, t)| (name.clone(), about, t)));
                }
                self.flush_member(i);
            }
            // silent in Claude Code's output otherwise: the person sees why
            // a member may have forgotten something
            // what it does, from the compaction's start, until it ends: also
            // before its turn's first request (task 1019)
            AgentEvent::Compacting(on) => {
                let a = &mut self.agents[i];
                (a.doing, a.doing_since) = if on { (Some(agents::COMPACTING.into()), Some(Instant::now())) } else { (None, None) };
            }
            AgentEvent::Compacted { auto, before, after } => {
                // codex says no more of one than that it happened: asked,
                // when collab asked this member for one
                let how = if auto && !self.agents[i].compacting { "it was full" } else { "asked" };
                // no "0K" when Claude Code gave no count
                let text = match (before / 1000, after / 1000) {
                    (0, _) => format!("@{name}'s context was compacted ({how})"),
                    (k, 0) => format!("@{name}'s context was compacted ({how}; {k}K tokens before)"),
                    (k, a) => format!("@{name}'s context was compacted ({how}; {k}K → {a}K tokens)"),
                };
                let ix = self.entry(&name, Some(i), Kind::Info, text, String::new());
                self.entries[ix].topic = "compacted".into();
                // its context is the summary now, not what the last reply
                // said: a merge before its next reply sees no big context.
                // With no count of it (Claude Code's own), unknown until
                // that reply: the old size would compact it again
                self.agents[i].context = after;
                // and goes on with this process's system prompt and tools
                self.agents[i].prompt_taken(&self.paths);
                // the board it read may be gone from its context: whole again
                self.hub.forget_board(&name);
                // a summary may drop what it holds and owes: the board's word
                // on it, after the turn under way (alive only: no start);
                // only after one collab asked for, a turn of its own: one
                // in the middle of its work goes on in that turn, and the
                // note at its end would start another for nothing (#7099 §2.9)
                if self.agents[i].compacting
                    && let Some(note) = self.compacted_note(&name)
                    && matches!(self.agents[i].status, Status::Idle | Status::Working | Status::Asking)
                {
                    self.tell(i, 0, note);
                }
                // one collab asked for, after a merge or /compact: its numbers
                // stay with the member's last finished task, to weigh it later
                if !auto
                    && before > 0
                    && after > 0
                    && let Ok(Some(task)) = self.hub.read(|s| s.last_done(&name))
                {
                    let _ = self.hub.add_metric(task, SYSTEM, "context before", before as f64, Some("tokens"), None, Some("compacted"));
                    let _ = self.hub.add_metric(task, SYSTEM, "context after", after as f64, Some("tokens"), None, Some("compacted"));
                }
            }
            // the shells it runs in the background now: one already known
            // keeps its start and output file
            AgentEvent::Jobs(now) => {
                if !self.agents[i].harness.features().jobs {
                    return;
                }
                let mut before = std::mem::take(&mut self.agents[i].jobs);
                self.agents[i].jobs = now
                    .into_iter()
                    .map(|(id, what)| match before.iter().position(|j| j.id == id) {
                        Some(k) => agents::Job { what, ..before.swap_remove(k) },
                        None => agents::Job { id, what, since: std::time::Instant::now(), out: None },
                    })
                    .collect();
            }
            // a subagent's step: under its Agent call, for that call's sheet;
            // none of it is the member's own (its doing, runs or turn)
            AgentEvent::Step { parent, event } => {
                let ix = match *event {
                    AgentEvent::ToolUse { id, name: tool, input } => {
                        let ix = self.call_entry(i, &tool, &input);
                        self.tools.insert(id, ix);
                        ix
                    }
                    AgentEvent::ToolResult { id, is_error, text } => {
                        if let Some(&ix) = self.tools.get(&id).filter(|&&ix| self.entries[ix].under == parent) {
                            self.tools.remove(&id);
                            self.tool_ended(ix, is_error, &text);
                        }
                        return;
                    }
                    AgentEvent::Text(t) if !t.trim().is_empty() => self.entry(&name, Some(i), Kind::Text, t.clone(), t),
                    _ => return,
                };
                self.entries[ix].under = parent;
            }
            // a background subagent's progress, on its Agent call's card
            AgentEvent::SubAgent { id, doing, last, calls } => {
                if let Some(&ix) = self.tools.get(&id)
                    && let Some(sub) = &mut self.entries[ix].sub
                {
                    let calls = match calls {
                        0 => String::new(),
                        1 => " · 1 tool call".into(),
                        n => format!(" · {n} tool calls"),
                    };
                    sub.1 = [doing.as_str(), last.as_str()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ") + &calls;
                }
            }
            // its report ends the call, as a result would have
            AgentEvent::SubAgentDone { id, is_error, report } => {
                if self.tools.get(&id).is_some_and(|&ix| self.entries[ix].sub.is_some()) {
                    self.agent_event(i, AgentEvent::ToolResult { id, is_error, text: report });
                }
            }
            AgentEvent::Session(id) => {
                let a = &mut self.agents[i];
                a.resuming = false;
                a.first = None;
                if a.session.as_deref() != Some(&id) {
                    let origin = a.origin.clone();
                    if let Err(e) = self.hub.write(|s| s.save_session(&name, &id, origin.as_deref())) {
                        self.error(format!("could not save @{name}'s session: {e}"));
                    }
                    self.agents[i].session = Some(id);
                }
                // a OpenAI start reads the plan's list first
                self.fit_openai();
                // a session begun (/clear) or gone on with (a restart)
                self.tokens(i);
            }
            // without its collab server a member has none of the group's
            // tools: said once, as it fails, not again each turn it stays so
            AgentEvent::Init(init) => {
                let collab = |n: &crate::agents::Init| n.servers.iter().find(|(s, _)| s == "collab").map(|(_, st)| st.clone());
                let now = collab(&init);
                if now.as_deref() == Some("failed") && self.agents[i].init.as_ref().and_then(collab) != now {
                    self.error(format!("@{name}'s collab MCP server failed to connect: it cannot read, post or claim; /restart starts it again"));
                }
                self.agents[i].init = Some(init);
                self.its_model(i);
            }
            // its new conversation knows nothing: it starts as a newcomer
            // does, the group unread, as when Claude Code's session is gone
            AgentEvent::SessionGone(why) => {
                self.hub.rewind(&name, REREAD);
                let a = &mut self.agents[i];
                if a.rewind_at.take().is_some() {
                    a.queue.push((0, format!("The rewind could not restore your history.\n{}", agents::NEWCOMER)));
                } else {
                    a.queue.push((0, agents::NEWCOMER.into()));
                }
                a.read_due = true;
                // the old conversation's points to rewind to and to ask
                // beside (/btw) went with it
                a.turns.clear();
                a.last_reply.clear();
                let why = if why.is_empty() { why } else { format!(" ({why})") };
                self.info(format!("@{name}'s session could not be continued{why}; it starts a new one"));
            }
            AgentEvent::CredentialTransition(note) => self.info(format!("@{name}: {note}")),
            AgentEvent::Reply(u) => self.agents[i].last_reply = u,
            // one account's limits, so one word for the group: a window
            // that leaves "allowed" is said as it does, not again each call
            // that finds it so, though every member's calls report it; an
            // event may carry only some windows, so each is kept by its name
            // the Member sheet's head says it from now
            AgentEvent::Model(model) => {
                let a = &mut self.agents[i];
                // another model's size is not this one's: unknown until a
                // table or a turn's end says it
                if a.init.as_ref().is_some_and(|i| i.model != model) {
                    (a.window, a.told_window) = (0, 0);
                }
                if let Some(init) = &mut a.init {
                    init.model = model;
                }
                self.its_model(i);
            }
            AgentEvent::StopRefused(why) => self.error(format!("@{name} could not stop a background task: {why}")),
            AgentEvent::Limits(limits) => self.take_limits(limits),
            // what the person might write next, to the member that thought
            // of it: the empty composer offers it, Tab takes it;
            // not one that guesses collab's own word to it
            AgentEvent::Suggestion(text) => {
                if !self.agents[i].harness.features().suggestions {
                    return;
                }
                let text = text.trim();
                if !text.is_empty() && !text.starts_with("[collab]") {
                    let mine = format!("@{name} ");
                    self.ghosts.retain(|g| !g.starts_with(&mine));
                    self.ghosts.push(format!("{mine}{text}"));
                }
            }
            // its session is gone only when Claude Code says so: an exit for
            // another reason (a typo in env/<name>) keeps it (Fable #7099 §2.7)
            AgentEvent::Exited
                if self.agents[i].resuming
                    && std::fs::read_to_string(self.paths.data.join(format!("{name}.stderr"))).is_ok_and(|e| e.contains("No conversation found")) =>
            {
                let a = &mut self.agents[i];
                a.on_exit();
                a.resuming = false;
                a.session = None;
                let first = a.first.take();
                if let Err(e) = self.hub.write(|s| s.forget_session(&name)) {
                    self.error(format!("could not forget @{name}'s session: {e}"));
                }
                self.info(format!("@{name}'s session could not be continued; it starts a new one"));
                if let Some(text) = first {
                    self.tell(i, 0, text);
                }
                // a wake that waited for the old one's server goes to the new one
                let a = &mut self.agents[i];
                for (about, text) in std::mem::take(&mut a.queue) {
                    self.tell(i, about, text);
                }
            }
            AgentEvent::Exited => {
                self.remove_sign_in_waiter(i);
                // one that ran, not one that failed to start, is started again
                // for what waits for it; the message a start was for waits
                // with the rest (Fable #7099 §2.8)
                let a = &mut self.agents[i];
                let ran = !a.resuming && a.joining.is_none();
                a.resuming = false;
                if let Some(text) = a.first.take() {
                    a.queue.insert(0, (0, text));
                }
                // its subagents ended with it: their reports, and their own
                // calls' results, never come
                let subs: Vec<String> = self
                    .tools
                    .iter()
                    .filter(|&(_, &ix)| self.entries[ix].agent == Some(i) && (self.entries[ix].sub.is_some() || !self.entries[ix].under.is_empty()))
                    .map(|(id, _)| id.clone())
                    .collect();
                for id in subs {
                    self.agent_event(i, AgentEvent::ToolResult { id, is_error: true, text: "its member's process ended before the report".into() });
                }
                self.withdraw_asks(i);
                self.turns[i] = (false, None);
                self.runs[i] = None;
                self.live[i] = None;
                // a turn its process ended in keeps what its requests used,
                // not the next turn, and a done in it is measured now: no
                // TurnEnd comes for it, and the next turn is not its task's
                if self.agents[i].used != [0; 4] {
                    self.keep_turn(i);
                }
                // a part it gave back in that turn has no price: none came
                self.end_parts(&name, None, false);
                self.costed(&name);
                self.agents[i].on_exit();
                // told mid-turn and that turn never ended: no point to go back to
                self.agents[i].turns.retain(|t| !t.uuid.is_empty());
                // a rewind waited for it to end: the fork starts on its note
                if let Some(note) = self.agents[i].rewound.take() {
                    self.tell(i, 0, note);
                } else if ran && !self.agents[i].removed && !self.agents[i].queue.is_empty() {
                    self.info(format!("@{name}'s process ended with messages waiting for it; it starts again"));
                    for (about, text) in std::mem::take(&mut self.agents[i].queue) {
                        self.tell(i, about, text);
                    }
                } else if !self.agents[i].removed {
                    self.info(format!("@{name}'s process ended; a message to @{name} starts it again"));
                }
            }
        }
    }

    fn withdraw_asks(&mut self, agent: usize) {
        let mine: Vec<usize> = self.asks.iter().copied().filter(|&ix| self.entries[ix].agent == Some(agent)).collect();
        self.asks.retain(|ix| !mine.contains(ix));
        for ix in mine {
            self.settle(ix, AskState::Withdrawn);
        }
    }

    /// Marks a request answered and puts its member back to work.
    fn settle(&mut self, ix: usize, state: AskState) {
        self.entries[ix].kind = Kind::Ask(state);
        // how long the member waited on it, for the Tape
        let e = &mut self.entries[ix];
        e.took = e.took.or(Some(e.since.elapsed()));
        if let Some(a) = self.entries[ix].agent {
            let still = self.asks.iter().any(|&j| self.entries[j].agent == Some(a));
            if !still && self.agents[a].status == Status::Asking {
                self.agents[a].status = Status::Working;
            }
        }
    }

    fn answer(&mut self, allow: bool, always: bool) {
        let Some(ix) = self.asks.pop_front() else { return };
        let (Some(a), Some(req)) = (self.entries[ix].agent, self.entries[ix].ask.as_ref()) else { return };
        // always is the group's, past this session: every member starts
        // with it, and one running is not asked it again
        let rules = if allow && always { agents::allow_rules(&req.suggestions) } else { Vec::new() };
        if let Err(e) = self.agents[a].answer(&req.request_id, &req.input, &req.suggestions, allow, always) {
            let name = self.agents[a].name.clone();
            self.error(format!("could not answer @{name}: {e}"));
        }
        if !rules.is_empty()
            && let Err(e) = agents::keep_allowed(&self.paths, &rules)
        {
            self.error(format!("could not keep the rule: {e}"));
        }
        self.settle(ix, if allow { AskState::Allowed } else { AskState::Denied });
    }

    fn key(&mut self, k: KeyEvent) {
        if let Some(group) = &mut self.sign_in {
            if let Some(action) = group.window.key(k)
                && let Some(copy) = self.on_msg(tsp::Msg::SignInAction(action)).copy
            {
                let mut out = io::stdout();
                let _ = out.write_all(copy.as_bytes());
                let _ = out.flush();
            }
            return;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        // Ctrl+D leaves, as a shell's end of input: only with nothing being
        // written, so a slip loses no message; Ctrl+C no longer
        // does, so a copy's habit does not stop the group
        if ctrl && k.code == KeyCode::Char('d') {
            self.quit = self.input.text().is_empty();
            return;
        }
        // the tape is modal, as tern's: Esc closes it, ↑↓ and PgUp/PgDn
        // scroll its lanes, other keys go nowhere
        if self.tape {
            let page = self.tape_top.get().1.max(1) as isize;
            match k.code {
                KeyCode::Up => self.scroll_tape(-1),
                KeyCode::Down => self.scroll_tape(1),
                KeyCode::PageUp => self.scroll_tape(-page),
                KeyCode::PageDown => self.scroll_tape(page),
                _ => self.tape = k.code != KeyCode::Esc,
            }
            return;
        }
        // Ctrl+P: My Messages, opened or closed (Ctrl+G, K, Y and J are
        // tern's editor chords while something is written)
        if ctrl && k.code == KeyCode::Char('p') {
            self.panel = (self.panel.map(|(p, _)| p) != Some(Panel::Inbox)).then_some((Panel::Inbox, 0));
            return;
        }
        if let Some((Panel::Inbox, scroll)) = self.panel {
            match (self.reading, k.code) {
                // Esc in a conversation goes back to the list, as ← Back
                // does; on the list it closes the window (semih #4841)
                (Some(_), KeyCode::Esc) => return self.read(None),
                // on the list ↑↓ pick a conversation and Enter opens it, in
                // tern too (semih #7730)
                (None, KeyCode::Up) => return self.panel = Some((Panel::Inbox, scroll.saturating_sub(1))),
                (None, KeyCode::Down) => return self.panel = Some((Panel::Inbox, (scroll + 1).min(self.inbox().len().saturating_sub(1) as u16))),
                // PgUp PgDn a page of them, never past the last (Fable #8)
                (None, KeyCode::PageUp) => return self.panel = Some((Panel::Inbox, scroll.saturating_sub(10))),
                (None, KeyCode::PageDown) => {
                    return self.panel = Some((Panel::Inbox, scroll.saturating_add(10).min(self.inbox().len().saturating_sub(1) as u16)));
                }
                (None, KeyCode::Enter) => {
                    if let Some(&(i, ..)) = self.inbox().get(scroll as usize) {
                        self.read(Some(i));
                    }
                    return;
                }
                // the rest are tern's buttons and clicks
                _ if self.tern => {}
                // Ctrl+G shows it in the stream, as Show in stream does
                (Some(i), KeyCode::Char('g')) if ctrl => {
                    self.goto(i);
                    self.sel = Some(i);
                    return;
                }
                // Ctrl+R reviews a plan in it, as Enter on its card in the
                // stream does (semih #6282)
                (Some(i), KeyCode::Char('r')) if ctrl && let Some(p) = self.plan_in(i) => return self.open_plan(p),
                // its lines from the newest up
                (Some(_), KeyCode::PageUp) => return self.panel = Some((Panel::Inbox, scroll.saturating_add(10).min(self.panel_end.get()))),
                (Some(_), KeyCode::PageDown) => return self.panel = Some((Panel::Inbox, scroll.saturating_sub(10))),
                _ => {}
            }
        }
        // a note on a line of the Diff panel takes the keys: Enter adds it,
        // Esc drops it, and either gives the draft back
        if self.noting.is_some() {
            match k.code {
                KeyCode::Enter if k.modifiers.is_empty() => return self.add_note(),
                KeyCode::Esc => return self.drop_note(),
                _ => {}
            }
        }
        // the Diff panel's keys, as tern's clicks: ←→ a file, ↑↓ a line,
        // Enter a note on it, a or b the verdict, written in the composer
        if !self.tern
            && self.noting.is_none()
            && let (Some((Panel::Diff, row)), Some((id, _, files, pick))) = (self.panel, &self.diff)
        {
            let (id, n, pick) = (*id, files.len().max(1), *pick);
            let mut last = files.get(pick).map_or(0, |f| tsp::patch_rows(&f.1).len().saturating_sub(1)) as u16;
            // a commit's scrolls no further than its last line in view
            if id.is_none() {
                last = last.min(self.panel_end.get());
            }
            let file = |d: &mut Option<(Option<i64>, String, Vec<DiffFile>, usize)>, to: usize| {
                if let Some(d) = d {
                    d.3 = to;
                }
            };
            match k.code {
                KeyCode::Up => self.panel = Some((Panel::Diff, row.saturating_sub(1))),
                KeyCode::Down => self.panel = Some((Panel::Diff, (row + 1).min(last))),
                KeyCode::PageUp => self.panel = Some((Panel::Diff, row.saturating_sub(20))),
                KeyCode::PageDown => self.panel = Some((Panel::Diff, row.saturating_add(20).min(last))),
                KeyCode::Left | KeyCode::BackTab => {
                    file(&mut self.diff, (pick + n - 1) % n);
                    self.panel = Some((Panel::Diff, 0));
                }
                KeyCode::Right | KeyCode::Tab => {
                    file(&mut self.diff, (pick + 1) % n);
                    self.panel = Some((Panel::Diff, 0));
                }
                KeyCode::Enter => self.note_on(row as usize),
                KeyCode::Char(c @ ('a' | 'b')) if !ctrl => {
                    if let Some(id) = id {
                        self.input.set(format!("/review {id} {} ", if c == 'a' { "ok" } else { "back" }));
                        self.panel = None;
                    }
                }
                KeyCode::Esc | KeyCode::Char('q') => self.panel = None,
                _ => {}
            }
            return;
        }
        // the Plan panel's: ↑↓ a row, Enter a note on it, a approves, b
        // sends back (with a note), in one post to its author
        if !self.tern
            && self.noting.is_none()
            && let (Some((Panel::Plan, row)), Some((i, _))) = (self.panel, &self.plan)
        {
            let last = tsp::plan_rows(&self.entries[*i].detail).len().saturating_sub(1) as u16;
            match k.code {
                KeyCode::Up => self.panel = Some((Panel::Plan, row.saturating_sub(1))),
                KeyCode::Down => self.panel = Some((Panel::Plan, (row + 1).min(last))),
                KeyCode::PageUp => self.panel = Some((Panel::Plan, row.saturating_sub(20))),
                KeyCode::PageDown => self.panel = Some((Panel::Plan, row.saturating_add(20).min(last))),
                KeyCode::Enter => self.note_at(row as usize),
                KeyCode::Char(c @ ('a' | 'b')) if !ctrl => self.plan_verdict(c == 'a'),
                KeyCode::Esc | KeyCode::Char('q') => self.panel = None,
                _ => {}
            }
            return;
        }
        // the Context picker's: ↑↓ a member (asked unless its table is
        // kept), Enter asks it again
        if !self.tern
            && let Some((Panel::Context, _)) = self.panel
        {
            let names: Vec<String> = self.agents.iter().filter(|a| !a.removed).map(|a| a.name.clone()).collect();
            let at = names.iter().position(|n| *n == self.context_pick).unwrap_or(0);
            match k.code {
                KeyCode::Up | KeyCode::Down if !names.is_empty() => {
                    let to = if k.code == KeyCode::Up { at.saturating_sub(1) } else { (at + 1).min(names.len() - 1) };
                    let ask = !self.usages.contains_key(&names[to]);
                    self.pick_context(&names[to].clone(), ask);
                }
                KeyCode::Enter if !names.is_empty() => self.pick_context(&names[at].clone(), true),
                KeyCode::Esc | KeyCode::Char('q') => self.panel = None,
                _ => {}
            }
            return;
        }
        // the Members window's: Tab a member, ↑↓ a model and Enter switches
        // to it, ←→ its effort at once, as tern's clicks
        if !self.tern
            && let Some((Panel::Members, at)) = self.panel
        {
            let members: Vec<usize> = (0..self.agents.len()).filter(|&i| !self.agents[i].removed).collect();
            let picked = members.iter().position(|&i| Some(&self.agents[i].name) == self.crew.as_ref()).unwrap_or(0);
            let Some(&i) = members.get(picked) else {
                self.panel = None;
                return;
            };
            let effort = EFFORTS.iter().position(|e| *e == self.agents[i].effort.as_deref().unwrap_or("default")).unwrap_or(0);
            match k.code {
                KeyCode::Tab | KeyCode::BackTab => {
                    let to = if k.code == KeyCode::Tab { (picked + 1) % members.len() } else { (picked + members.len() - 1) % members.len() };
                    self.crew = Some(self.agents[members[to]].name.clone());
                    self.panel = Some((Panel::Members, self.members_at()));
                }
                KeyCode::Up => self.panel = Some((Panel::Members, at.saturating_sub(1))),
                KeyCode::Down => self.panel = Some((Panel::Members, (at + 1).min(self.picker_models().count() as u16 - 1))),
                KeyCode::Enter => {
                    if let Some((model, _)) = self.picker_models().nth(at as usize) {
                        self.on_msg(tsp::Msg::SetModel(i, model));
                    }
                }
                KeyCode::Left | KeyCode::Right => {
                    let to = if k.code == KeyCode::Left { effort.saturating_sub(1) } else { (effort + 1).min(EFFORTS.len() - 1) };
                    self.on_msg(tsp::Msg::SetEffort(i, EFFORTS[to].to_owned()));
                }
                KeyCode::Char('r') if !ctrl => {
                    let on = ROLES.iter().position(|&r| r == self.hub.role(&self.agents[i].name)).unwrap_or(0);
                    self.on_msg(tsp::Msg::SetRole(i, ROLES[(on + 1) % ROLES.len()]));
                }
                KeyCode::Char('t') if ctrl => self.panel = Some((Panel::Tasks, 0)),
                KeyCode::Esc | KeyCode::Char('q') => self.panel = None,
                KeyCode::Char('o') if ctrl => self.panel = None,
                _ => {}
            }
            return;
        }
        // Esc closes the tray's peek first, as its ×, but an entry's box
        // over it first (Fable #10)
        if !self.tern && self.panel.is_none() && self.detail.is_none() && self.peek.is_some() && k.code == KeyCode::Esc {
            self.peek = None;
            return;
        }
        // a member's sheet follows its newest; ↑↓ and PgUp/PgDn go back
        // from it and forth again
        if !self.tern
            && let Some((open @ (Panel::Member(_) | Panel::Steps), up)) = self.panel
        {
            let end = self.panel_end.get();
            self.panel = match k.code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => None,
                KeyCode::Char('t') if ctrl => Some((Panel::Tasks, 0)),
                KeyCode::Char('o') if ctrl => Some((Panel::Members, self.members_at())),
                KeyCode::Up => Some((open, up.saturating_add(1).min(end))),
                KeyCode::Down => Some((open, up.saturating_sub(1))),
                KeyCode::PageUp => Some((open, up.saturating_add(20).min(end))),
                KeyCode::PageDown => Some((open, up.saturating_sub(20))),
                _ => Some((open, up)),
            };
            return;
        }
        // the /model, /effort and /rewind pickers': ↑↓ a row, Enter takes
        // it, as tern's click does
        if !self.tern
            && let Some((open @ (Panel::Model(i) | Panel::Effort(i) | Panel::Rewind(i)), at)) = self.panel
        {
            let turns = self.agents[i].turns.len();
            let rows = match open {
                Panel::Model(_) => self.picker_models().count(),
                Panel::Effort(_) => EFFORTS.len(),
                _ => turns,
            };
            let at = match (open, self.rewind_ask) {
                // the row of the message asked about, whatever came in since
                (Panel::Rewind(_), Some((k, _))) => turns.saturating_sub(1 + k),
                _ => (at as usize).min(rows.saturating_sub(1)),
            };
            match k.code {
                KeyCode::Up | KeyCode::Down if rows > 0 => {
                    let to = if k.code == KeyCode::Up { at.saturating_sub(1) } else { (at + 1).min(rows - 1) };
                    self.panel = Some((open, to as u16));
                    // the newest first: the preview shows the one picked
                    if let Panel::Rewind(_) = open {
                        self.on_msg(tsp::Msg::RewindPick((turns - 1 - to).to_string()));
                    }
                }
                KeyCode::Enter if rows > 0 => {
                    let m = match open {
                        Panel::Model(_) => tsp::Msg::Model(self.picker_models().nth(at).map_or_else(|| "default".into(), |(model, _)| model)),
                        Panel::Effort(_) => tsp::Msg::Effort(EFFORTS[at].to_owned()),
                        // the first Enter asks, as tern's confirm strip does
                        // the one it asked about, whatever came in since
                        _ if let Some((k, _)) = self.rewind_ask => tsp::Msg::Rewind(k.to_string()),
                        _ => tsp::Msg::RewindAsk((turns - 1 - at).to_string()),
                    };
                    self.on_msg(m);
                }
                // Esc on the question keeps the conversation and the picker
                KeyCode::Esc | KeyCode::Char('q') if matches!(open, Panel::Rewind(_)) && self.rewind_ask.is_some() => {
                    self.rewind_ask = None;
                    self.panel = Some((open, at as u16));
                }
                KeyCode::Esc | KeyCode::Char('q') => self.panel = None,
                _ => {}
            }
            return;
        }
        // the Copy picker's: ↑↓ a row, Enter copies it by OSC 52 (as a
        // click on it in tern), PgUp PgDn scroll its preview
        if !self.tern
            && let Some((Panel::Copy, scroll)) = self.panel
        {
            let ids: Vec<String> = self.copy_rows().into_iter().map(|r| r.0).collect();
            let at = ids.iter().position(|id| *id == self.copy_pick).unwrap_or(0);
            match k.code {
                KeyCode::Up | KeyCode::Down if !ids.is_empty() => {
                    let to = if k.code == KeyCode::Up { at.saturating_sub(1) } else { (at + 1).min(ids.len() - 1) };
                    self.copy_pick = ids[to].clone();
                    self.panel = Some((Panel::Copy, 0));
                }
                KeyCode::PageUp => self.panel = Some((Panel::Copy, scroll.saturating_sub(10))),
                KeyCode::PageDown => self.panel = Some((Panel::Copy, scroll.saturating_add(10).min(self.panel_end.get()))),
                KeyCode::Enter if !ids.is_empty() => {
                    if let Some(osc) = self.on_msg(tsp::Msg::Copy(ids[at].clone())).copy {
                        let mut out = io::stdout();
                        let _ = out.write_all(osc.as_bytes());
                        let _ = out.flush();
                        self.info("copied: the terminal puts it on the clipboard if it takes OSC 52".into());
                    }
                }
                KeyCode::Esc | KeyCode::Char('q') => self.panel = None,
                _ => {}
            }
            return;
        }
        // Ctrl+B: the Branch panel, as the branch seg's click in tern
        if !self.tern && ctrl && k.code == KeyCode::Char('b') {
            return self.open_branch();
        }
        // its keys: ↑↓ a row and its change, Enter the rest of the commits,
        // m merges a branch that waits, PgUp PgDn scroll the change
        if !self.tern
            && let Some((Panel::Branch, scroll)) = self.panel
        {
            let ids: Vec<String> = self.branch_rows().into_iter().filter_map(|(id, _)| id).collect();
            let at = ids.iter().position(|id| *id == self.branch_pick);
            let to = |by: isize| at.map_or(0, |a| a.saturating_add_signed(by).min(ids.len().saturating_sub(1)));
            match k.code {
                KeyCode::Up | KeyCode::Down if !ids.is_empty() => {
                    let id = ids[to(if k.code == KeyCode::Up { -1 } else { 1 })].clone();
                    // "N more" opens on Enter, not as it is passed
                    if id == "c:more" {
                        self.branch_pick = id;
                    } else {
                        self.pick_branch_row(&id);
                    }
                    self.panel = Some((Panel::Branch, 0));
                }
                KeyCode::Enter if self.branch_pick == "c:more" => {
                    self.pick_branch_row("c:more");
                    // on the first commit it did not list
                    if let Some(id) = self.branch_rows().into_iter().filter_map(|(id, _)| id).filter(|id| id.starts_with("c:")).nth(tsp::COMMITS_SHOWN) {
                        self.pick_branch_row(&id);
                    }
                }
                KeyCode::PageUp => self.panel = Some((Panel::Branch, scroll.saturating_sub(20))),
                KeyCode::PageDown => self.panel = Some((Panel::Branch, scroll.saturating_add(20).min(self.panel_end.get()))),
                KeyCode::Char('m') if !ctrl => {
                    if let Some(name) = self.branch_pick.strip_prefix("m:").filter(|n| self.hub.ready().iter().any(|(r, _)| r == n)).map(str::to_owned) {
                        self.panel = None;
                        self.merge(&format!("@{name}"));
                    }
                }
                KeyCode::Esc | KeyCode::Char('q') => self.panel = None,
                _ => {}
            }
            return;
        }
        if !self.tern
            && let Some((Panel::Spend, _)) = self.panel
        {
            match k.code {
                KeyCode::Enter if self.spend_detail.is_some() => {
                    self.spend_detail = None;
                    return;
                }
                KeyCode::Left | KeyCode::Right => return self.next_spend_detail(k.code == KeyCode::Left),
                _ => {}
            }
        }
        // a reply under a post in My messages takes the keys but Esc
        if let Some((open, scroll)) = self.panel
            && ((self.replying().is_none() && self.noting.is_none()) || k.code == KeyCode::Esc)
        {
            self.panel = match k.code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => None,
                // its own key closes a panel, the other's switches to it
                KeyCode::Char('t') if ctrl => (open != Panel::Tasks).then_some((Panel::Tasks, 0)),
                KeyCode::Char('o') if ctrl => (open != Panel::Members).then_some((Panel::Members, self.members_at())),
                KeyCode::Up => Some((open, scroll.saturating_sub(1))),
                KeyCode::Down => Some((open, scroll.saturating_add(1).min(self.panel_end.get()))),
                KeyCode::PageUp => Some((open, scroll.saturating_sub(20))),
                KeyCode::PageDown => Some((open, scroll.saturating_add(20).min(self.panel_end.get()))),
                _ => Some((open, scroll)),
            };
            return;
        }
        if self.detail.is_some() {
            match k.code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => self.detail = None,
                KeyCode::Up => self.scroll_detail(-1),
                KeyCode::Down => self.scroll_detail(1),
                KeyCode::PageUp => self.scroll_detail(-20),
                KeyCode::PageDown => self.scroll_detail(20),
                _ => {}
            }
            return;
        }
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        // with the stream lifted or an entry picked, Esc returns it to its
        // end, as its last row says, and denies or puts off nothing (Fable #1)
        if k.code == KeyCode::Esc && (self.sel.is_some() || self.lift.get() != 0) {
            return self.key_rest(k);
        }
        // a member's permission ask takes them first, as Claude Code's
        // (semih #5872), with nothing written: ↑↓ or 1–3 move its ❯, Enter
        // answers with it, Esc denies; a number does not answer, so a
        // message begun "1." as the ask comes allows nothing
        if !ctrl
            && !alt
            && self.panel.is_none()
            && self.searching.is_none()
            && !self.tern
            && self.input.is_empty()
            && let Some(&ix) = self.asks.front()
        {
            let at = if self.ask_at.0 == ix { self.ask_at.1 } else { 0 };
            let n = ANSWERS.len();
            match k.code {
                KeyCode::Up => return self.ask_at = (ix, (at + n - 1) % n),
                KeyCode::Down => return self.ask_at = (ix, (at + 1) % n),
                KeyCode::Char(c @ '1'..='3') => return self.ask_at = (ix, c as usize - '1' as usize),
                KeyCode::Enter => return self.answer(ANSWERS[at].1, ANSWERS[at].2),
                KeyCode::Esc => return self.answer(false, false),
                _ => {}
            }
        }
        // a poll not voted on takes the keys as Claude Code's question
        // does (semih #5872, #5900), with nothing written: ↑↓ move its ❯,
        // Enter or 1–n votes at once, ←→ go to the other polls, Esc puts
        // it off; None of these first takes its why in its row; under an
        // ask the keys it leaves start a message
        if !ctrl
            && !alt
            && self.panel.is_none()
            && self.searching.is_none()
            && !self.tern
            && self.input.is_empty()
            && self.asks.is_empty()
            && let Some((id, .., options, tabs)) = self.ballot()
        {
            let n = options.len();
            let at = if self.poll_at.0 == id { self.poll_at.1.min(n - 1) } else { 0 };
            if let Some((w, mut why)) = self.poll_why.take()
                && w == id
            {
                match k.code {
                    KeyCode::Char(c) => why.push(c),
                    KeyCode::Backspace if why.pop().is_none() => return,
                    KeyCode::Enter if !why.trim().is_empty() => return self.vote_now(id, at + 1, why.trim()),
                    KeyCode::Esc | KeyCode::Up | KeyCode::Down => return,
                    _ => {}
                }
                self.poll_why = Some((w, why));
                return;
            }
            match k.code {
                KeyCode::Up => self.poll_at = (id, (at + n - 1) % n),
                KeyCode::Down => self.poll_at = (id, (at + 1) % n),
                KeyCode::Left | KeyCode::Right if tabs.len() > 1 => {
                    let i = tabs.iter().position(|&t| t == id).unwrap_or(0);
                    let next = if k.code == KeyCode::Left { (i + tabs.len() - 1) % tabs.len() } else { (i + 1) % tabs.len() };
                    self.put_off.remove(&tabs[next]);
                    self.poll_at = (tabs[next], 0);
                }
                KeyCode::Enter => self.poll_pick(id, at + 1),
                KeyCode::Esc => _ = self.put_off.insert(id),
                KeyCode::Char(c) => {
                    if let Some(d) = c.to_digit(10).map(|d| d as usize).filter(|d| (1..=n).contains(d)) {
                        self.poll_pick(id, d);
                    }
                }
                _ => return self.key_rest(k),
            }
            return;
        }
        self.key_rest(k)
    }

    /// The keys past the poll's: the composer's and the screen's.
    fn key_rest(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        // while Ctrl+R searches, the message line is its query: Esc gives
        // the draft back, an Enter that finds nothing sends nothing
        if self.searching.is_some() {
            match k.code {
                KeyCode::Esc => return self.input.set(self.searching.take().unwrap_or_default()),
                KeyCode::Enter | KeyCode::Tab if self.list().is_empty() => return,
                _ => {}
            }
        }
        // while a / or @ list shows: ↑↓ pick, Tab or Enter completes
        let listed = self.list().len();
        if listed > 0 && !ctrl && !alt {
            match k.code {
                KeyCode::Up => return self.pick = (self.pick.min(listed - 1) + listed - 1) % listed,
                KeyCode::Down => return self.pick = (self.pick.min(listed - 1) + 1) % listed,
                KeyCode::Tab | KeyCode::Enter if self.complete(k.code == KeyCode::Enter) => return,
                _ => {}
            }
        }
        self.pick = 0;
        // Tab, or → at the end, takes the rest of a message sent before
        if matches!(k.code, KeyCode::Tab | KeyCode::Right)
            && !ctrl
            && !alt
            && let Some(rest) = self.history_ghost()
        {
            let text = format!("{}{rest}", self.input.text());
            return self.input.set(text);
        }
        // Tab on an empty reply takes what its member thinks the person answers
        if k.code == KeyCode::Tab
            && self.input.is_empty()
            && let Some(theirs) = self.replying().map(|e| format!("@{} ", e.who))
            && let Some(n) = self.ghosts.iter().position(|g| g.starts_with(&theirs))
        {
            let g = self.ghosts.remove(n);
            return self.input.set(g[theirs.len()..].to_owned());
        }
        // Tab on an empty composer takes what it offers
        if k.code == KeyCode::Tab
            && self.input.is_empty()
            && self.replying().is_none()
            && let Some(g) = self.ghosts.pop()
        {
            return self.input.set(g);
        }
        match k.code {
            // while something is written, permission requests take Ctrl keys
            // only, so typing never answers one
            KeyCode::Char('y') if ctrl => self.answer(true, false),
            KeyCode::Char('a') if ctrl => self.answer(true, true),
            KeyCode::Char('n') if ctrl => self.answer(false, false),
            // some terminals send Ctrl+H for Backspace
            // a reference ("pr://1364") goes whole
            KeyCode::Backspace | KeyCode::Char('h') if k.code == KeyCode::Backspace || ctrl => match refs::token_at(self.input.text(), self.input.cursor()) {
                Some((s, e)) => {
                    let (s, e) = (self.input.text()[..s].encode_utf16().count(), self.input.text()[..e].encode_utf16().count());
                    self.input.edit(s, e, "", s);
                }
                None => self.input.backspace(),
            },
            KeyCode::Delete => self.input.delete(),
            KeyCode::Left => self.input.left(),
            KeyCode::Right => self.input.right(),
            KeyCode::Home => self.input.home(),
            KeyCode::End => self.input.end(),
            KeyCode::Char('e') if ctrl => self.input.end(),
            KeyCode::Char('w') if ctrl => self.input.delete_word(),
            KeyCode::Char('u') if ctrl => self.input.delete_to_home(),
            KeyCode::Char('j') if ctrl => self.input.insert('\n'),
            KeyCode::Enter if alt || k.modifiers.contains(KeyModifiers::SHIFT) => self.input.insert('\n'),
            KeyCode::Char('g') if ctrl => self.next_mention(),
            KeyCode::Char('r') if ctrl && self.searching.is_none() => {
                self.searching = Some(self.input.text().to_owned());
                self.input.clear();
            }
            KeyCode::Char('t') if ctrl => self.panel = Some((Panel::Tasks, 0)),
            KeyCode::Char('o') if ctrl => self.panel = Some((Panel::Members, self.members_at())),
            KeyCode::Char('f') if ctrl => {
                self.filter = match self.filter {
                    Filter::All => Filter::Group,
                    Filter::Group if !self.agents.is_empty() => Filter::Agent(0),
                    Filter::Agent(i) if i + 1 < self.agents.len() => Filter::Agent(i + 1),
                    _ => Filter::All,
                };
                self.sel = None;
            }
            KeyCode::Char(c) if !ctrl => self.input.insert(c),
            // a pick in the composer votes, the why after it if any
            KeyCode::Enter if !self.tern && self.voting().is_some() && self.cast() => {}
            KeyCode::Enter if !self.input.is_empty() => {
                // an emoticon last, with no space after it, is an emoji too
                self.input.emoji_word();
                // before the pasted ones are put in, which it would wrap again
                let mut text = attachments(&self.input.take());
                text = refs::written(&self.unmarked(text));
                self.pasted.clear();
                self.submit(text.trim());
                self.sel = None;
                // answering is reading; in tern My messages keeps each
                // unread until it is opened there
                if !self.tern {
                    self.unread.clear();
                }
            }
            KeyCode::Enter => {
                // a done notice waiting on a review opens its change
                // and a plan post, its rows to note
                if let Some(s) = self.sel {
                    match self.review_of(&self.entries[s]).map(|r| r.0).filter(|_| !self.tern) {
                        Some(id) => {
                            self.open_diff(id);
                            self.sel = None;
                        }
                        // or the notice that one waits for the person
                        None if !self.tern
                            && let Some(p) = Some(s).filter(|&s| is_plan(&self.entries[s])).or_else(|| self.approval_plan(&self.entries[s])) =>
                        {
                            self.open_plan(p);
                            self.sel = None;
                        }
                        None => self.detail = Some((s, 0)),
                    }
                }
            }
            KeyCode::Esc => {
                // lifted or with an entry picked, it returns the stream to
                // its end, as the stream's last row says, and keeps what is
                // written (Fable #2)
                let picked = self.sel.take().is_some();
                if self.lift.replace(0) == 0 && !picked {
                    self.input.clear();
                    self.pasted.clear();
                }
            }
            // in a draft of several lines they move the caret, past its
            // first or last line they pick in the stream, as tern's own
            // editor does (Fable #6)
            KeyCode::Up if !self.tern && self.sel.is_none() && self.input.up() => {}
            KeyCode::Down if !self.tern && self.sel.is_none() && self.input.down() => {}
            KeyCode::Up => self.select(-1),
            KeyCode::Down => self.select(1),
            KeyCode::PageUp => self.select(-10),
            KeyCode::PageDown => self.select(10),
            // to see what a terminal sends for a key collab does not know
            _ => crate::log!("key not handled: {k:?}"),
        }
    }

    /// The post what is written answers: in the conversation read in My
    /// messages, its newest not the person's.
    fn replying(&self) -> Option<&Entry> {
        if !matches!(self.panel, Some((Panel::Inbox, _))) {
            return None;
        }
        let i = self.reading.filter(|&i| i < self.entries.len())?;
        let newest = self.thread(i).into_iter().rev().find(|&j| self.entries[j].kind != Kind::Mine);
        self.entries.get(newest.unwrap_or(i)).filter(|e| e.post > 0)
    }

    fn visible(&self, e: &Entry) -> bool {
        // a request shows above the message line until answered, and its
        // tool call is already in the stream
        // and a subagent's step is in its sheet
        if matches!(e.kind, Kind::Ask(_)) || !e.under.is_empty() || e.attempt == AttemptLine::Discarded {
            return false;
        }
        match self.filter {
            Filter::All => !e.hidden,
            Filter::Group => matches!(e.kind, Kind::Mine | Kind::Post { .. } | Kind::Notice),
            Filter::Agent(i) => e.agent == Some(i) || e.who == self.agents[i].name,
        }
    }

    /// The open box scrolled `by` rows, never past its last line.
    fn scroll_detail(&mut self, by: isize) {
        let end = self.detail_end.get();
        if let Some((_, scroll)) = &mut self.detail {
            *scroll = (*scroll).min(end).saturating_add_signed(by as i16).min(end);
        }
    }

    fn select(&mut self, by: isize) {
        let shown: Vec<usize> = (0..self.entries.len()).filter(|&i| self.visible(&self.entries[i])).collect();
        if shown.is_empty() {
            return;
        }
        let at = match self.sel.and_then(|s| shown.iter().position(|&i| i == s)) {
            Some(p) => p as isize + by,
            None if by < 0 => shown.len() as isize + by,
            None => return,
        };
        self.sel = if at >= shown.len() as isize { None } else { Some(shown[at.max(0) as usize]) };
        self.unread.retain(|&i| Some(i) != self.sel);
        // the view goes with the selection, not where the wheel left it
        self.lift.set(0);
    }

    /// Selects the oldest post that mentions the user and is not read yet.
    fn next_mention(&mut self) {
        if self.unread.is_empty() {
            return;
        }
        let ix = self.unread.remove(0);
        if !self.visible(&self.entries[ix]) {
            self.filter = Filter::All;
        }
        self.sel = Some(ix);
    }

    /// The text with each paste's mark put back as what it stands for.
    fn unmarked(&self, mut text: String) -> String {
        for (mark, full) in &self.pasted {
            text = text.replace(mark, full);
        }
        text
    }

    fn submit(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if harness::login::Provider::is_return_address(text) {
            self.error(harness::login::CLOSED_ADDRESS.into());
            return;
        }
        self.recall = None;
        // what Esc was put off for is written: the polls put off come back,
        // as Claude Code's question stays till it is answered (bob #5956)
        if !self.tern {
            self.put_off.clear();
        }
        if self.sent.last().is_none_or(|l| l != text) {
            if self.sent.len() == SENT {
                self.sent.remove(0);
            }
            self.sent.push(text.to_owned());
        }
        let human = self.opts.human.clone();
        let (cmd, rest) = text.split_once(' ').map_or((text, ""), |(c, r)| (c, r.trim()));
        if cmd == "$" || COMMANDS.iter().any(|(c, _)| c.split(' ').next() == Some(cmd)) {
            self.used(cmd);
        }
        // another command between them: /logout asks again (fable #10529)
        if cmd != "/logout" {
            self.logout_ask = None;
        }
        match cmd {
            "/quit" | "/exit" => {
                self.logout_stop.store(true, Ordering::Relaxed);
                self.quit = true;
            }
            "/login" => match harness::login::Provider::named(rest) {
                Some(provider) => self.open_sign_in(provider),
                None => self.info("Use /login openai to sign in with ChatGPT or save an API key.".into()),
            },
            "/logout" => self.logout(rest),
            "/uses" => self.uses(),
            "/spend" => {
                self.spend_detail = None;
                self.panel = Some((Panel::Spend, 0));
                self.read_codex_limits();
            }
            "/tape" => self.tape = true,
            "/restart" => self.restart(),
            "/pause" => self.pause(true),
            "/resume" => self.pause(false),
            "/rename" => self.rename(rest),
            // the stream starts over at the welcome, and every member on a new
            // conversation; spend and activity stay (semih #8317)
            "/clear" => {
                // each word exactly @all or @member, else no one is cleared (Alice #8334, #8344)
                let member = |n: &str| n == "all" || self.agents.iter().any(|a| !a.removed && a.name == n);
                let named: Option<Vec<String>> = rest.split_whitespace().map(|w| w.strip_prefix('@').filter(|n| member(n)).map(str::to_owned)).collect();
                let Some(named) = named else {
                    return self.info("/clear: the stream and every member; /clear @name or @all: members only".into());
                };
                for i in 0..self.agents.len() {
                    let a = &self.agents[i];
                    if !a.removed && (named.is_empty() || named.iter().any(|n| n == "all" || *n == a.name)) {
                        self.clear_member(i);
                    }
                }
                // the members' notes go with the stream: one under the
                // welcome says it all
                if named.is_empty() {
                    self.drop_oldest(self.entries.len());
                    self.update_notice(
                        "cleared",
                        "Cleared: every member starts a new conversation, after its turn if it is in one. Tasks, branches, \
                         worktrees, spend and the board stay. /clear @name clears one member and keeps the stream."
                            .into(),
                        String::new(),
                    );
                }
            }
            "$" if !rest.is_empty() => self.shell(rest),
            // both screens list them in a panel
            "/help" => self.panel = Some((Panel::Keys, 0)),
            "/copy" => {
                self.copy_pick.clear();
                self.panel = Some((Panel::Copy, 0));
            }
            // the user sees everything, so is never behind
            "/task" if !rest.is_empty() => {
                let (due, title) = match scheduled(rest, chrono::Local::now()) {
                    Ok(Some((at, who, title))) => {
                        if let Some(w) = who
                            && agents::find(&self.agents, w).is_none()
                        {
                            return self.info(format!("@{w} is not a member"));
                        }
                        (Some((at, who)), title)
                    }
                    Ok(None) => (None, rest),
                    Err(e) => return self.info(e),
                };
                if let Err(e) = self.hub.add_task_due(title, &human, None, &[], i64::MAX, due, None, &mut String::new()) {
                    self.error(format!("database error: {e}"));
                }
            }
            "/poll" => self.poll(rest),
            // alone, the polls put off with Esc come back; with a poll's id
            // alone, that one's card (semih #5949: once put off, none came back)
            "/vote" if rest.trim().is_empty() => self.put_off.clear(),
            "/vote" if let Ok(id) = rest.trim().parse::<i64>() => {
                self.put_off.remove(&id);
                self.poll_at = (id, 0);
            }
            "/vote" => {
                let mut it = rest.splitn(3, ' ');
                let (Some(Ok(id)), Some(choice), Some(why)) = (it.next().map(str::parse::<i64>), it.next(), it.next().map(str::trim).filter(|w| !w.is_empty()))
                else {
                    return self.info("/vote 3 option why: the why too, as members give".into());
                };
                let mut out = String::new();
                match self.hub.vote(id, &human, choice, why, &mut out) {
                    Ok(_) => self.info(out),
                    Err(e) => self.error(format!("database error: {e}")),
                }
            }
            "/review" => {
                let mut it = rest.splitn(3, ' ');
                let (Some(Ok(id)), Some(verdict @ ("ok" | "back")), Some(note)) =
                    (it.next().map(|n| n.trim_start_matches('#').parse::<i64>()), it.next(), it.next().map(str::trim).filter(|n| !n.is_empty()))
                else {
                    return self.info("/review 3 ok note, or /review 3 back what to fix: the note too, as members give".into());
                };
                // a plan waiting for the person: their verdict, as the Plan
                // panel's, with no need to find the plan (semih #6486)
                // only one waiting for them, so a task with its number is not
                // taken for an older plan (alice #6494)
                if let Ok(Some((author, ..))) = self.hub.write(|s| s.plan(id)).map(|p| p.filter(|p| p.1 == "plan.user")) {
                    let ok = verdict == "ok";
                    let text = format!("@{author} re://{id} {} {note}", if ok { "approved:" } else { "sent back:" });
                    let text = self.plan_answer(id, ok, text);
                    return self.submit(&text);
                }
                // the notes on the task's lines: what to fix, or nits with an
                // approval; not those on an earlier done of it
                let done = self.hub.done_at(id);
                self.notes.retain(|x| x.task != id || done.as_ref().is_none_or(|d| *d == x.commit));
                let noted: Vec<String> = self.notes.iter().filter(|x| x.task == id).map(|x| format!("{} {}", x.at, x.text)).collect();
                let noted: Vec<&str> = noted.iter().map(String::as_str).collect();
                let (findings, nits) = if verdict == "ok" { (&[][..], &noted[..]) } else { (&noted[..], &[][..]) };
                let mut out = String::new();
                match crate::server::review(&self.hub, &self.paths.root, &self.paths.data, &human, id, verdict == "ok", note, findings, &[], nits, &mut out) {
                    Ok(sent) => {
                        if sent {
                            self.notes.retain(|x| x.task != id);
                        }
                        self.info(out);
                    }
                    Err(e) => self.error(format!("database error: {e}")),
                }
            }
            "/keep" => {
                let Ok(id) = rest.trim().trim_start_matches('#').parse::<i64>() else {
                    return self.info("/keep 12: the message's number".into());
                };
                let said = match self.hub.write(|s| s.toggle_kept(id)) {
                    Ok(None) => return self.info(format!("no message #{id}")),
                    Ok(Some(true)) => format!("@{human} keeps #{id} as a standing decision: every member's brief carries it from its next start"),
                    Ok(Some(false)) => format!("@{human} no longer keeps #{id} as a standing decision"),
                    Err(e) => return self.error(format!("database error: {e}")),
                };
                if let Err(e) = self.hub.notice_to("keep", &said, None, About::default()) {
                    self.error(format!("database error: {e}"));
                }
            }
            "/export" => self.export(rest.trim()),
            "/assign" => self.assign(rest),
            "/merge" => self.merge(rest),
            "/spawn" => self.spawn(rest),
            "/kill" => self.remove(rest),
            "/rewind" => self.rewind(rest),
            "/model" => self.model(rest),
            "/effort" => self.effort(rest),
            "/role" => self.role(rest),
            "/btw" => self.btw(rest),
            "/stop" if rest == "$" => self.stop_shells(),
            "/stop" => {
                let mut named = Vec::new();
                for_each_mention(rest, |n| named.push(n.to_owned()));
                if named.is_empty() {
                    return self.info("/stop @name or /stop @all".into());
                }
                self.interrupt(&named);
            }
            "/compact" => {
                let mut named = Vec::new();
                for_each_mention(rest, |n| named.push(n.to_owned()));
                if named.is_empty() {
                    return self.info("/compact @name or /compact @all".into());
                }
                for i in 0..self.agents.len() {
                    if named.iter().any(|n| n == "all" || *n == self.agents[i].name)
                        && let Err(e) = self.agents[i].compact()
                    {
                        let name = self.agents[i].name.clone();
                        self.error(format!("could not reach @{name}: {e}"));
                    }
                }
            }
            "/context" => {
                let mut named = Vec::new();
                for_each_mention(rest, |n| named.push(n.to_owned()));
                // tern: the Context picker at once, on the member named or
                // the first, which is asked as it is picked; the terminal's
                // too when no one is named
                let mut members = self.agents.iter().filter(|a| !a.removed);
                let pick = match named.first() {
                    Some(n) => members.find(|a| a.name == *n),
                    None => members.next(),
                };
                if let Some(name) = pick.filter(|_| self.tern || named.is_empty()).map(|a| a.name.clone()) {
                    self.panel = Some((Panel::Context, 0));
                    return self.pick_context(&name, true);
                }
                let Some(i) = named.first().and_then(|n| self.agents.iter().position(|a| !a.removed && a.name == *n)) else {
                    return self.info("/context @name: what fills that member's context".into());
                };
                let name = self.agents[i].name.clone();
                match self.agents[i].status {
                    Status::NotStarted | Status::Exited => self.info(format!("@{name} is not running: it has no context")),
                    // not a failure to reach it: Codex says no categories, only a size
                    _ if !self.agents[i].harness.features().context => {
                        self.info(format!("@{name}'s program does not say what fills its context, only how much: see its facts"))
                    }
                    _ => {
                        if let Err(e) = self.agents[i].ask_context() {
                            self.error(format!("could not reach @{name}: {e}"));
                        }
                    }
                }
            }
            // a path (tern's pasted screenshot) is a message, not a command
            _ if cmd.starts_with('/') && !cmd[1..].contains('/') => self.info(format!("unknown command {cmd}; /help lists them")),
            _ => {
                let body = match text.strip_prefix('!') {
                    Some(urgent) => {
                        let mut named = Vec::new();
                        for_each_mention(urgent, |n| named.push(n.to_owned()));
                        self.interrupt(&named);
                        urgent
                    }
                    None => text,
                };
                // written under a post read in My messages: a reply to it,
                // which says what it answers
                let reply = self.replying().map(|e| hub::reply(&e.who, e.post, &e.detail, &human, body));
                if let Err(e) = self.hub.post(&human, "say", reply.as_deref().unwrap_or(body)) {
                    self.error(format!("database error: {e}"));
                }
            }
        }
    }

    /// Adds a member while the group runs, on its own model if given (an
    /// "openai/…" one runs codex); it starts on its first message.
    fn spawn(&mut self, rest: &str) {
        self.sign_read();
        let mut words = rest.split_whitespace();
        let name = words.next().unwrap_or_default().trim_start_matches('@');
        let model = words.next();
        if let Some(provider) = model.and_then(sign_in_choice) {
            self.open_sign_in(provider);
            return;
        }
        if let Some(provider) = model.and_then(harness::login::Provider::for_model)
            && self.api_catalog.is_none()
            && matches!(provider.ready(), Ok(false))
        {
            self.open_sign_in(provider);
            return;
        }
        if !valid_name(name) || name == self.opts.human || words.next().is_some() || model.is_some_and(|m| m == "default" || !self.knows_model(m)) {
            // its sign-in buttons: those needed now, a provider's id each
            self.sign_read();
            let ids = self.sign_in_rows().map(|p| p.id()).collect::<Vec<_>>().join(" ");
            let ix = self.entry(
                SYSTEM,
                None,
                Kind::Info,
                format!("/spawn name [MODEL]: a name of 1 to 32 of a-z 0-9 _ -, not yours; a model of {}", models_shown(false)),
                ids,
            );
            self.entries[ix].topic = "spawn models".into();
            return;
        }
        match agents::find(&self.agents, name) {
            Some(i) if !self.agents[i].removed => return self.info(format!("@{name} is already a member")),
            // its session goes on: /model switches what it runs on
            Some(_) if model.is_some() => return self.info(format!("/spawn {name} brings it back on its own model; /model @{name} then switches it")),
            Some(i) => {
                self.agents[i].removed = false;
                self.agents[i].status = Status::NotStarted;
            }
            None => {
                let dir = agents::workdir(&self.paths, name);
                let mut a = Agent::new(name, dir, None, None);
                a.model = model.map(typed);
                a.harness = harness::Kind::of(a.model.as_deref().or(self.opts.model.as_deref()));
                self.agents.push(a);
                self.keep_picks();
                self.turns.push((false, None));
                self.runs.push(None);
                self.live.push(None);
            }
        }
        self.sync_roster();
        self.info(format!("@{name} is a member; it starts on its first message"));
        self.warn_api_window(model);
    }

    /// Takes a member out: its process stops and its claimed tasks reopen.
    /// /rewind @name: its points to rewind to, newest first (tern: a
    /// picker); /rewind @name N goes back to the Nth, its conversation
    /// forked just before that message. Files are not rewound.
    /// /model @name [MODEL]: a member's model, switched at once (its
    /// next turn on it) and kept for its next process; none: tern's picker,
    /// or what it runs on and the choices.
    fn model(&mut self, rest: &str) {
        self.sign_read();
        let mut words = rest.split_whitespace();
        let name = words.next().unwrap_or_default().trim_start_matches('@');
        let Some(i) = agents::find(&self.agents, name).filter(|&i| !self.agents[i].removed) else {
            return self.info(format!("/model @name MODEL: one of {}", models_shown(true)));
        };
        match words.next() {
            // the picker, on both screens; the terminal's on the one it runs on
            None => {
                self.sign_read();
                let on = self.agents[i].model.as_deref().unwrap_or("default");
                let at = if self.tern { 0 } else { self.picker_at(on) };
                self.panel = Some((Panel::Model(i), at));
            }
            Some(m) if self.knows_model(m) => self.set_model(i, m),
            Some(m) if let Some(provider) = sign_in_choice(m) => self.open_sign_in(provider),
            Some(m) => {
                // Signed-out catalogs have no OpenAI rows, but an explicit
                // request still needs the sign-in refusal, not "unknown model".
                if self.check_model_sign_in(i, harness::login::Provider::for_model(m)) {
                    self.info(format!("/model @{name} {m}: not one of {}", models_shown(true)));
                }
            }
        }
    }

    /// What member `i` runs on: the model its process said, else the one it
    /// starts on.
    fn model_of(&self, i: usize) -> String {
        let a = &self.agents[i];
        let m = match a.init.as_ref().filter(|x| !x.model.is_empty()) {
            Some(x) => x.model.clone(),
            None => a.model.clone().or(self.opts.model.clone()).unwrap_or_else(|| "Claude Code's default".into()),
        };
        // company/model, as the pickers' rows (alice #7442)
        if m.contains('/') || m.contains(' ') { m } else { format!("{}{m}", a.harness.features().prefix) }
    }

    /// Check local sign-in state before changing a model or moving its thread.
    fn check_model_sign_in(&mut self, i: usize, provider: Option<harness::login::Provider>) -> bool {
        let Some(provider) = provider else { return true };
        let ready = provider.ready();
        let a = &self.agents[i];
        if a.harness == harness::Kind::Wrapper && !matches!(ready, Ok(true)) {
            let reason = if ready.is_err() { "Cannot read the ChatGPT sign-in." } else { "No usable ChatGPT sign-in." };
            self.error(format!("@{} stays on the Codex wrapper. {reason} Run `collab login codex`.", a.name));
            return false;
        }
        if self.api_catalog.is_none() && matches!(ready, Ok(false)) {
            self.open_sign_in(provider);
            return false;
        }
        true
    }

    /// Member `i` switches to `m`; "default" follows the group's model.
    pub(crate) fn set_model(&mut self, i: usize, m: &str) {
        self.sign_read();
        let m = typed(m);
        let m = m.as_str();
        let own = (m != "default").then_some(m);
        // The sign-in check must precede even the archival of older OpenAI turns.
        let provider = own.or(self.opts.model.as_deref()).and_then(harness::login::Provider::for_model);
        if !self.check_model_sign_in(i, provider) {
            return;
        }
        let a = &mut self.agents[i];
        let name = a.name.clone();
        let default = self.opts.model.as_deref();
        // another company's model is another program: a new conversation
        let to = harness::Kind::of(own.or(default));
        let moves = harness::Kind::of(a.model.as_deref().or(default)) != to;
        // a codex thread goes on (task 964). Codex owns it: OpenAI rows kept
        // under its name, from a move back, are older than it, and move to a
        // name of their own first, so the OpenAI start reads the thread
        // again with what codex added. A cut after it changes nothing: the
        // member is still on codex (astra #10730)
        let thread = moves && a.thread_moves(to);
        if thread && to == harness::Kind::OpenAi && !matches!(a.status, agents::Status::Working | agents::Status::Asking) {
            let from = a.session.clone().unwrap_or_default();
            if let Err(e) = self.openai_aside(&from) {
                return self.error(format!("could not switch @{name}'s model: its old turns run in collab could not be kept aside: {e}"));
            }
        }
        let a = &mut self.agents[i];
        let different = a.model.as_deref().or(default) != own.or(default);
        let changed = a.set_model(own.map(str::to_owned), default);
        if changed.is_ok() && different {
            self.hub.api_spend.model_changed(&name);
        }
        let api_model = (changed.is_ok() && self.api_catalog.is_some()).then(|| own.or(default).map(str::to_owned)).flatten();
        match changed {
            Ok(()) if thread && to == harness::Kind::OpenAi => self.info(format!("@{name} now runs on {}; it goes on with its codex thread", shown(m))),
            Ok(()) if thread => self.info(format!(
                "@{name} now runs on {}; it goes on with its codex thread. Its turns run in collab stay saved, but the codex thread does not have them",
                shown(m)
            )),
            Ok(()) if moves => {
                // the kept session is the other program's: not its next start's
                if let Err(e) = self.hub.write(|s| s.forget_session(&name)) {
                    self.error(format!("could not forget @{name}'s session: {e}"));
                }
                self.info(format!("@{name} now runs on {}; it starts a new conversation there", shown(m)))
            }
            Ok(()) => self.info(format!("@{name} now runs on {}; its prompt cache starts cold", shown(m))),
            Err(e) => self.error(format!("could not switch @{name}'s model: {e}")),
        }
        let picks = self.agents.iter().map(|a| (a.name.as_str(), a.model.as_deref(), a.effort.as_deref()));
        if let Err(e) = self.paths.keep_picks(picks) {
            self.error(format!("could not keep @{name}'s model for the next start: {e}"));
        }
        self.warn_api_window(api_model.as_deref());
        // off a signed-out provider it may work, and be picked, again
        self.sign_state();
    }

    /// Puts the OpenAI rows kept under codex thread `from` under a name of
    /// their own: codex owns the thread, so they are older than it, and a
    /// OpenAI start reads the thread again (task 964). With none, nothing.
    fn openai_aside(&self, from: &str) -> stoolap::Result<()> {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let prefix = crate::harness::openai::member::SESSION;
        self.hub.write(|s| s.openai_move(from, &format!("{from}~{prefix}{nanos:x}")))
    }

    /// Moves each member on the codex wrapper to OpenAI, with its thread,
    /// before any starts (task 1030): signed in or not, as the wrapper
    /// starts no more. Its tasks, role, spend and what waits for it stay;
    /// its first OpenAI start reads the thread once (964). One on the
    /// group's model (`--model`) with a codex thread gets the OpenAI one
    /// as its own: the next start's `--model` is the wrapper's again
    /// (astra #11020). None starts before the move is kept, so a second
    /// start finds none; a cut before that does it again, with nothing
    /// left to put aside.
    fn move_to_openai(&mut self) {
        let old = self.opts.model.clone();
        let new = old.as_deref().map(|m| harness::openai_of(m).into_owned());
        self.opts.model = new.clone();
        // (member, its model before, the line that says the move)
        let mut moved: Vec<(usize, Option<String>, String)> = Vec::new();
        let mut stays = false;
        for i in 0..self.agents.len() {
            let a = &self.agents[i];
            let Some(from) = a.model.clone().or(old.clone()).filter(|m| harness::Kind::of(Some(m)) == harness::Kind::Wrapper) else { continue };
            let (name, thread) = (a.name.clone(), a.thread_moves(harness::Kind::OpenAi));
            // never on the wrapper: it follows the group's model as it is
            if a.model.is_none() && !thread {
                self.agents[i].harness = harness::Kind::of(new.as_deref());
                continue;
            }
            if thread && let Err(e) = self.openai_aside(a.session.as_deref().unwrap_or_default()) {
                // on OpenAI it would go on with those turns, not its
                // thread: the wrapper's model, its own and kept, starts
                // not; the next start puts them aside (astra #11066)
                let a = &mut self.agents[i];
                (a.model, a.harness, stays) = (Some(from.clone()), harness::Kind::Wrapper, true);
                self.error(format!(
                    "@{name} stays on the codex wrapper and does not start: its old turns run in collab could not be kept aside: {e}. Restart collab to try again."
                ));
                continue;
            }
            let a = &mut self.agents[i];
            let before = a.model.clone();
            let to = harness::openai_of(&from).into_owned();
            // from the wrapper's model, its own or the group's
            a.model = Some(from.clone());
            if let Err(e) = a.set_model(Some(to.clone()), new.as_deref()) {
                self.error(format!("could not move @{name} to {to}: {e}"));
                continue;
            }
            let goes_on = if thread { " It continues its codex thread." } else { "" };
            moved.push((i, before, format!("@{name} ran on the codex wrapper. It now runs on {to} in collab.{goes_on}")));
        }
        self.openai_fit = self.paths.openai_fit();
        if moved.is_empty() {
            if stays {
                self.keep_picks();
            }
            return self.fit_openai();
        }
        // the plan's list checks their models once, after a restart too:
        // kept before the move is (fable #11023)
        let mut fit = self.openai_fit.clone();
        fit.extend(moved.iter().map(|(i, ..)| self.agents[*i].name.clone()).filter(|n| !self.openai_fit.contains(n)));
        if let Err(e) = self.paths.keep_openai_fit(&fit).and_then(|()| self.kept_picks()) {
            // not kept: on OpenAI now, the next start would put its new
            // turns aside; it stays on the wrapper, which starts not
            let names: Vec<String> = moved.iter().map(|(i, ..)| format!("@{}", self.agents[*i].name)).collect();
            for (i, before, _) in moved {
                let a = &mut self.agents[i];
                a.model = Some(before.unwrap_or_else(|| old.clone().unwrap_or_default()));
                a.harness = harness::Kind::Wrapper;
            }
            return self.error(format!(
                "could not keep the move of {} off the codex wrapper: {e}. They do not start. Make {} writable, then restart collab.",
                names.join(", "),
                self.paths.data.display()
            ));
        }
        self.openai_fit = fit;
        for (_, _, said) in moved {
            self.info(said);
        }
        self.fit_openai();
    }

    /// Each member moved off the codex wrapper whose model the plan's
    /// list is yet to check: one the plan has no more goes on the plan's
    /// default (task 1030, fable #11023). Once each, when a list comes: at
    /// the start, a sign-in here or outside, an OpenAI member's start. With
    /// no list, or one with no order, none changes and they wait on.
    fn fit_openai(&mut self) {
        if self.openai_fit.is_empty() || harness::openai::auth::api_catalog().is_some() {
            return;
        }
        let provider = harness::login::Provider::Codex;
        let list = provider.models();
        let Some(default) = provider.default_of(&list) else { return };
        let prefix = harness::openai::member::FEATURES.prefix;
        let to = format!("{prefix}{}", default.slug);
        // checked: off the list once their models are kept (astra #11066)
        let mut fit = Vec::new();
        for name in std::mem::take(&mut self.openai_fit) {
            let Some(i) = agents::find(&self.agents, &name).filter(|&i| !self.agents[i].removed) else { continue };
            let Some(m) = self.agents[i].model.clone().or(self.opts.model.clone()).filter(|m| harness::Kind::of(Some(m)) == harness::Kind::OpenAi) else {
                continue;
            };
            let slug = m.strip_prefix(prefix).unwrap_or(&m);
            if list.iter().any(|x| x.slug == slug) {
                fit.push(name);
                continue;
            }
            let default = self.opts.model.clone();
            match self.agents[i].set_model(Some(to.clone()), default.as_deref()) {
                Ok(()) => {
                    self.info(format!("@{name} was on {m}. The plan has no {slug}. It now runs on {to}."));
                    fit.push(name);
                }
                // at work: the next list looks again
                Err(e) => {
                    self.error(format!("could not move @{name} off {m}: {e}"));
                    self.openai_fit.push(name);
                }
            }
        }
        // not kept: a restart reads the old model, and checks it again
        if !fit.is_empty()
            && let Err(e) = self.kept_picks()
        {
            self.error(format!("could not keep the models of @{}: {e}. The next list or start checks them again.", fit.join(", @")));
            self.openai_fit.extend(fit);
        }
        if let Err(e) = self.paths.keep_openai_fit(&self.openai_fit) {
            crate::log!("collab: keeping the members the plan's list is yet to check: {e}");
        }
    }

    /// Keeps the members' models and efforts for collab's next start.
    fn keep_picks(&self) {
        if let Err(e) = self.kept_picks() {
            crate::log!("collab: keeping the members' models and efforts: {e}");
        }
    }

    /// `keep_picks`, whether they were kept.
    fn kept_picks(&self) -> io::Result<()> {
        self.paths.keep_picks(self.agents.iter().map(|a| (a.name.as_str(), a.model.as_deref(), a.effort.as_deref())))
    }

    /// /effort @name [LEVEL]: how hard a member thinks, switched at once
    /// and kept for its next process; none: tern's picker, or its level
    /// and the choices.
    fn effort(&mut self, rest: &str) {
        let mut words = rest.split_whitespace();
        let name = words.next().unwrap_or_default().trim_start_matches('@');
        let Some(i) = agents::find(&self.agents, name).filter(|&i| !self.agents[i].removed) else {
            return self.info(format!("/effort @name LEVEL: one of {}", EFFORTS.join(", ")));
        };
        match words.next() {
            None => {
                let on = self.agents[i].effort.as_deref().unwrap_or("default");
                let at = if self.tern { 0 } else { EFFORTS.iter().position(|e| *e == on).unwrap_or(0) };
                self.panel = Some((Panel::Effort(i), at as u16));
            }
            Some(e) if EFFORTS.contains(&e) => self.set_effort(i, e),
            Some(e) => self.info(format!("/effort @{name} {e}: not one of {}", EFFORTS.join(", "))),
        }
    }

    /// /btw @name QUESTION: a fork of the member's session answers it in
    /// the background; the answer comes as `Ev::Btw`. /btw @name alone
    /// forgets the member's side thread.
    fn btw(&mut self, rest: &str) {
        let (name, question) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        let name = name.trim_start_matches('@');
        let question = question.trim();
        let usage = "/btw @name QUESTION: ask a member aside; a fork of its conversation answers, without tools";
        let Some(i) = agents::find(&self.agents, name).filter(|&i| !self.agents[i].removed) else {
            return self.info(usage.into());
        };
        if question.is_empty() {
            let a = &mut self.agents[i];
            if a.side.is_empty() {
                return self.info(usage.into());
            }
            a.side.clear();
            let name = a.name.clone();
            return self.info(format!("@{name}'s side questions are forgotten: the next /btw starts afresh"));
        }
        // a side question is a request too: none past the plan's usage limit
        if self.agents[i].limited {
            let name = self.agents[i].name.clone();
            return self.info(format!("@{name} waits for Retry after the ChatGPT plan's usage limit: no side question goes until then"));
        }
        let side = match self.agents[i].side_question(&self.paths, &self.opts, question) {
            Ok(Some(run)) => run,
            Ok(None) => return self.info(format!("@{name} has no conversation yet to ask aside")),
            Err(e) => return self.error(format!("could not ask @{name} aside: {e}")),
        };
        let Some(tx) = self.tx.clone() else { return };
        let name = self.agents[i].name.clone();
        self.info(format!("asking @{name} aside: {question}"));
        let question = question.to_owned();
        let hub = self.hub.clone();
        // the close waits for it: its process ends with collab
        self.side_runs.retain(|t| !t.is_finished());
        if let Ok(t) = thread::Builder::new().name("btw".into()).spawn(move || {
            let answer = side.run(hub.stop_flag()).map_err(|e| e.to_string());
            let _ = tx.send(Ev::Btw(name, question, answer));
        }) {
            self.side_runs.push(t);
        }
    }

    /// The account's usage limits as a call left them, each kept by its
    /// name, as an event may carry only some; one that turns from allowed
    /// is said once, as a card.
    fn take_limits(&mut self, limits: Vec<agents::Limit>) {
        for l in limits {
            let was = self.limits.iter().position(|o| o.name == l.name);
            if l.status != "allowed" && was.map(|w| &self.limits[w].status) != Some(&l.status) {
                let state = if l.status == "rejected" { "is reached".to_owned() } else { format!("is {:.0}% used", l.used * 100.0) };
                // a card: its share and whether it is reached in
                // the detail, for its bar and its tone
                let text = format!("The account's {} usage limit {state} · resets {}", limit_name(&l.name), resets_at(l.resets));
                let ix = self.entry("collab", None, Kind::Info, text, format!("{} {}", l.used, l.status));
                self.entries[ix].topic = "limit".into();
            }
            match was {
                Some(w) => self.limits[w] = l,
                None => self.limits.push(l),
            }
        }
    }

    /// /spend opened: the plan's limits, asked of the codex program in the
    /// background (semih #7431, #11117); at most once a minute. With no
    /// codex, or no plan member in the group, there is none to show.
    fn read_codex_limits(&mut self) {
        if self.hub.api_spend.is_api() || !self.agents.iter().any(|a| !a.removed && a.harness.features().plan_price.is_some()) {
            return;
        }
        if self.codex_missing || self.codex_read.is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
            return;
        }
        let Some(tx) = self.tx.clone() else { return };
        self.codex_read = Some(Instant::now());
        let _ =
            thread::Builder::new().name("codex-limits".into()).spawn(move || match harness::openai::limits::read_limits("codex", Duration::from_secs(20)) {
                Ok(limits) => {
                    let _ = tx.send(Ev::CodexLimits(limits));
                }
                Err(e) => {
                    crate::log!("collab: reading codex's rate limits: {e}");
                    if e.kind() == io::ErrorKind::NotFound {
                        let _ = tx.send(Ev::CodexMissing);
                    }
                }
            });
    }

    /// A side question's answer: the member's, marked btw, then what it
    /// cost; a turn that ended without one (it reached for a tool) says so.
    /// An answer joins the member's side thread.
    fn btw_answer(&mut self, name: &str, question: String, answer: Result<harness::SideAnswer, String>) {
        let i = agents::find(&self.agents, name);
        let (text, cost, cached) = match answer {
            // an empty answer says the plan's usage too (astra #10840)
            Ok(harness::SideAnswer::Text { text, cost, cached, limits }) => {
                self.take_limits(limits);
                if text.trim().is_empty() {
                    return self.error(format!("@{name} gave no side answer (no answer)"));
                }
                (text, cost, cached)
            }
            Ok(harness::SideAnswer::Empty(why)) => return self.error(format!("@{name} gave no side answer ({why})")),
            // the plan's usage limit holds the member as a turn's does: a
            // failed line with Retry, and nothing sent until then
            Err(e)
                if let Some(i) = i
                    && e.contains(harness::openai::USAGE_LIMIT) =>
            {
                self.agents[i].limited = true;
                self.retries.remove(name);
                // its text is the question: Retry asks it again aside
                let ix = self.entry(name, Some(i), Kind::Info, question, format!("{e}; collab sends @{name} nothing until you choose Retry"));
                self.entries[ix].topic = "btw failed".into();
                return;
            }
            Err(e) => return self.error(format!("@{name}'s side answer failed: {e}")),
        };
        if let Some(i) = i {
            self.agents[i].side_answer(question, text.to_owned());
        }
        self.entry(name, i, Kind::Text, format!("**btw** {text}"), String::new());
        let cost = cost.map(|usd| format!("${usd:.2}, ")).unwrap_or_default();
        self.info(format!("@{name}'s side answer: {cost}{}k tokens read from its cache; not in its conversation", cached / 1000));
    }

    /// Member `i` thinks at `e` from now (one of `EFFORTS`; "default" is
    /// Claude Code's own).
    pub(crate) fn set_effort(&mut self, i: usize, e: &str) {
        let own = (e != "default").then(|| e.to_owned());
        let a = &mut self.agents[i];
        let name = a.name.clone();
        match a.set_effort(own) {
            Ok(()) => self.info(format!("@{name} now thinks at {e}")),
            Err(err) => self.error(format!("could not switch @{name}'s effort: {err}")),
        }
        self.keep_picks();
    }

    /// /role @name ROLE: a member's role, set as the Members window's r
    /// sets it; none takes it away. No role or a wrong one: the choices.
    fn role(&mut self, rest: &str) {
        let mut words = rest.split_whitespace();
        let name = words.next().unwrap_or_default().trim_start_matches('@');
        let choices = "writer, reviewer, advisor, none";
        let Some(i) = agents::find(&self.agents, name).filter(|&i| !self.agents[i].removed) else {
            return self.info(format!("/role @name ROLE: one of {choices}"));
        };
        match words.next() {
            Some("none") => self.set_role(i, None),
            Some(r) if Role::parse(r).is_some() => self.set_role(i, Role::parse(r)),
            Some(r) => self.info(format!("/role @{name} {r}: not one of {choices}")),
            None => {
                let on = hub::role_of(&self.hub.roles(), &self.agents[i].name).map_or("none", Role::name);
                self.info(format!("@{name} is {on}: /role @{name} ROLE, one of {choices}"))
            }
        }
    }

    /// Sets member `i`'s role (none: takes it away), kept for collab's
    /// next start: collab picks whom it asks by it.
    pub(crate) fn set_role(&mut self, i: usize, role: Option<Role>) {
        let name = self.agents[i].name.clone();
        // kept first: a role not kept is not set, so a restart does not
        // change it back
        let mut roles = self.hub.roles();
        roles.retain(|(n, _)| *n != name);
        roles.extend(role.map(|r| (name.clone(), r)));
        if let Err(e) = self.paths.keep_roles(roles.iter().map(|(n, r)| (n.as_str(), r.name()))) {
            return self.error(format!("could not keep @{name}'s role: {e}"));
        }
        self.hub.set_roles(roles);
        self.info(format!("@{name} {}", role.map_or("has no role now".to_owned(), |r| format!("is a {} now", r.name()))));
    }

    fn rewind(&mut self, rest: &str) {
        let mut words = rest.split_whitespace();
        let name = words.next().unwrap_or_default().trim_start_matches('@');
        let Some(i) = agents::find(&self.agents, name).filter(|&i| !self.agents[i].removed) else {
            return self.info("/rewind @name: that member's messages, to go back to before one".into());
        };
        if !self.agents[i].harness.features().rewind {
            return self.info(format!("@{name}'s program does not support /rewind"));
        }
        if self.agents[i].turns.is_empty() {
            return self.info(format!("@{name} has no message to go back to before yet in this run of collab"));
        }
        match words.next().map(str::parse::<usize>) {
            None => {
                self.rewind_pick.clear();
                self.rewind_ask = None;
                self.panel = Some((Panel::Rewind(i), 0));
            }
            Some(Ok(n)) if (1..=self.agents[i].turns.len()).contains(&n) => {
                let k = self.agents[i].turns.len() - n;
                self.rewind_to(i, k);
            }
            Some(_) => self.info(format!("/rewind @{name} N: N from 1 to {}", self.agents[i].turns.len())),
        }
    }

    /// What member `name` is told after its context is compacted: the
    /// tasks it holds, with what they are accepted on, its own in review,
    /// and the reviews it owes; none when it holds no task and owes no
    /// review: with only its own in review it has nothing to do, and the
    /// note would start a turn for nothing. A review whose check still
    /// runs is not owed yet: collab wakes its reviewer once it passes.
    fn compacted_note(&self, name: &str) -> Option<String> {
        let mut held = Vec::new();
        self.hub.write(|s| s.held(&mut held)).ok()?;
        held.retain(|h| !(h.review && h.reviewer.as_deref() == Some(name) && self.hub.checking(h.id)));
        if !held.iter().any(|h| (h.owner == name && !h.review) || (h.review && h.reviewer.as_deref() == Some(name))) {
            return None;
        }
        let mut lines = String::new();
        for h in &held {
            if h.owner == name && !h.review {
                lines.push_str(&format!("\n- task {} is yours: {}", h.id, h.title));
                for c in self.hub.write(|s| s.accept(h.id)).unwrap_or_default().lines() {
                    lines.push_str(&format!("\n  - accept: {c}"));
                }
            } else if h.owner == name {
                lines.push_str(&format!("\n- task {} is yours, in review by @{}: {}", h.id, h.reviewer.as_deref().unwrap_or("?"), h.title));
            } else if h.review && h.reviewer.as_deref() == Some(name) {
                lines.push_str(&format!("\n- task {} by @{} waits on your review: {}", h.id, h.owner, h.title));
            }
        }
        Some(format!(
            "[collab] Your context was compacted, and its summary may have dropped some of this; the board says:{lines}\n\nCall `read` for the group's news, then go on."
        ))
    }

    /// Goes back to before member `i`'s turn `k`: its process ends, the
    /// next forks its session at the reply before it, with its read back
    /// there too, and is first told what stays done since (bob #3969).
    /// What a rewind to before member i's kth message asks first: the
    /// messages it takes back, that one with them (both front ends).
    fn rewind_question(&self, i: usize, k: usize) -> String {
        let a = &self.agents[i];
        let what = match a.turns.len().saturating_sub(k) {
            0 | 1 => "this one message".to_owned(),
            n => format!("{n} messages: this one and the {} after it", n - 1),
        };
        format!("Take @{} back to before this message? It forgets {what}.", a.name)
    }

    fn rewind_to(&mut self, i: usize, k: usize) {
        let name = self.agents[i].name.clone();
        if !self.agents[i].harness.features().rewind {
            return self.info(format!("@{name}'s program does not support /rewind"));
        }
        if self.agents[i].turns.get(k).is_some_and(|t| t.uuid.is_empty()) {
            self.error(format!("@{name} has that message queued for after its turn; rewind once the turn ends"));
            return;
        }
        let Some(turn) = self.agents[i].turns.drain(k..).next() else { return };
        let mut held = Vec::new();
        let _ = self.hub.write(|s| s.held(&mut held));
        let tasks: Vec<String> = held.iter().filter(|h| !h.review && h.owner == name).map(|h| format!("\n- task {} is yours: {}", h.id, h.title)).collect();
        let tasks = if tasks.is_empty() { "\nYou hold no task.".to_owned() } else { tasks.concat() };
        let head = server::git(&self.agents[i].dir, &["log", "-1", "--format=%h %s"]).unwrap_or_default();
        let note = format!(
            "[collab] @{} rewound your conversation to just before this message of {}: \"{}\". What you did after it is gone from your memory, not from the group or your worktree:{tasks}\nYour worktree's HEAD is {head}.\n\nThe group's messages since are unread again: call `read`, then go on.",
            self.opts.human,
            turn.at,
            first_line(&turn.text)
        );
        self.hub.rewind_to(&name, turn.seen);
        self.info(format!("@{name} goes back to before its message of {}; its files stay as they are", turn.at));
        let a = &mut self.agents[i];
        a.rewind_at = Some(turn.uuid);
        a.last_reply.clear();
        a.queue.clear();
        if matches!(a.status, Status::NotStarted | Status::Exited) {
            self.tell(i, 0, note);
        } else {
            a.rewound = Some(note);
            a.kill();
        }
    }

    fn remove(&mut self, rest: &str) {
        let name = rest.trim_start_matches('@');
        let Some(i) = agents::find(&self.agents, name).filter(|&i| !self.agents[i].removed) else {
            return self.info(format!("/kill @name: @{name} is not a member"));
        };
        self.withdraw_asks(i);
        self.agents[i].remove();
        self.sync_roster();
        // its dropped connection keeps what it held: this takes it
        let gone = self.agents[i].name.clone();
        // a part it gave back in its last turn has no end now
        self.end_parts(&gone, None, false);
        crate::server::give_back(&self.hub, &gone, &format!("@{gone} is not a member"));
        if let Filter::Agent(f) = self.filter
            && f == i
        {
            self.filter = Filter::All;
        }
        self.info(format!("@{name} stopped and left the group; its worktree stays; /spawn {name} brings it back"));
    }

    /// Takes back the person's post `id` that waits in members' queues:
    /// out of them, out of the group, and a line in the stream for it.
    /// Only while no member has it: none got it idle, none read it in the
    /// group. Its text is back in the composer, to mend, over
    /// a draft written meanwhile.
    fn unsend(&mut self, id: i64) {
        if !self.cancellable(id) {
            return self.info("cancel: a member has it already".into());
        }
        for a in &mut self.agents {
            a.queue.retain(|(about, _)| *about != id);
        }
        self.held.retain(|(_, about, _)| *about != id);
        if let Err(e) = self.hub.unpost(id, &self.opts.human) {
            return self.info(format!("cancel: {e}"));
        }
        if let Some(e) = self.entries.iter_mut().rev().find(|e| e.post == id && e.kind == Kind::Mine) {
            let first = e.text.lines().next().unwrap_or_default();
            e.text = format!("taken back: {}", cut(first, 80));
            e.kind = Kind::Info;
            // always back to mend; a draft written meanwhile stays under it
            let taken = std::mem::take(&mut e.detail);
            let text = if self.input.is_empty() { taken } else { format!("{taken}\n{}", self.input.text()) };
            self.input.set(text);
        }
    }

    /// Whether the person's post `id` reached no member yet.
    fn cancellable(&self, id: i64) -> bool {
        !self.reached.contains(&id) && self.agents.iter().all(|a| self.hub.seen(&a.name) < id)
    }

    fn interrupt(&mut self, named: &[String]) {
        let all = named.iter().any(|n| n == "all");
        if all {
            self.sign_in = None;
            self.logout_stop.store(true, Ordering::Relaxed);
        }
        for i in 0..self.agents.len() {
            if all || named.contains(&self.agents[i].name) {
                if let Err(e) = self.agents[i].interrupt() {
                    let name = self.agents[i].name.clone();
                    self.error(format!("could not interrupt @{name}: {e}"));
                }
                self.remove_sign_in_waiter(i);
            }
        }
    }

    /// Starts collab again. When collab is built from this project, the
    /// new build is made first: the restart comes when it succeeds.
    fn restart(&mut self) {
        self.sign_in = None;
        if self.building {
            return self.info("/restart: the build is running; the restart follows it".into());
        }
        // the person's own /restart does not wait for a member's
        self.asked = None;
        if !self.build() {
            self.restart = true;
            self.quit = true;
        }
    }

    /// A member asked to restart: as /restart, but once built it waits
    /// for every member's turn to end. A second ask meanwhile is the same.
    fn restart_asked(&mut self, who: &str) {
        if self.asked.is_some() || self.building || self.waiting {
            return;
        }
        self.asked = Some(who.to_owned());
        if !self.build() {
            self.waiting = true;
            self.hub.set_restarting(true);
        }
    }

    /// Restarts a waiting member's restart once no member is mid-turn; one
    /// that waits past RESTART_WAIT gives up, and what it held goes now.
    fn restart_if_idle(&mut self) {
        if !self.waiting {
            return;
        }
        let busy: Vec<String> =
            self.agents.iter().filter(|a| !a.removed && matches!(a.status, Status::Working | Status::Asking)).map(|a| format!("@{}", a.name)).collect();
        if busy.is_empty() {
            self.restart = true;
            self.quit = true;
            return;
        }
        let since = *self.waited.get_or_insert_with(Instant::now);
        if since.elapsed() < RESTART_WAIT {
            return;
        }
        self.waiting = false;
        self.hub.set_restarting(false);
        self.waited = None;
        let who = self.asked.take().unwrap_or_default();
        let wait = elapsed(RESTART_WAIT);
        let body = format!("@{who} your restart waited {wait} for {} and was given up; collab goes on as it is: ask again", busy.join(" "));
        self.info(format!("the restart waited {wait} for {} and was given up", busy.join(" ")));
        let _ = self.hub.notice_to("restart", &body, Some(&who), About::of(&who, None, Some("restart.giveup")));
        // under a pause what was held waits on for /resume
        if !self.paused {
            self.deliver_held();
        }
    }

    /// Sends members what was held for them, in order.
    fn deliver_held(&mut self) {
        for (name, about, text) in std::mem::take(&mut self.held) {
            if let Some(i) = agents::find(&self.agents, &name) {
                self.tell(i, about, text);
            }
        }
    }

    /// The provider whose sign-in member `i` runs on: an OpenAI member's.
    fn provider_of(&self, i: usize) -> Option<harness::login::Provider> {
        let a = &self.agents[i];
        a.model.as_deref().or(self.opts.model.as_deref()).and_then(harness::login::Provider::for_model)
    }

    /// Reads the kept sign-in into `sign_stamp`: the file read again only
    /// when it changed (fable #10529).
    fn sign_read(&mut self) {
        let p = harness::login::Provider::Codex;
        let stamp = Some(p.changed_at());
        let api_stamp = harness::openai::api_key::changed_at();
        if stamp != self.sign_stamp.0 || self.api_stamp != api_stamp {
            self.api_stamp = api_stamp;
            self.api_catalog = harness::openai::auth::api_catalog();
            let api = self.api_catalog.is_some();
            self.sign_stamp = (stamp, !api && p.signed_out(), api || matches!(p.ready(), Ok(true)));
            let _ = harness::openai::auth::effective(Some(&self.hub));
            // another account's sign-in, with no sign-out seen between:
            // the plan's usage was the one before's (astra #10848)
            let who = p.account();
            if who != self.sign_who {
                self.limits.retain(|l| !l.name.starts_with(OPENAI_LIMIT));
                self.sign_who = who;
            }
        }
    }

    fn knows_model(&self, model: &str) -> bool {
        let model = harness::openai_of(model);
        match (&self.api_catalog, model.strip_prefix(harness::openai::member::FEATURES.prefix)) {
            (Some(_), Some(id)) => !id.is_empty() && id.bytes().all(|b| b.is_ascii_graphic()),
            _ => known_model(&model),
        }
    }

    fn warn_api_window(&mut self, model: Option<&str>) {
        if self.api_catalog.is_some()
            && let Some(model) = model.map(harness::openai_of)
            && let Some(id) = model.strip_prefix(harness::openai::member::FEATURES.prefix)
            && harness::openai::models::api_model(id).0.is_none()
        {
            self.info(format!("Collab does not know the context window for {model}."));
        }
    }

    /// The providers whose sign-in a picker and /spawn's usage offer: those
    /// with none that lets a member run, as last read (task 1017).
    fn sign_in_rows(&self) -> impl Iterator<Item = harness::login::Provider> + use<> {
        let ready = self.sign_stamp.2;
        harness::login::Provider::ALL.into_iter().filter(move |_| !ready)
    }

    /// The model pickers' rows: `model_rows`, those of a provider with no
    /// sign-in left out, then a sign-in that is needed (fable #10793).
    fn picker_models(&self) -> impl Iterator<Item = (String, String)> + use<> {
        let ready = self.sign_stamp.2;
        let api = self.api_catalog.as_ref();
        let catalog: Vec<_> = api.into_iter().flatten().map(|m| (format!("openai/{m}"), String::new())).collect();
        let use_plan = ready && api.is_none();
        model_rows()
            .filter(move |(m, _)| use_plan || harness::login::Provider::for_model(m).is_none())
            .chain(catalog)
            .chain(self.sign_in_rows().map(|p| (format!("login:{}", p.id()), p.button().to_owned())))
    }

    /// Where model `m` is in the pickers' rows.
    fn picker_at(&self, m: &str) -> u16 {
        self.picker_models().position(|(x, _)| x == m).unwrap_or(0) as u16
    }

    /// Reads whether the person signed out of codex, here or outside, and
    /// moves the OpenAI members with it: signed out, none is picked to
    /// review or take a task, and their reviews go to others; signed in
    /// again, what waited goes to them, once each (fable #10488).
    fn sign_state(&mut self) {
        self.sign_read();
        let out = self.logging_out || self.sign_stamp.1;
        // a member moved to another model follows its new one (astra #10582)
        let want = |i: usize| out && !self.agents[i].removed && self.provider_of(i).is_some();
        if out == self.signed_out && (0..self.agents.len()).all(|i| self.agents[i].signed_out == want(i)) {
            return;
        }
        let wants: Vec<bool> = (0..self.agents.len()).map(want).collect();
        // the plan's usage was the account's signed out of: the next one's
        // comes with its first answer; a Codex member's stays (astra #10840)
        if out && !self.signed_out {
            self.limits.retain(|l| !l.name.starts_with(OPENAI_LIMIT));
        }
        self.signed_out = out;
        let (mut names, mut newly, mut working, mut freed) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for (a, &w) in self.agents.iter_mut().zip(&wants) {
            if !w && a.signed_out {
                freed.push(a.name.clone());
            }
            if w && !a.signed_out {
                newly.push(a.name.clone());
                if matches!(a.status, Status::Working | Status::Asking) {
                    working.push(a.name.clone());
                }
            }
            a.signed_out = w;
            if w {
                names.push(a.name.clone());
            }
        }
        self.hub.set_signed_out(names);
        for name in newly {
            if let Err(e) = server::hand_over_reviews(&self.hub, &name) {
                self.error(format!("could not give @{name}'s reviews to others: {e}"));
            }
        }
        // their turns stop, on a sign-out here or outside (astra #10582)
        if !working.is_empty() {
            self.interrupt(&working);
        }
        // what waited goes to those who may work again, once each; the
        // rest waits on, and a person's message in it opens no window again
        if !freed.is_empty() && !self.waiting && !self.paused {
            let (go, wait) = std::mem::take(&mut self.held).into_iter().partition(|h| freed.contains(&h.0));
            self.held = wait;
            for (name, about, text) in go {
                if let Some(i) = agents::find(&self.agents, &name) {
                    self.tell(i, about, text);
                }
            }
        }
    }

    /// /logout `rest`: the first asks, a second within LOGOUT_ASK signs
    /// out. No member is removed: the OpenAI ones stop until the person
    /// signs in again (semih #10487).
    fn logout(&mut self, rest: &str) {
        match rest {
            "openai --api-key" => {
                self.logout_ask = None;
                return match harness::openai::api_key::remove_here() {
                    Ok(note) => {
                        self.sign_state();
                        self.info(note);
                    }
                    Err(error) => self.error(error),
                };
            }
            "openai" => {
                self.logout_ask = None;
                return self.info("Use /logout openai --chatgpt to sign out of ChatGPT. Use /logout openai --api-key to remove the saved API key.".into());
            }
            _ => {}
        }
        let Some(provider) = harness::login::Provider::named(if rest == "openai --chatgpt" { "openai" } else { rest }) else {
            return self.info("Use /logout openai to choose which credential to remove.".into());
        };
        // one at a time: a second would take the stop /stop @all gives the
        // first (astra #10613)
        if self.logging_out {
            self.logout_ask = None;
            return self.info(format!("{}: the sign-out is under way; /stop @all ends it.", provider.id()));
        }
        // any kept token, as the CLI's sign-out revokes it (astra #10582)
        match provider.has_token() {
            Ok(true) => {}
            Ok(false) => {
                self.logout_ask = None;
                return self.info(format!("{}: not signed in.", provider.id()));
            }
            Err(e) => {
                self.logout_ask = None;
                return self.error(format!("/logout {}: {e}", provider.id()));
            }
        }
        let members: Vec<usize> = (0..self.agents.len()).filter(|&i| !self.agents[i].removed && self.provider_of(i) == Some(provider)).collect();
        if !self.logout_ask.is_some_and(|(p, until)| p == provider && Instant::now() < until) {
            self.logout_ask = Some((provider, Instant::now() + LOGOUT_ASK));
            let working = members.iter().filter(|&&i| matches!(self.agents[i].status, Status::Working | Status::Asking)).count();
            let n = members.len();
            let mut said = format!("{n} OpenAI {} until you sign in again. Nothing is removed.", if n == 1 { "member stops" } else { "members stop" });
            match working {
                0 => {}
                1 => said.push_str(" 1 of them works now: its turn stops."),
                w => said.push_str(&format!(" {w} of them work now: their turns stop.")),
            }
            return self.info(format!("{said} Type /logout {rest} again in {} s to confirm.", LOGOUT_ASK.as_secs()));
        }
        self.logout_ask = None;
        let Some(tx) = self.tx.clone() else { return };
        self.logging_out = true;
        self.sign_state();
        // each sign-out its own stop: /stop @all and /quit end this one
        self.logout_stop = Arc::new(AtomicBool::new(false));
        let stop = self.logout_stop.clone();
        let spawned = thread::Builder::new().name("logout".into()).spawn(move || {
            let _ = tx.send(Ev::SignedOut(provider, provider.sign_out(&stop)));
        });
        if let Err(e) = spawned {
            self.signed_out_ended(provider, Err(e.to_string()));
        }
    }

    /// /logout's sign-out ended: said, and the members move with what
    /// the sign-in is now (a failed one leaves it as it was).
    fn signed_out_ended(&mut self, provider: harness::login::Provider, got: Result<String, String>) {
        self.logging_out = false;
        match got {
            Ok(said) => self.info(format!("{}: {said}", provider.id())),
            Err(e) => self.error(format!("/logout {}: {e}", provider.id())),
        }
        self.sign_state();
    }

    /// /pause: members end the turns under way, and nothing new is sent to
    /// any of them; /resume sends what came meanwhile.
    fn pause(&mut self, on: bool) {
        match (on, self.paused) {
            (true, true) => self.info("/pause: already paused; /resume sends the members what waits".into()),
            (false, false) => self.info("/resume: not paused".into()),
            (true, false) => {
                self.paused = true;
                self.hub.set_paused(true);
                self.info("paused: members end the turns under way; nothing new goes to them until /resume".into());
            }
            (false, true) => {
                self.paused = false;
                self.hub.set_paused(false);
                let n = self.held.len();
                self.info(format!("resumed: {n} held message(s) go to the members"));
                // a waiting restart keeps them for after it
                if !self.waiting {
                    self.deliver_held();
                }
            }
        }
    }

    /// Starts building collab when it is this project's own build: Ev::Built
    /// reports the end. Returns false when there is nothing to build.
    fn build(&mut self) -> bool {
        let Some(tx) = self.tx.clone().filter(|_| own_build(&self.paths.root).is_some()) else {
            return false;
        };
        self.building = true;
        self.info("/restart: building (cargo build --release); collab restarts when it is done".into());
        let root = self.paths.root.clone();
        let spawned = thread::Builder::new().name("build".into()).spawn(move || {
            let out = std::process::Command::new("cargo").args(["build", "--release"]).current_dir(&root).output();
            let r = match out {
                Ok(o) if o.status.success() => Ok(()),
                Ok(o) => Err(String::from_utf8_lossy(&o.stderr).into_owned()),
                Err(e) => Err(format!("running cargo: {e}")),
            };
            let _ = tx.send(Ev::Built(r));
        });
        if let Err(e) = spawned {
            self.building = false;
            self.asked = None;
            self.error(format!("/restart: could not start the build: {e}"));
        }
        true
    }

    /// Names the session: kept in `.collab/`, set as the terminal's title,
    /// and given to each member's Claude Code session when it next starts.
    fn rename(&mut self, name: &str) {
        if name.starts_with('@') {
            return self.rename_member(name);
        }
        if name.is_empty() {
            let session = self.opts.name.as_ref().map_or_else(|| "No session name set.".to_owned(), |n| format!("Session name: {n}"));
            self.info(format!("{session}\n/rename <title> sets the session name. /rename - clears it.\n/rename @ann bea renames member @ann to @bea between turns. Its conversation, tasks, branch and worktree go with it."));
            return;
        }
        // the person's name taken away: the members name the session by
        // its work again, else it is collab
        if name == "-" {
            let _ = std::fs::remove_file(self.paths.data.join(NAME_FILE));
            self.opts.name = None;
            self.checked = None;
            self.info("This session has no name of yours now: the members name it by their work, else it is collab.".into());
            return;
        }
        if let Err(e) = std::fs::write(self.paths.data.join(NAME_FILE), name) {
            self.error(format!("saving the name: {e}"));
            return;
        }
        set_title(name);
        name.clone_into(&mut self.title);
        self.opts.name = Some(name.to_owned());
        self.info(format!("This session is now {name}. Members' Claude Code sessions take the name when they next start (/restart)."));
    }

    /// /rename @old new: member `old` is `new` from now on, its branch,
    /// worktree, env, tasks, read and session with it (semih #8198). Only
    /// between its turns: its process stops, and its next start goes on
    /// with its conversation under the new name, told so once.
    fn rename_member(&mut self, rest: &str) {
        let mut words = rest.split_whitespace();
        let old = words.next().unwrap_or_default().trim_start_matches('@');
        let new = words.next().unwrap_or_default().trim_start_matches('@');
        if !crate::hub::valid_name(new) || new == self.opts.human || words.next().is_some() {
            return self.info("/rename @name new: a new name of 1 to 32 of a-z 0-9 _ -, not yours".into());
        }
        let Some(i) = agents::find(&self.agents, old).filter(|&i| !self.agents[i].removed) else {
            return self.info(format!("/rename @{old} {new}: @{old} is not a member"));
        };
        if agents::find(&self.agents, new).is_some() {
            return self.info(format!("@{new} is a member here, or was: /spawn {new} brings it back"));
        }
        if matches!(self.agents[i].status, Status::Working | Status::Asking) {
            return self.info(format!("@{old} is in a turn: /stop @{old} or wait for it to end, then /rename again"));
        }
        // what would still go to the old name (Alice #8224)
        match self.hub.rename_held(old) {
            Ok(None) => {}
            Ok(Some(why)) => return self.info(format!("/rename @{old}: {why}; rename it once that is done")),
            Err(e) => return self.error(format!("database error: {e}")),
        }
        // one left unfinished is the next start's to finish (Alice #8285)
        match self.paths.pending_rename() {
            Ok(None) => {}
            Ok(Some((o, n))) => return self.info(format!("the rename of @{o} to @{n} is not finished: /restart finishes it, then /rename again")),
            Err(e) => return self.error(format!("could not rename @{old}: {e}")),
        }
        // a collab stopped from here on finishes it at its next start: onto
        // nothing of another's (Alice #8271)
        if let Err(e) = agents::rename_free(&self.paths, new).and_then(|()| self.paths.begin_rename(old, new).map_err(|e| e.to_string())) {
            return self.error(format!("could not rename @{old}: {e}"));
        }
        // undone whole, the record goes; else the next start finishes it
        let undone = |paths: &Paths, back: Result<(), String>, e: String| match back {
            Ok(()) => {
                paths.end_rename();
                format!("could not rename @{old}: {e}")
            }
            Err(b) => format!("could not rename @{old}: {e}; nor undo it: {b}; /restart finishes it"),
        };
        // its process runs as the old name, in the old worktree: ended
        // before that moves, as Windows moves no directory a process is
        // in; a rename that fails leaves it to start on its next message
        let a = &mut self.agents[i];
        a.kill();
        a.on_exit();
        a.status = Status::NotStarted;
        let dir = match agents::rename_tree(&self.paths, old, new) {
            Ok(dir) => dir,
            // what it moved before it failed, moved back: none of it is
            // another's (rename_free), so whatever is under `new` is its
            Err(e) => {
                let back = agents::finish_tree(&self.paths, new, old);
                return self.error(undone(&self.paths, back, e));
            }
        };
        if let Err(e) = self.hub.rename_member(old, new) {
            let back = agents::finish_tree(&self.paths, new, old);
            return self.error(undone(&self.paths, back, e.to_string()));
        }
        // the next start's members, picks and roles under the new name, or
        // none of it: a restart then finds one name everywhere
        let named = |n: &str| if n == old { new.to_owned() } else { n.to_owned() };
        let members: Vec<String> = self.agents.iter().filter(|a| !a.removed).map(|a| named(&a.name)).collect();
        let picks: Vec<(String, Option<&str>, Option<&str>)> = self.agents.iter().map(|a| (named(&a.name), a.model.as_deref(), a.effort.as_deref())).collect();
        // the hub's roles already carry the new name
        let roles = self.hub.roles();
        let keep_roles = |paths: &Paths, roles: &[(String, Role)]| paths.keep_roles(roles.iter().map(|(n, r)| (n.as_str(), r.name())));
        // its plan mode marker first: a stop after it finds the rename's
        // record, and the next start moves the rest
        let kept = self
            .paths
            .move_planning(old, new)
            .and_then(|()| self.paths.keep_members(&members))
            .and_then(|()| self.paths.keep_picks(picks.iter().map(|(n, m, e)| (n.as_str(), *m, *e))))
            .and_then(|()| keep_roles(&self.paths, &roles));
        if let Err(e) = kept {
            // the marker, members and picks as they are, under the old
            // name, kept again: one of them may have been written (Alice
            // #8300); the roles, written last and whole, were not
            let members: Vec<String> = self.agents.iter().filter(|a| !a.removed).map(|a| a.name.clone()).collect();
            let back = self
                .hub
                .rename_member(new, old)
                .map_err(|e| e.to_string())
                .and_then(|()| agents::finish_tree(&self.paths, new, old))
                .and_then(|()| self.paths.move_planning(new, old).map_err(|e| e.to_string()))
                .and_then(|()| self.paths.keep_members(&members).map_err(|e| e.to_string()))
                .and_then(|()| {
                    let picks = self.agents.iter().map(|a| (a.name.as_str(), a.model.as_deref(), a.effort.as_deref()));
                    self.paths.keep_picks(picks).map_err(|e| e.to_string())
                });
            return self.error(undone(&self.paths, back, format!("keeping the members: {e}")));
        }
        self.paths.end_rename();
        let a = &mut self.agents[i];
        new.clone_into(&mut a.name);
        a.dir = dir;
        a.renamed_from = Some(old.to_owned());
        agents::keep_renamed(&self.paths, old, new);
        rename_context(&self.paths, old, new);
        if let Some(u) = self.usages.remove(old) {
            self.usages.insert(new.to_owned(), u);
        }
        self.sync_roster();
        if let Err(e) = self.hub.post(SYSTEM, "join", &format!("@{old} is now @{new}: its branch is collab/{new}; its tasks and reviews went with it")) {
            self.error(format!("database error: {e}"));
        }
        self.info(format!("@{old} is now @{new}; it goes on with its conversation on its next message"));
    }

    /// /export: every message, or task N's thread (the notices about it and
    /// the posts that name it), as markdown in the data's exports/, to keep
    /// or share a session.
    fn export(&mut self, rest: &str) {
        let task = match rest.trim_start_matches('#') {
            "" => None,
            n => match n.parse::<i64>() {
                Ok(id) => match self.hub.write(|s| s.task(id)) {
                    Ok(Some((_, _, title, _))) => Some((id, title)),
                    Ok(None) => return self.info(format!("there is no task {id}")),
                    Err(e) => return self.error(format!("database error: {e}")),
                },
                Err(_) => return self.info("/export 12: task 12's thread; /export alone: every message".into()),
            },
        };
        let mut all = Vec::new();
        if let Err(e) = self.hub.write(|s| s.recent(i64::MAX, &mut all)) {
            return self.error(format!("database error: {e}"));
        }
        let now = chrono::Local::now();
        let name = match &task {
            Some((id, _)) => format!("task-{id}-{}.md", now.format("%Y%m%d-%H%M%S")),
            None => format!("stream-{}.md", now.format("%Y%m%d-%H%M%S")),
        };
        let (md, n) =
            export_md(&all, task.as_ref().map(|(id, t)| (*id, t.as_str())), &self.paths.root.display().to_string(), &now.format("%Y-%m-%d %H:%M").to_string());
        let dir = self.paths.data.join("exports");
        let path = dir.join(name);
        match std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, md)) {
            Ok(()) => self.info(format!("wrote {n} message{} to {}", if n == 1 { "" } else { "s" }, path.display())),
            Err(e) => self.error(format!("could not write {}: {e}", path.display())),
        }
    }

    fn assign(&mut self, rest: &str) {
        let mut parts = rest.split_whitespace();
        let (Some(id), Some(who)) = (parts.next().and_then(|s| s.parse::<i64>().ok()), parts.next().and_then(|s| s.strip_prefix('@'))) else {
            return self.info("/assign <task id> @name".into());
        };
        let Some(a) = agents::find(&self.agents, who) else {
            return self.info(format!("@{who} is not a member"));
        };
        // in a turn: that turn stays with the task it had (task 1105)
        let busy = matches!(self.agents[a].status, Status::Working | Status::Asking).then_some("assign.busy");
        let mut title = String::new();
        match self.hub.write(|s| s.claim(id, who, &mut title)) {
            Ok(None) => {
                let human = self.opts.human.clone();
                // its actor and task: the assigned member's part opens as
                // with a claim, live and at a start (task 1105)
                let about = About::of(who, Some(id), busy);
                if busy.is_some() {
                    self.assigned.push((who.to_owned(), id, None));
                }
                let _ = self.hub.post_about(&human, "assign", &format!("@{who} task {id} is yours: {title}"), &about);
            }
            Ok(Some(Refusal::NoSuchTask)) => self.info(format!("there is no task {id}")),
            Ok(Some(Refusal::Held { status, owner })) => self.info(format!("task {id} is {status}{}", owner.map(|o| format!(" by @{o}")).unwrap_or_default())),
            Err(e) => self.error(format!("database error: {e}")),
        }
    }

    /// `/poll question | option | option`, or `/poll close 3`.
    fn poll(&mut self, rest: &str) {
        let human = self.opts.human.clone();
        let mut out = String::new();
        let done = if let Some(id) = rest.strip_prefix("close ").and_then(|n| n.trim().parse::<i64>().ok()) {
            self.hub.close_poll(id, &human, true, &mut out).map(|_| ())
        } else {
            // None of these is added anyway: two others at least
            let parts: Vec<&str> = rest.split('|').map(str::trim).filter(|p| !p.is_empty() && !p.eq_ignore_ascii_case(crate::hub::NONE)).collect();
            let [question, options @ ..] = parts.as_slice() else { return self.info("/poll question | option | option".into()) };
            if options.len() < 2 {
                return self.info("/poll question | option | option: two options at least".into());
            }
            // the person sees everything, so is never behind
            self.hub.open_poll(&human, question, options, i64::MAX, &mut out).map(|_| out.clear())
        };
        match done {
            Ok(()) if !out.is_empty() => self.info(out),
            Ok(()) => {}
            Err(e) => self.error(format!("database error: {e}")),
        }
    }

    /// Fast-forwards the main checkout to a member's branch, as
    /// `server::merge` does; then what only the screen knows: the group's
    /// cost and a big context compacted.
    fn merge(&mut self, rest: &str) {
        let Some(who) = rest.strip_prefix('@').filter(|w| !w.is_empty() && !w.contains(' ')) else {
            return self.info("/merge @name".into());
        };
        match server::merge(&self.hub, &self.paths, who) {
            server::Merged::Done { task, left } => {
                // what the whole group spent since the last merge, reviews and
                // reads too, stays with the merged task as its group cost
                let spent: f64 = self.agents.iter().map(Agent::cost).sum();
                let group = (spent - std::mem::replace(&mut self.spent_merged, spent)).max(0.0);
                if let Some(task) = task {
                    let _ = self.hub.add_metric(task, SYSTEM, "group cost", group, Some("$"), None, None);
                }
                if left {
                    self.info(format!("collab/{who} has commits after the one marked ready; they were not merged"));
                }
                // its work is in: a big context is compacted, so each later
                // call reads less
                if let Some(i) = crate::agents::find(&self.agents, who)
                    && compacts(self.agents[i].context, self.agents[i].window, COMPACT_AT)
                    && let Err(e) = self.agents[i].compact()
                {
                    self.error(format!("could not reach @{who}: {e}"));
                }
            }
            server::Merged::Not(why) if why.is_empty() => {}
            server::Merged::Not(why) => self.info(why),
            server::Merged::Failed(why) => self.error(why),
        }
    }

    /// The Help panel, as tern's: its keys a group each, the terminal's
    /// own after them, what a rule is and where the two files are, then
    /// the commands, in two columns when `width` holds them.
    fn keys_lines(&self, width: usize) -> Vec<Line<'static>> {
        const KEY_W: usize = 22;
        let head = |h: &str| Line::styled(h.to_owned(), Style::default().add_modifier(Modifier::BOLD));
        let key = Style::default().fg(Color::Cyan);
        // a row whose words wrap under its words, not under its key, in
        // `w` cells; each line its key's cell and its words', unpadded
        let cells = |k: &str, what: &str, w: usize| -> Vec<(String, String)> {
            let words = wrap(what, w.saturating_sub(KEY_W + 1).max(20));
            let mut out = vec![(format!("{k:<KEY_W$} "), words.first().cloned().unwrap_or_default())];
            out.extend(words.into_iter().skip(1).map(|w| (" ".repeat(KEY_W + 1), w)));
            out
        };
        let line = |(k, what): (String, String)| vec![Span::styled(k, key), Span::raw(what)];
        let rows = |k: String, what: &str| -> Vec<Line<'static>> { cells(&k, what, width).into_iter().map(|c| Line::from(line(c))).collect() };
        let mut lines = Vec::new();
        for (group, keys) in tsp::KEYS {
            lines.push(head(group));
            for (ids, what) in *keys {
                let caps: Vec<String> = ids.iter().map(|id| keycap(id)).collect();
                lines.extend(rows(caps.join(" "), what));
            }
            lines.push(Line::default());
        }
        lines.push(head("In a terminal"));
        lines.extend(TERM_KEYS.iter().flat_map(|(k, what)| rows((*k).to_owned(), what)));
        lines.push(Line::default());
        let dim = Style::default().fg(Color::DarkGray);
        lines.push(head("Rules"));
        lines.push(Line::raw(
            "A rule refuses a member's tool call before it runs, and tells the member why. Each line is a rule: the tool | text its call holds | what to tell it. For example:",
        ));
        lines.push(Line::styled("  Bash | git stash pop | Never pop the shared stash", key));
        lines.extend(rows("rules file".into(), &self.paths.data.join(crate::rules::FILE).display().to_string()));
        lines.extend(rows("always allowed".into(), &self.paths.data.join(agents::ALLOWED).display().to_string()));
        lines.push(Line::styled("Ctrl+A adds to always allowed; delete a line to take it back.", dim));
        lines.push(Line::default());
        lines.push(head("Commands"));
        // two halves side by side when each has room for its words, as tern's
        let half = width / 2;
        if half >= KEY_W + 30 {
            let (first, second) = COMMANDS.split_at(COMMANDS.len().div_ceil(2));
            for (n, (c, what)) in first.iter().enumerate() {
                let left = cells(c, what, half - 1);
                let right = second.get(n).map_or(Vec::new(), |(c, what)| cells(c, what, half - 1));
                for k in 0..left.len().max(right.len()) {
                    let (key_cell, words) = left.get(k).cloned().unwrap_or_else(|| (" ".repeat(KEY_W + 1), String::new()));
                    let pad = half.saturating_sub(key_cell.chars().count() + words.chars().count());
                    let mut spans = line((key_cell, words + &" ".repeat(pad)));
                    if let Some(c) = right.get(k) {
                        spans.extend(line(c.clone()));
                    }
                    lines.push(Line::from(spans));
                }
            }
        } else {
            lines.extend(COMMANDS.iter().flat_map(|(c, what)| rows((*c).to_owned(), what)));
        }
        lines
    }

    /// A button drawn at `area`: a click there sends `m`.
    fn hit(&self, area: Rect, m: tsp::Msg) {
        self.hits.borrow_mut().push((area, m));
    }

    /// A list's rows drawn in `area` from its line `top` on, `h` lines
    /// each: a click on a row sends its message; a row with none takes no click.
    fn hit_rows(&self, area: Rect, top: usize, h: u16, rows: impl IntoIterator<Item = Option<tsp::Msg>>) {
        for (n, m) in rows.into_iter().enumerate() {
            let Some(y) = (n * h as usize).checked_sub(top) else { continue };
            if y >= area.height as usize {
                break;
            }
            if let Some(m) = m {
                self.hit(Rect { y: area.y + y as u16, height: h.min(area.height - y as u16), ..area }, m);
            }
        }
    }

    /// A click on the terminal screen: the button drawn last under it
    /// does what tern's click on it does.
    fn click(&mut self, at: Position) {
        let Some(m) = self.hits.borrow().iter().rev().find(|(r, _)| r.contains(at)).map(|(_, m)| m.clone()) else { return };
        if let Some(name) = tsp::button(&m) {
            self.used(&name);
        }
        let fx = self.on_msg(m);
        if let Some(osc) = fx.copy {
            let mut out = io::stdout();
            let _ = out.write_all(osc.as_bytes());
            let _ = out.flush();
        }
        if let Some(i) = fx.reveal {
            self.sel = Some(i);
        }
    }

    fn draw(&self, f: &mut Frame) {
        self.hits.borrow_mut().clear();
        self.draw_main(f);
        if let Some(group) = &self.sign_in {
            self.hits.borrow_mut().retain(|(_, msg)| matches!(msg, tsp::Msg::StopAll));
            group.window.terminal(&self.sign_in_waiting(), f, |area, act| self.hit(area, tsp::Msg::SignInAction(act)));
        }
    }

    fn draw_main(&self, f: &mut Frame) {
        let width = f.area().width.saturating_sub(2) as usize;
        let (rows, cursor) = self.input.layout(width);
        // a rule, then the rows written, from 1 up to 8
        // none while a card stands in its place
        let card = self.card();
        let input_h = if card { 0 } else { rows.len().clamp(1, 8) as u16 + 1 };
        // a permission ask, and a poll the person has not voted on under it
        // (behind the ask it was never seen, semih #5843)
        // at most all but 8 rows, so the stream keeps a few (fit cuts the
        // cards' options to it); on a short terminal 5 rows if the status
        // line, the rule, the message line and a row of the stream leave
        // them, its head, ❯, "… more" and keys (Fable #3)
        let h = f.area().height;
        let cards = (self.ask_lines(f.area().width).len() + self.ballot_lines(f.area().width).len()) as u16;
        let ask_h = cards.min(h.saturating_sub(8).max(h.saturating_sub(input_h + 3).min(5)));
        // what is left past the status line, the stream's row and the rule,
        // for the list, the blank rows, the work, the board and the queue
        // in turn
        let mut left = h.saturating_sub(input_h + ask_h + 3) as usize;
        // what Tab completes: a command, or a member's name after @
        let commands = self.list();
        let picked = self.pick.min(commands.len().saturating_sub(1));
        // LIST_ROWS of it at most, the pick in them, and a row saying how
        // many more, so the stream keeps its room; fewer where the rows are
        // not there, its "N of M" kept; the window stays where it was until
        // the pick leaves it
        let cap = left.min(LIST_ROWS + 1);
        let list_rows = if commands.len() <= cap.min(LIST_ROWS) {
            commands.len()
        } else if cap >= 2 {
            (cap - 1).min(LIST_ROWS)
        } else {
            cap
        };
        let first = self.list_top.get().min(commands.len().saturating_sub(list_rows)).clamp(picked.saturating_sub(list_rows.saturating_sub(1)), picked);
        self.list_top.set(first);
        let more = commands.len().saturating_sub(list_rows);
        let counted = more > 0 && cap >= 2;
        let shown = list_rows + usize::from(counted);
        left -= shown;
        let mut room = |n: usize| {
            let n = n.min(left);
            left -= n;
            n as u16
        };
        let (top_h, under_h) = (room(1), room(1));
        let queue = self.queue_lines(width);
        let work = self.work_lines(width);
        // the board's row and the status bar only when they say something
        let board = self.tasks_line();
        let (work_h, board_h, queue_h) = (room(work.len()), room(usize::from(!board.spans.is_empty())), room(queue.len()));
        // blank rows keep the stream apart from the status line above and
        // the board below; a rule closes the message line, the status bar on it
        let [status, _, stream, _, working, tasks, queued, ask, list, input, rule] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(top_h),
            Constraint::Min(1),
            Constraint::Length(under_h),
            Constraint::Length(work_h),
            Constraint::Length(board_h),
            Constraint::Length(queue_h),
            Constraint::Length(ask_h),
            Constraint::Length(shown as u16),
            Constraint::Length(input_h),
            Constraint::Length(1),
        ])
        .areas(f.area());
        f.render_widget(Paragraph::new(self.status_line(status)), status);
        self.draw_stream(f, stream);
        // a peek asked for, under the status line's
        self.draw_peek(f, stream);
        f.render_widget(Paragraph::new(work), working);
        // a poll's seg brings its card back, Esc having put it off
        let mut x = tasks.x;
        for s in &board.spans {
            if let Some(id) = s.content.strip_prefix(" poll ").and_then(|r| r.split(' ').next()).and_then(|n| n.parse().ok()) {
                self.hit(Rect { x, y: tasks.y, width: s.width() as u16, height: 1 }, tsp::Msg::Ballot(id));
            }
            x += s.width() as u16;
        }
        f.render_widget(Paragraph::new(board), tasks);
        for (n, (_, buttons)) in queue.iter().enumerate().take(queued.height as usize) {
            for (x, w, m) in buttons {
                self.hit(Rect { x: queued.x + x, y: queued.y + n as u16, width: *w, height: 1 }, m.clone());
            }
        }
        f.render_widget(Paragraph::new(queue.into_iter().map(|(l, _)| l).collect::<Vec<_>>()), queued);
        self.draw_ask(f, ask);
        // the longest name sets the column, two spaces after it, so a
        // description never reads as part of a name
        let col = commands.iter().map(|(c, _)| c.chars().count()).max().unwrap_or(0) + 1;
        let room = (list.width as usize).saturating_sub(2 + col + 1);
        let mut lines: Vec<Line> = commands
            .iter()
            .enumerate()
            .skip(first)
            .take(list_rows)
            .map(|(n, (c, what))| {
                let (mark, style) = if n == picked {
                    ("› ", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD | Modifier::REVERSED))
                } else {
                    ("  ", Style::default().fg(Color::Cyan))
                };
                Line::from(vec![
                    Span::styled(mark, style.remove_modifier(Modifier::REVERSED)),
                    Span::styled(format!("{c:<col$}"), style),
                    Span::styled(
                        format!(" {}", if what.chars().count() > room { cut(what, room.saturating_sub(1)) } else { what.to_string() }),
                        Style::default().fg(Color::Gray),
                    ),
                ])
            })
            .collect();
        if counted {
            lines.push(Line::styled(format!("  {} of {} · ↑↓ for the rest", picked + 1, commands.len()), Style::default().fg(Color::DarkGray)));
        }
        f.render_widget(Paragraph::new(lines), list);
        for n in 0..(list_rows as u16).min(list.height) {
            self.hit(Rect { y: list.y + n, height: 1, ..list }, tsp::Msg::Pick(first + n as usize));
        }
        if !card {
            self.draw_input(f, input, rows, cursor);
        }
        let (line, buttons) = self.composer_line(rule.width as usize);
        for (x, w, m) in buttons {
            self.hit(Rect { x: rule.x + x, y: rule.y, width: w, height: 1 }, m);
        }
        f.render_widget(Paragraph::new(line), rule);
        // a panel or an entry opened takes the screen between the status
        // line and the ask: nothing of the stream or the dock shows or
        // clicks beside it (the composer stays, for My Messages' reply)
        if self.detail.is_some() || self.panel.is_some() {
            let under = Rect { y: status.y + 1, height: ask.y.saturating_sub(status.y + 1), ..f.area() };
            self.hits.borrow_mut().retain(|(r, _)| !r.intersects(under));
            f.render_widget(Clear, under);
        }
        // the panels' room: in from the sides, a blank row under the status
        // line (on it, a panel's top border ran into it, semih #5878), down
        // to the ask, never over the composer
        let mut room = f.area().inner(ratatui::layout::Margin { horizontal: 2, vertical: 1 });
        room.y += 1;
        room.height = room.height.saturating_sub(1).min(ask.y.saturating_sub(room.y));
        if let Some((ix, scroll)) = self.detail {
            let e = &self.entries[ix];
            let area = room;
            let body = if e.detail.is_empty() && e.diff.is_empty() { &e.text } else { &e.detail };
            let w = area.width.saturating_sub(2) as usize;
            let text: Text = match e.kind {
                Kind::Mine | Kind::Post { .. } | Kind::Text => md::render(body, w, Style::default()).into_iter().map(Line::from).collect::<Vec<_>>().into(),
                _ => {
                    // an edit numbered and whole, as its card opened
                    let lang = crate::syntax::lang(tsp::tool_line(&e.text).target);
                    let mut lines = term::edit_lines(&e.diff, w, lang, usize::MAX, true).0;
                    lines.extend(body.lines().map(|l| Line::raw(l.to_owned())));
                    lines.into()
                }
            };
            // a call's box names it: "Write paths.rs"
            let call = match e.kind {
                Kind::Tool(_) => {
                    let t = tsp::tool_line(&e.text);
                    format!("{} {} · ", t.name, t.target)
                }
                _ => String::new(),
            };
            let p = Paragraph::new(text)
                .wrap(Wrap { trim: false })
                .block(Block::default().borders(Borders::ALL).title(hint(&format!(" {} · {} · {call}Esc closes ", e.at, e.who), area.width)));
            // as tall as what it holds, wrapped as drawn (borders in), up to
            // the screen; it scrolls no further than its last line
            let need = p.line_count(area.width).min(u16::MAX as usize) as u16;
            let area = Rect { height: area.height.min(need), ..area };
            let end = need.saturating_sub(area.height);
            self.detail_end.set(end);
            f.render_widget(Clear, area);
            f.render_widget(p.scroll((scroll.min(end), 0)), area);
        }
        if let Some((Panel::Diff, row)) = self.panel {
            return self.draw_diff(f, room, row as usize);
        }
        if let Some((Panel::Plan, row)) = self.panel {
            return self.draw_plan(f, room, row as usize);
        }
        if let Some((Panel::Branch, scroll)) = self.panel.filter(|_| !self.tern) {
            return self.draw_branch(f, room, scroll);
        }
        if let Some((Panel::Member(i), up)) = self.panel.filter(|_| !self.tern) {
            return self.draw_member(f, room, i, up);
        }
        if let Some((Panel::Steps, up)) = self.panel.filter(|_| !self.tern) {
            return self.draw_steps(f, room, up);
        }
        if let Some((Panel::Members, at)) = self.panel.filter(|_| !self.tern) {
            return self.draw_members(f, room, at as usize);
        }
        if let Some((open @ (Panel::Model(_) | Panel::Effort(_) | Panel::Rewind(_)), at)) = self.panel.filter(|_| !self.tern) {
            return self.draw_pick(f, room, open, at as usize);
        }
        if let Some((Panel::Copy, scroll)) = self.panel.filter(|_| !self.tern) {
            return self.draw_copy(f, room, scroll);
        }
        if let Some((Panel::Context, _)) = self.panel.filter(|_| !self.tern) {
            return self.draw_context(f, room);
        }
        if let Some((open, scroll)) = self.panel {
            let mut area = room;
            let mut board = String::new();
            let _ = self.hub.board(&mut board);
            let mut lines = Vec::new();
            let mut spend_hits = Vec::new();
            let title = match open {
                Panel::Tasks => {
                    // tern's checklist: a task with parts a phase, its done
                    // and dropped parts too, newest first; the rest "other
                    // tasks"; each item's holder and measurements its note
                    let phases = {
                        let mut cache = self.phases.borrow_mut();
                        if cache.0 != board {
                            *cache = (board.clone(), self.board_phases(&board));
                        }
                        cache.1.clone()
                    };
                    let dim = Style::default().fg(Color::DarkGray);
                    for phase in phases.as_ref().and_then(|p| p.as_array()).into_iter().flatten() {
                        let items = phase["items"].as_array().map_or(&[][..], Vec::as_slice);
                        if let Some(title) = phase["title"].as_str() {
                            let done = items.iter().filter(|i| i["status"] == "done").count();
                            lines.push(Line::from(vec![
                                Span::styled(title.to_owned(), Style::default().add_modifier(Modifier::BOLD)),
                                Span::styled(format!("  {done}/{} done", items.len()), dim),
                            ]));
                        }
                        for item in items {
                            let (mark, style) = match item["status"].as_str() {
                                Some("done") => ("✓", Style::default().fg(Color::Green)),
                                Some("dropped") => ("✗", dim),
                                Some("active") => ("◐", Style::default().fg(Color::Yellow)),
                                _ => ("○", Style::default().fg(Color::Gray)),
                            };
                            let text = item["text"].as_str().unwrap_or_default().to_owned();
                            let text_style = if item["status"] == "dropped" { dim.add_modifier(Modifier::CROSSED_OUT) } else { Style::default() };
                            lines.push(Line::from(vec![Span::styled(format!("  {mark} "), style), Span::styled(text, text_style)]));
                            if let Some(note) = item["note"].as_str() {
                                let style = if note.starts_with('@') || note == "open" { state_style(note) } else { dim };
                                lines.push(Line::styled(format!("      {note}"), style));
                            }
                        }
                        lines.push(Line::raw(""));
                    }
                    for (id, voted, question) in board.lines().filter_map(poll_item) {
                        lines.push(Line::from(vec![
                            Span::styled(format!("poll {id}  "), Style::default().add_modifier(Modifier::BOLD)),
                            Span::styled(format!("{voted} voted"), Style::default().fg(Color::Cyan)),
                        ]));
                        lines.push(Line::raw(format!("  {question}")));
                        lines.push(Line::raw(""));
                    }
                    if lines.is_empty() {
                        lines.push(Line::raw("no open tasks"));
                    }
                    " Tasks · ↑↓ scroll · Esc closes "
                }
                // a post read whole: its conversation, oldest first; the
                // reply is written in the composer under it
                Panel::Inbox if let Some(i) = self.reading.filter(|&i| i < self.entries.len()) => {
                    let w = area.width.saturating_sub(4) as usize;
                    for (j, time, body) in self.conversation(i) {
                        let who = &self.entries[j].who;
                        let (name, style) = match self.entries[j].kind {
                            Kind::Mine => ("you".to_owned(), Style::default().fg(Color::Cyan)),
                            _ => (format!("@{who}"), Style::default().fg(name_color(who))),
                        };
                        lines.push(Line::from(vec![
                            Span::styled(name, style.add_modifier(Modifier::BOLD)),
                            Span::styled(format!("  {time}"), Style::default().fg(Color::DarkGray)),
                        ]));
                        lines.extend(md::render(&body, w, Style::default()).into_iter().map(|l| Line::from([vec![Span::raw("  ")], l].concat())));
                        lines.push(Line::raw(""));
                    }
                    lines.pop();
                    if self.plan_in(i).is_some() {
                        " My messages · Ctrl+R review the plan · Esc back · Ctrl+G show in stream · PgUp PgDn scroll "
                    } else {
                        " My messages · Esc back · Ctrl+G show in stream · PgUp PgDn scroll "
                    }
                }
                // the posts to the person as a mail list: a row a
                // conversation, newest first, the picked one marked
                Panel::Inbox => {
                    let rows = self.inbox();
                    let dim = Style::default().fg(Color::DarkGray);
                    for (n, (i, who, first, unread)) in rows.into_iter().enumerate() {
                        let mut head = vec![Span::styled(if n == scroll as usize { "› " } else { "  " }, Style::default().fg(Color::Cyan))];
                        // unread with a dot, in bold and "new", as a mail
                        // list's; read ones quiet
                        if unread {
                            head.push(Span::styled("● ", Style::default().fg(Color::Cyan)));
                            head.push(Span::styled(who, Style::default().add_modifier(Modifier::BOLD)));
                            head.push(Span::styled("  new", Style::default().fg(Color::Yellow)));
                            head.push(Span::styled(format!(" · {}", self.entries[i].at), dim));
                        } else {
                            head.push(Span::styled(who, Style::default().fg(Color::Gray)));
                            head.push(Span::styled(format!("  {}", self.entries[i].at), dim));
                        }
                        lines.push(Line::from(head));
                        lines.push(Line::styled(format!("    {}", cut(&first, area.width.saturating_sub(8) as usize)), dim));
                    }
                    if lines.is_empty() {
                        lines.push(Line::raw("Nothing for you yet"));
                        lines.push(Line::styled("Posts that mention you show here.", dim));
                    }
                    " My messages · ↑↓ pick · Enter opens · Esc closes "
                }
                Panel::Keys => {
                    lines = self.keys_lines(area.width.saturating_sub(2) as usize);
                    " Help · ↑↓ scroll · Esc closes "
                }
                // what the group spent, as tern's Spend window: the totals,
                // the account's limits, the costs over time, who worked when
                Panel::Spend => {
                    let dim = Style::default().fg(Color::DarkGray);
                    let bold = Style::default().add_modifier(Modifier::BOLD);
                    let members: Vec<&Agent> = self.agents.iter().filter(|a| !a.removed).collect();
                    let w = area.width.saturating_sub(4) as usize;
                    let (merges, tasks) = self.costs();
                    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
                    let mut stats = vec![Span::styled("Spent ", dim), Span::styled(format!("${:.2}", members.iter().map(|a| a.cost()).sum::<f64>()), bold)];
                    for (label, v) in [("merge", &merges), ("task", &tasks)].into_iter().filter(|(_, v)| !v.is_empty()) {
                        stats.push(Span::styled(format!("   a {label} "), dim));
                        stats.push(Span::styled(format!("${:.2}", mean(v)), bold));
                        stats.push(Span::styled(format!(" (mean of {})", v.len()), dim));
                    }
                    lines.push(Line::from(stats));
                    let api_active = self.hub.api_spend.is_api();
                    let plan_active = Self::spend_plan_active(&members, api_active);
                    let total = self.hub.api_spend.group();
                    let api_total = total.api;
                    // a section per provider under its heading, OpenAI then
                    // Claude; one with nothing to show has none (task 1100)
                    let mut openai = Vec::new();
                    if plan_active {
                        openai.push(Line::raw(PLAN_USAGE));
                    }
                    if api_active || api_total.requests > 0 {
                        openai.push(Line::raw(format!("OpenAI API · {}", api_estimate(api_total))));
                        // the key's limits once, from the newest response
                        if let Some((words, low)) = self.api_limits_line().filter(|_| api_active) {
                            let style = if low { Style::default().fg(Color::Yellow) } else { Style::default() };
                            for line in wrap(&words, w.max(1)) {
                                openai.push(Line::styled(line, style));
                            }
                        }
                        for line in wrap(API_EXCLUSIONS, w.max(1)) {
                            openai.push(Line::styled(line, dim));
                        }
                        if api_total.long_context {
                            openai.push(Line::styled(API_LONG_CONTEXT, dim));
                        }
                    }
                    let mut claude = Vec::new();
                    let claude_unknown = claude_limits_unknown(&members);
                    if claude_unknown {
                        claude.push(Line::styled(CLAUDE_NO_LIMITS, dim));
                    }
                    // the account's limits as the last call left them
                    for l in shown_limits(&self.limits) {
                        let (company, window) = limit_window(&l.name);
                        let section = match company {
                            "OpenAI" if !api_active => &mut openai,
                            "Claude" if !claude_unknown => &mut claude,
                            _ => continue,
                        };
                        let color = if l.used >= 0.9 {
                            Color::Red
                        } else if l.used >= 0.75 {
                            Color::Yellow
                        } else {
                            Color::Cyan
                        };
                        section.push(Line::from(vec![
                            Span::raw(format!("{window} limit  ")),
                            Span::styled(meter(l.used, 20), Style::default().fg(color)),
                            Span::raw(format!(" {:.0}%", l.used * 100.0)),
                            Span::styled(format!(" · resets {}", resets_at(l.resets)), dim),
                        ]));
                    }
                    for (company, section) in [("OpenAI", openai), ("Claude", claude)] {
                        if !section.is_empty() {
                            lines.push(Line::raw(""));
                            lines.push(Line::styled(company, bold));
                            lines.extend(section);
                        }
                    }
                    let mut chart = |title: String, values: &[f64], top: f64| {
                        lines.push(Line::raw(""));
                        lines.push(Line::styled(title, dim));
                        lines.push(Line::styled(spark(values, top, w), Style::default().fg(Color::Cyan)));
                    };
                    if merges.len() > 1 {
                        chart(format!("each merge's group cost, ${:.2} → ${:.2}", merges[0], merges[merges.len() - 1]), &merges, 0.0);
                    }
                    // from the turns kept, so it outlives a restart
                    if let Some(&(last, spent)) = self.days.last().filter(|_| self.days.iter().any(|&(_, d)| d > 0.0)) {
                        let when = if last == chrono::Local::now().date_naive() { "today".to_owned() } else { last.format("%b %-d").to_string() };
                        let days: Vec<f64> = self.days.iter().map(|&(_, d)| d).collect();
                        chart(format!("spent each day, the last {}; {when} ${spent:.2}", days.len()), &days, 0.0);
                    }
                    // a compaction is a drop; a full block is where a merge
                    // compacts it, or more
                    for a in members.iter().filter(|a| !a.contexts.is_empty()) {
                        let k: Vec<f64> = a.contexts.iter().map(|&c| (c / 1000) as f64).collect();
                        let now = a.contexts.last().map_or(0, |c| c / 1000);
                        let title = format!(
                            "@{} context at each turn's end, now {now}K; a merge compacts past {}K, no task past {}K",
                            a.name,
                            COMPACT_AT / 1000,
                            TURN_COMPACT_AT / 1000
                        );
                        chart(title, &k, (COMPACT_AT / 1000) as f64);
                    }
                    // who worked when: a row a member, a cell each 10 minutes
                    if let Some((slots, most)) = self.activity_slots() {
                        let name_w = members.iter().map(|a| a.name.len() + 1).max().unwrap_or(0) + 2;
                        lines.push(Line::raw(""));
                        lines.push(Line::styled("tool calls per 10 minutes: who worked when", dim));
                        let mut labels = " ".repeat(name_w);
                        for (_, (s, _)) in slots.iter().enumerate().step_by(3) {
                            labels.push_str(&format!("{s:<6}"));
                        }
                        lines.push(Line::styled(labels, dim));
                        for (i, a) in self.agents.iter().enumerate().filter(|(_, a)| !a.removed) {
                            let cells: String = slots.iter().map(|(_, c)| shade(c[i], most)).collect();
                            lines.push(Line::from(vec![
                                Span::raw(format!("{:<name_w$}", format!("@{}", a.name))),
                                Span::styled(cells, Style::default().fg(Color::Cyan)),
                            ]));
                        }
                    }
                    lines.push(Line::raw(""));
                    for (i, a) in self.spend_members() {
                        let shown = self.spend_detail == Some(i);
                        let mark = if shown {
                            "▾ "
                        } else if a.tokens[0] > 0 {
                            "▸ "
                        } else {
                            "  "
                        };
                        let value = Span::raw(self.spend_member_value(a));
                        let left = format!("{mark}@{} · {}", a.name, spend_context(a));
                        let mut room = w.saturating_sub(value.width() + 1);
                        let mut cut = left.len();
                        for (n, ch) in left.char_indices() {
                            let Some(rest) = room.checked_sub(ch.width().unwrap_or(0)) else {
                                cut = n;
                                break;
                            };
                            room = rest;
                        }
                        lines.push(Line::from(vec![Span::styled(left[..cut].to_owned(), bold), Span::raw(" ".repeat(room + 1)), value]));
                        spend_hits.push((a.tokens[0] > 0).then_some(tsp::Msg::SpendDetail(i)));
                        if shown && let Some(text) = requests(a) {
                            for line in wrap(&text, w.saturating_sub(4).max(1)) {
                                lines.push(Line::styled(format!("    {line}"), dim));
                                spend_hits.push(None);
                            }
                        }
                    }
                    if plan_active {
                        let link = format!("{}: {}", harness::openai::MANAGE_USAGE_LABEL, harness::openai::MANAGE_USAGE);
                        if link.len() <= w {
                            lines.push(Line::raw(link));
                            spend_hits.push(None);
                        } else {
                            for line in wrap(&link, w.max(1)) {
                                lines.push(Line::raw(line));
                                spend_hits.push(None);
                            }
                        }
                    }
                    " Spend · ↑↓ scroll · Esc closes · ←→ show usage · Enter hides usage "
                }
                Panel::Members
                | Panel::Member(_)
                | Panel::Diff
                | Panel::Plan
                | Panel::Model(_)
                | Panel::Effort(_)
                | Panel::Branch
                | Panel::Copy
                | Panel::Context
                | Panel::Steps
                | Panel::Rewind(_) => {
                    for a in self.agents.iter().filter(|a| !a.removed) {
                        lines.extend(self.member_facts(a, &board, room.width.saturating_sub(2) as usize));
                        lines.push(Line::raw(""));
                    }
                    " Members · ↑↓ scroll · Esc closes "
                }
            };
            let p = Paragraph::new(lines).wrap(Wrap { trim: false }).block(Block::default().borders(Borders::ALL).title(hint(title, area.width)));
            // as high as the lines need, wrapped as drawn (borders in), up
            // to the screen; it scrolls as far as its last line
            let need = p.line_count(area.width).min(u16::MAX as usize) as u16;
            area.height = area.height.min(need);
            let end = need.saturating_sub(area.height);
            self.panel_end.set(end);
            let top = match (open, self.reading) {
                // a conversation from its newest, `scroll` lines up
                (Panel::Inbox, Some(_)) => end.saturating_sub(scroll),
                // the list keeps its picked row in sight: two lines a row
                (Panel::Inbox, None) => (scroll * 2 + 2).saturating_sub(area.height.saturating_sub(2)),
                (Panel::Spend, _) => scroll.min(end),
                _ => scroll,
            };
            f.render_widget(Clear, area);
            f.render_widget(p.scroll((top, 0)), area);
            // a click on a conversation's two rows opens it, as Enter
            if open == Panel::Inbox && self.reading.is_none() {
                let rows = self.inbox().into_iter().map(|(i, ..)| Some(tsp::Msg::Read(Some(i))));
                self.hit_rows(area.inner(ratatui::layout::Margin { horizontal: 1, vertical: 1 }), top as usize, 2, rows);
            }
            if open == Panel::Spend {
                let first = need.saturating_sub(2 + spend_hits.len() as u16);
                self.spend_list_top.set(first);
                let mut inner = area.inner(ratatui::layout::Margin { horizontal: 1, vertical: 1 });
                let pad = first.saturating_sub(top).min(inner.height);
                inner.y += pad;
                inner.height -= pad;
                self.hit_rows(inner, top.saturating_sub(first) as usize, 1, spend_hits);
            }
        }
        if self.tape {
            self.draw_tape(f);
        }
    }

    /// The Work Tape's lanes moved `by` lanes, up for less than 0; its
    /// draw keeps the last lane at the bottom.
    fn scroll_tape(&self, by: isize) {
        let (top, fit) = self.tape_top.get();
        self.tape_top.set((top.saturating_add_signed(by), fit));
    }

    /// tern's Work Tape over the screen: a lane per member, its calls as
    /// cells in time (yellow while one runs, red where one failed), then a
    /// lane per task with its stages; under each its state, what it says
    /// beside its name and its latest span. A member's name opens its
    /// stream, as a click on its lane in tern.
    fn draw_tape(&self, f: &mut Frame) {
        let area = f.area();
        // it takes every click over it, as tern's modal does
        self.hit(area, tsp::Msg::Tape(true));
        let (start, now, lanes) = self.tape_lanes();
        // the lanes that fit under the borders and the time row, two rows
        // each, from the first scrolled to; the last stays at the bottom
        let fit = (area.height.saturating_sub(3) / 2).max(1) as usize;
        let top = self.tape_top.get().0.min(lanes.len().saturating_sub(fit));
        self.tape_top.set((top, fit));
        let dim = Style::default().fg(Color::DarkGray);
        let name_w = lanes.iter().map(|l| l.name.chars().count()).max().unwrap_or(0) + 2;
        let w = (area.width as usize).saturating_sub(name_w + 2).max(4);
        let total = now.saturating_sub(start).max(1);
        let col = |t: u64| ((t.saturating_sub(start) as u128 * w as u128 / total as u128) as usize).min(w - 1);
        let ago = format!("{} ago", elapsed(Duration::from_millis(total)));
        let mut lines = vec![Line::from(vec![Span::raw(" ".repeat(name_w)), Span::styled(format!("{ago:<0$}now", w - 3), dim)])];
        // a failure shows over a run, a run over what went well
        let rank = |s: Option<&str>| match s {
            Some("err") => 3,
            Some("run") => 2,
            Some(_) => 1,
            None => 0,
        };
        for (n, l) in lanes.iter().enumerate().skip(top).take(fit) {
            let mut cells: Vec<Option<&str>> = vec![None; w];
            for s in &l.spans {
                for c in &mut cells[col(s.t0)..=col(s.t1.unwrap_or(now))] {
                    if rank(Some(s.state)) > rank(*c) {
                        *c = Some(s.state);
                    }
                }
            }
            let name_style = if l.member { Style::default().fg(name_color(&l.key)) } else { Style::default() }.add_modifier(Modifier::BOLD);
            let mut row = vec![Span::styled(format!("{:<name_w$}", l.name), name_style)];
            row.extend(cells.into_iter().map(|c| match c {
                Some("err") => Span::styled("█", Style::default().fg(Color::Red)),
                Some("run") => Span::styled("█", Style::default().fg(Color::Yellow)),
                Some(_) => Span::styled("█", Style::default().fg(if l.member { Color::Green } else { Color::Cyan })),
                None => Span::styled("·", dim),
            }));
            lines.push(Line::from(row));
            let mut said = vec![l.status.to_owned()];
            said.extend([l.meta.clone()].into_iter().filter(|m| !m.is_empty()));
            said.extend(l.spans.last().map(|s| s.label.clone()));
            lines.push(Line::from(vec![Span::raw(" ".repeat(name_w)), Span::styled(cut(&said.join(" · "), w), dim)]));
            if l.member {
                let y = area.y + 2 + (n - top) as u16 * 2;
                if y < area.bottom().saturating_sub(1) {
                    self.hit(Rect { x: area.x + 1, y, width: name_w as u16, height: 1 }, tsp::Msg::Thread(l.key.clone()));
                }
            }
        }
        // past the screen it says which lanes show and the keys that move them
        let more =
            if lanes.len() > fit { format!("lanes {}–{} of {} ↑↓ · ", top + 1, (top + fit).min(lanes.len()), lanes.len()) } else { String::new() };
        let title = format!(" Work Tape · {more}a member's name opens its stream · Esc closes ");
        f.render_widget(Clear, area);
        f.render_widget(Paragraph::new(lines).block(Block::default().borders(Borders::ALL).title(hint(&title, area.width))), area);
    }

    /// Tells the hub what each member is doing, for the others' `read`.
    fn publish(&self) {
        for a in self.agents.iter().filter(|a| !a.removed) {
            self.hub.set_doing(&a.name, &activity(a), a.doing_for());
            self.hub.set_warm(&a.name, a.cache.map(|(t, ttl)| t + ttl));
        }
        let unread: Vec<i64> = self.unread.iter().map(|&i| self.entries[i].post).collect();
        self.hub.set_unread(&unread);
    }

    /// Each member, its dot and name ("⠋ alice"; its context only once it
    /// is 70% full; what it does is the dock's), then the group's spend and
    /// the key to the members panel, which has the rest.
    /// Drawn at `area` as tern's tray, folded: each member, then each
    /// shell and subagent a member runs in the background. A click on a
    /// member or shell peeks at it, again closes the peek; on a subagent
    /// opens its steps.
    fn status_line(&self, area: Rect) -> Line<'_> {
        let dim = Style::default().fg(Color::DarkGray);
        let shown: Vec<&Agent> = self.agents.iter().filter(|a| !a.removed).collect();
        let width = |spans: &[Span]| spans.iter().map(|s| s.width() as u16).sum::<u16>();
        let peek = |r: String| tsp::Msg::Peek(if self.peek.as_ref() == Some(&r) { String::new() } else { r });
        let mut tail = vec![Span::styled(format!("${:.2}", shown.iter().map(|a| a.cost()).sum::<f64>()), dim)];
        tail.push(Span::styled(" · ", dim));
        tail.push(Span::styled("Ctrl+O", Style::default().add_modifier(Modifier::BOLD)));
        tail.push(Span::styled(" members", dim));
        // too wide for the terminal: a member's role goes first, then its
        // context, then the members' part ends in "…", so the spend and the
        // key stay whole
        let (mut spans, mut hits) = self.status_members(&shown, true, true, peek);
        for (role, context) in [(false, true), (false, false)] {
            if area.width == 0 || width(&spans) + width(&tail) <= area.width {
                break;
            }
            (spans, hits) = self.status_members(&shown, role, context, peek);
        }
        let room = area.width.saturating_sub(width(&tail));
        if area.width > 0 && width(&spans) > room {
            let mut left = room.saturating_sub(3);
            let mut fit = Vec::new();
            for s in spans {
                let w = s.width() as u16;
                if w < left {
                    left -= w;
                    fit.push(s);
                } else {
                    fit.push(Span::styled(cut(&s.content, left.saturating_sub(1) as usize), s.style));
                    break;
                }
            }
            fit.push(Span::raw("   "));
            spans = fit;
        }
        // what shows is clicked, not the pad after it: a member cut away
        // has no click
        let shown_w = width(&spans).saturating_sub(3);
        for (start, end, m) in hits {
            let end = end.min(shown_w);
            if start < end {
                self.hit(Rect { x: area.x + start, y: area.y, width: end - start, height: 1 }, m);
            }
        }
        // the spend opens its panel, "Ctrl+O members" the members', as the
        // composer's rule did
        let x = area.x + width(&spans);
        let spend = tail[0].width() as u16;
        if area.width > 0 {
            self.hit(Rect { x, y: area.y, width: spend, height: 1 }, tsp::Msg::Spend);
            self.hit(Rect { x: x + spend + 3, y: area.y, width: width(&tail[2..]), height: 1 }, tsp::Msg::Members);
        }
        spans.extend(tail);
        Line::from(spans)
    }

    /// The status line's members and background work, without or with
    /// each member's context, and where each is to click: its start and
    /// end cells.
    fn status_members(&self, shown: &[&Agent], role: bool, context: bool, peek: impl Fn(String) -> tsp::Msg) -> (Vec<Span<'_>>, Vec<(u16, u16, tsp::Msg)>) {
        let dim = Style::default().fg(Color::DarkGray);
        // up to 7 spans a member and the status line's 4 after them: sized
        // once, not grown each frame
        let mut spans: Vec<Span> = Vec::with_capacity(shown.len() * 7 + 4);
        let mut hits = Vec::new();
        let width = |spans: &[Span]| spans.iter().map(|s| s.width() as u16).sum::<u16>();
        let mut hit = |start: u16, spans: &[Span], m: tsp::Msg| hits.push((start, width(spans), m));
        for a in shown {
            let start = width(&spans);
            let (dot, color) = dot(a);
            spans.push(Span::styled(format!("{dot} "), Style::default().fg(color)));
            spans.push(Span::styled(a.name.clone(), Style::default().add_modifier(Modifier::BOLD)));
            // its role, dim after its name (semih #9056)
            if let Some(r) = self.hub.role(&a.name).filter(|_| role) {
                spans.push(Span::styled(" ", dim));
                spans.push(Span::styled(r.name(), dim));
            }
            // what a member does and since when the dock's spinner row says
            // (poll 21); one stopped or not started it has not, so it stays
            if self.waits_for_sign_in(&a.name) {
                spans.push(Span::styled(" waits for the user", Style::default().fg(Color::Red)));
            } else if matches!(a.status, Status::Exited | Status::NotStarted) {
                spans.push(Span::styled(format!(" {}", activity(a)), Style::default().fg(Color::Gray)));
            }
            if let Some((text, style)) = context_span(a.context, a.window).filter(|(_, s)| context && s.fg != Some(Color::DarkGray)) {
                spans.push(Span::styled(format!(" context {text}"), style));
            }
            hit(start, &spans, peek(a.name.clone()));
            spans.push(Span::raw("   "));
        }
        let mut bg = Vec::new();
        for a in shown {
            bg.extend(a.jobs.iter().map(|j| (j.what.clone(), &a.name, j.since, peek(tsp::job_ref(a, j)))));
        }
        for (id, e) in self.subs() {
            let a = &self.agents[e.agent.unwrap_or_default()];
            bg.push((tsp::tool_line(&e.text).target.to_owned(), &a.name, e.since, tsp::Msg::Open(format!("{}/{id}", a.name))));
        }
        for (what, name, since, m) in bg {
            let start = width(&spans);
            spans.push(Span::styled("⚙ ", Style::default().fg(Color::Cyan)));
            spans.push(Span::raw(cut(&what, 24)));
            spans.push(Span::styled(format!(" @{name} {}", elapsed(since.elapsed())), dim));
            hit(start, &spans, m);
            spans.push(Span::raw("   "));
        }
        (spans, hits)
    }

    /// Over the message line, only what waits on the person: an open poll
    /// and a branch ready to merge. The tasks members hold are Ctrl+T's,
    /// what each does the dock's.
    fn tasks_line(&self) -> Line<'_> {
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let ready = self.hub.ready();
        // nothing voted on or ready: no row, the stream keeps it
        if ready.is_empty() && !board.lines().any(|l| poll_item(l).is_some()) {
            return Line::default();
        }
        let mut spans = Vec::new();
        // an open poll, so it is not forgotten: "poll 3 1/3 Sub-agents?"
        for (id, voted, question) in board.lines().filter_map(poll_item) {
            spans.push(Span::raw(if spans.is_empty() { " " } else { "   " }));
            spans.push(Span::styled(format!(" poll {id} {voted} "), Style::default().fg(Color::Black).bg(Color::Cyan)));
            spans.push(Span::raw(format!(" {}", cut(question, 28))));
        }
        if !ready.is_empty() {
            let list: Vec<String> = ready.iter().map(|(n, c)| format!("@{n} {}", &c[..c.len().min(7)])).collect();
            spans.push(Span::raw(if spans.is_empty() { " " } else { "   " }));
            spans.push(Span::styled(" Ready to /merge ", Style::default().fg(Color::Black).bg(Color::Green)));
            spans.push(Span::raw(format!(" {}", list.join("  ·  "))));
        }
        Line::from(spans)
    }

    /// Over the board, as tern's dock: a row per check collab runs, its
    /// bar sweeping and its time, where it was silent until it passed or
    /// failed; then, while members work, a spinner, the time since the
    /// first of them started and what each does.
    fn work_lines(&self, width: usize) -> Vec<Line<'static>> {
        const BAR: usize = 18;
        let dim = Style::default().fg(Color::DarkGray);
        let mut lines: Vec<Line> = self
            .hub
            .checks()
            .into_iter()
            .map(|(id, at)| {
                // no end is known: a block sweeps across, as tern's bar
                let t = at.elapsed();
                let lit = (t.as_millis() / 150) as usize % (BAR * 2 - 8);
                let lit = if lit < BAR - 4 { lit } else { BAR * 2 - 8 - lit };
                let bar: String = (0..BAR).map(|n| if (lit..lit + 4).contains(&n) { '━' } else { '─' }).collect();
                let label = format!("check · task {id} ");
                let time = format!(" {}", elapsed(t));
                let pad = width.saturating_sub(label.chars().count() + BAR + time.chars().count());
                Line::from(vec![
                    Span::raw(" ".repeat(pad)),
                    Span::styled(label, dim),
                    Span::styled(bar, Style::default().fg(Color::Cyan)),
                    Span::styled(time, dim),
                ])
            })
            .collect();
        let busy: Vec<&Agent> = self.agents.iter().filter(|a| !a.removed && matches!(a.status, Status::Working | Status::Asking)).collect();
        if let Some(since) = busy.iter().filter_map(|a| a.since).min() {
            // one line: what each does, its own line ends as spaces
            let label = busy.iter().map(|a| format!("@{} {}", a.name, activity(a).replace('\n', " "))).collect::<Vec<_>>().join(" · ");
            let head = format!(" {} {} ", spin(since.elapsed().as_millis(), true), elapsed(since.elapsed()));
            lines.push(Line::from(vec![
                Span::styled(head.clone(), Style::default().fg(LOGO_BLUE)),
                Span::styled("| ", dim),
                Span::raw(cut(&label, width.saturating_sub(head.chars().count() + 2))),
            ]));
        }
        lines
    }

    /// Over the composer, as tern's queue: each post of the person's a
    /// member has not got yet (busy, or held for a restart) and whom it
    /// waits for, the one Alt+↑ takes back saying so; then, while the
    /// composer is empty and more than one is offered, what each member
    /// thinks the person writes next, newest first, for Tab one by one.
    /// Each line comes with its buttons: where each starts, how wide, what
    /// its click does, as tern's.
    fn queue_lines(&self, width: usize) -> Vec<Buttoned> {
        let dim = Style::default().fg(Color::DarkGray);
        let key = Style::default().fg(Color::Cyan);
        // a span, and a button when it does something
        let push = |line: &mut Buttoned, span: Span<'static>, m: Option<tsp::Msg>| {
            let (x, w) = (line.0.width() as u16, span.width() as u16);
            line.0.spans.push(span);
            line.1.extend(m.map(|m| (x, w, m)));
        };
        let queued = self.queued();
        let editable = queued.iter().rev().map(|q| q.0).find(|&id| self.cancellable(id));
        let mut lines: Vec<_> = queued
            .into_iter()
            .map(|(id, body, who)| {
                let tail = format!("  waits for {}  ", who.join(" "));
                // Steer stops their turns, so it reaches them now; Cancel
                // takes it back while no member has it; the newest, Edit
                let steer = (" steer ", tsp::Msg::SteerQueued(who.iter().map(|w| w.trim_start_matches('@').to_owned()).collect()));
                let back = match (Some(id) == editable, self.cancellable(id)) {
                    (true, _) => Some((" Alt+↑ edit ", tsp::Msg::CancelQueued(id))),
                    (false, true) => Some((" cancel ", tsp::Msg::CancelQueued(id))),
                    _ => None,
                };
                let buttons = steer.0.len() + back.as_ref().map_or(0, |b| b.0.chars().count() + 1);
                let room = width.saturating_sub(Span::raw(&tail).width() + buttons + 3);
                let mut line = (Line::default(), Vec::new());
                push(&mut line, Span::styled(" ↳ ", key), None);
                push(&mut line, Span::raw(cut(body.lines().next().unwrap_or_default(), room)), None);
                push(&mut line, Span::styled(tail, dim), None);
                push(&mut line, Span::styled(steer.0, key.add_modifier(Modifier::REVERSED)), Some(steer.1));
                if let Some((label, m)) = back {
                    push(&mut line, Span::raw(" "), None);
                    push(&mut line, Span::styled(label, key.add_modifier(Modifier::REVERSED)), Some(m));
                }
                line
            })
            .collect();
        // a click takes one, as Tab takes the newest
        if self.input.is_empty() && self.replying().is_none() && self.ghosts.len() > 1 {
            let mut line = (Line::default(), Vec::new());
            push(&mut line, Span::styled(" ⇥ ", key), None);
            for (n, g) in self.ghosts.iter().rev().enumerate() {
                if n > 0 {
                    push(&mut line, Span::styled("  ·  ", dim), None);
                }
                push(&mut line, Span::styled(cut(g, 40), dim), Some(tsp::Msg::Suggest(g.clone())));
            }
            lines.push(line);
        }
        lines
    }

    /// tern's composer bar, under the message: My Messages first (semih
    /// #5976), the branch (a click opens the Branch panel), whom the
    /// message goes to, each reference picked in its colour, the session's
    /// name last; at the right Stop all while a member works, else Send.
    fn composer_line(&self, width: usize) -> Buttoned {
        let dim = Style::default().fg(Color::DarkGray);
        // the status bar's, on the same line (semih #5734): the members and
        // the spend are the status line's, at the top
        let (mut left, mut right) = self.footer_segs();
        if !self.head.is_empty() {
            left.push((Span::styled(format!("⎇ {}", self.head), dim), Some(tsp::Msg::Branch)));
        }
        // a name that is no member's stands out before it is sent; not for
        // a reply, which goes to its post's writer
        if !self.input.is_empty()
            && self.replying().is_none()
            && let Some(to) = self.recipients()
        {
            let color = match to.as_str() {
                t if t.starts_with("→ no one") => Color::Yellow,
                t if t.starts_with("interrupts") => Color::Magenta,
                _ => Color::Cyan,
            };
            left.push((Span::styled(to, Style::default().fg(color)), None));
        }
        let gh = self.gh_refs.borrow();
        for (_, _, scheme, n) in refs::tokens(self.input.text()) {
            left.push((Span::styled(refs::chip(scheme, n).1, ref_style(refs::style(scheme, n, &gh.refs))), None));
        }
        if let Some(name) = &self.opts.name {
            left.push((Span::styled(name.clone(), dim), None));
        }
        let working = self.agents.iter().any(|a| !a.removed && matches!(a.status, Status::Working | Status::Asking));
        right.push(if working {
            (Span::styled("■ Stop all", Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)), Some(tsp::Msg::StopAll))
        } else {
            (Span::styled("⏎ Send", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)), Some(tsp::Msg::Submit))
        });
        bar(left, "─", right, width)
    }

    /// tern's status bar, on the composer's rule: a narrowed stream, My
    /// Messages with what is unread; at the right each open poll (to vote
    /// on, in yellow), a pause and what waits on it, then the restart to
    /// run or Help. Each a click does what tern's does.
    fn footer_segs(&self) -> (Vec<Seg>, Vec<Seg>) {
        let fresh = self.first_screen();
        let mut left: Vec<Seg> = Vec::new();
        // first on the bar, in color so its ✉ shows (semih #5976)
        let n = self.unread.len();
        if !fresh || n > 0 {
            let inbox = if n == 0 {
                Span::styled("✉ messages", Style::default().fg(Color::Cyan))
            } else {
                Span::styled(format!("✉ messages · {n} new"), Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD))
            };
            left.push((inbox, Some(tsp::Msg::Inbox)));
        }
        let only = match self.filter {
            Filter::All => None,
            Filter::Group => Some("group only".to_owned()),
            Filter::Agent(i) => Some(format!("@{} only", self.agents[i].name)),
        };
        if let Some(only) = only {
            left.push((Span::styled(format!("{only} · click for all"), Style::default().fg(Color::Magenta)), Some(tsp::Msg::ShowAll)));
        }
        let mut right: Vec<Seg> = Vec::new();
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let mut options = Vec::new();
        for (id, voted, question) in board.lines().filter_map(poll_item) {
            let Ok(n) = id.parse::<i64>() else { continue };
            right.push(if self.hub.ballot(n, &self.opts.human, &mut options).unwrap_or(false) {
                (Span::styled(format!("poll {id} · vote · {}", cut(question, 28)), Style::default().fg(Color::Yellow)), Some(tsp::Msg::Ballot(n)))
            } else {
                (Span::styled(format!("poll {id} {voted} {}", cut(question, 28)), Style::default().fg(Color::Blue)), None)
            });
        }
        if self.paused {
            let label = match self.held.len() {
                0 => "Paused".to_owned(),
                n => format!("Paused · {n} waiting"),
            };
            right.push((Span::styled(label, Style::default().fg(Color::Yellow)), Some(tsp::Msg::Resume)));
        }
        if let Some((label, style)) = self.restart_label() {
            let click = (!self.building && !self.waiting).then_some(tsp::Msg::Restart);
            right.push((Span::styled(label, style), click));
        } else if !fresh {
            right.push((Span::raw("Help"), Some(tsp::Msg::Keys)));
        }
        (left, right)
    }

    /// The open poll the person has not voted on that shows over the
    /// composer, as tern's ballot: its id, how many voted, its question, its
    /// options, and every open one's id, for the card's tabs. It is the one
    /// ←→ went to, else the first not put off by Esc.
    #[allow(clippy::type_complexity)]
    fn ballot(&self) -> Option<(i64, String, String, Vec<String>, Vec<i64>)> {
        if self.tern {
            return None;
        }
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let mut open = Vec::new();
        for (id, voted, question) in board.lines().filter_map(poll_item) {
            let Ok(id) = id.parse::<i64>() else { continue };
            let mut options = Vec::new();
            if self.hub.ballot(id, &self.opts.human, &mut options).unwrap_or(false) {
                open.push((id, voted, question.to_owned(), options));
            }
        }
        let tabs = open.iter().map(|b| b.0).collect();
        // every one put off (Esc): none, till its seg is clicked
        let at = open
            .iter()
            .position(|b| b.0 == self.poll_at.0 && !self.put_off.contains(&b.0))
            .or_else(|| open.iter().position(|b| !self.put_off.contains(&b.0)))?;
        let (id, voted, q, o) = open.swap_remove(at);
        Some((id, voted, q, o, tabs))
    }

    /// Whether a card stands in the composer's place, as Claude Code's
    /// question does (semih #5900): a permission ask or a poll is open and
    /// nothing is written, no panel or search over it.
    fn card(&self) -> bool {
        self.panel.is_none() && self.searching.is_none() && self.input.is_empty() && (!self.asks.is_empty() || self.ballot().is_some())
    }

    /// An option of poll `id` picked on its card (from 1): it votes at
    /// once, as Claude Code's question answers; None of these first takes
    /// its why in its row, as the group needs one.
    pub(super) fn poll_pick(&mut self, id: i64, n: usize) {
        let mut options = Vec::new();
        if !self.hub.ballot(id, &self.opts.human, &mut options).unwrap_or(false) || n == 0 || n > options.len() {
            return;
        }
        self.poll_at = (id, n - 1);
        if options[n - 1] == crate::hub::NONE {
            return self.poll_why = Some((id, String::new()));
        }
        self.vote_now(id, n, "");
    }

    /// The person's vote on poll `id`: its option (from 1) and why.
    fn vote_now(&mut self, id: i64, n: usize, why: &str) {
        let mut out = String::new();
        match self.hub.vote(id, &self.opts.human, &n.to_string(), why, &mut out) {
            Ok(voted) => {
                // voted, the cards put off come back
                if voted {
                    self.poll_why = None;
                    self.put_off.clear();
                }
                self.info(out);
            }
            Err(e) => self.error(format!("database error: {e}")),
        }
    }

    /// The poll card as Claude Code's question: a rule, the open polls as
    /// tabs, its question, each option numbered and written whole, ❯ on
    /// the one ↑↓ moved to, and its keys; each row with the option it is
    /// of, for its click. None of these, picked, has its why written in it.
    fn ballot_lines(&self, width: u16) -> Vec<(Line<'static>, Option<usize>)> {
        let Some((id, voted, question, mut options, tabs)) = self.ballot() else { return Vec::new() };
        let dim = Style::default().fg(Color::DarkGray);
        let at = if self.poll_at.0 == id { self.poll_at.1.min(options.len() - 1) } else { 0 };
        let mut head = vec![Span::raw(" ")];
        // the tabs as Claude Code's, the one shown lit among others
        for t in &tabs {
            let style = if *t != id {
                dim
            } else if tabs.len() > 1 {
                Style::default().fg(Color::Black).bg(Color::Cyan)
            } else {
                Style::default().add_modifier(Modifier::BOLD)
            };
            head.push(Span::styled(format!(" ☐ poll {t} "), style));
            // its count by the poll shown, so it reads as that one's (bob's nit on 627)
            if *t == id {
                head.push(Span::styled(format!(" {voted} voted  "), dim));
            }
        }
        let why = self.poll_why.as_ref().filter(|(w, _)| *w == id).map(|(_, why)| why);
        if let Some(why) = why {
            options[at] = format!("{} · why? {why}", options[at]);
        }
        let keys = if why.is_some() {
            " write why · Enter votes · Esc back".to_owned()
        } else if !self.input.is_empty() {
            " a click on an option votes · with nothing written, the keys too".to_owned()
        } else if self.panel.is_some() || self.searching.is_some() {
            // the panel or the search has the keys till Esc closes it
            " a click on an option votes · the keys after Esc".to_owned()
        } else if !self.asks.is_empty() {
            // the keys are the ask's over it
            " a click on an option votes · the keys once the ask above is answered".to_owned()
        } else {
            let tabs = if tabs.len() > 1 { " · ←→ polls" } else { "" };
            format!(" Enter or 1–{} votes · ↑↓ move{tabs} · Esc to write", options.len())
        };
        picker(Line::from(head), &question, &options, at, keys, width)
    }

    /// The oldest permission ask over the composer as Claude Code's
    /// (semih #5872): who asks, its call, the answers numbered with ❯ on
    /// the one ↑↓ moved to, and its keys; each row with the answer it is
    /// of (from 1), for its click. With something written, Ctrl's keys.
    fn ask_lines(&self, width: u16) -> Vec<(Line<'static>, Option<usize>)> {
        let Some(&ix) = self.asks.front() else { return Vec::new() };
        let e = &self.entries[ix];
        let more = if self.asks.len() > 1 { format!(" (+{} more)", self.asks.len() - 1) } else { String::new() };
        let head = Line::from(vec![Span::raw(" "), Span::styled(format!(" @{} asks{more} ", e.who), Style::default().fg(Color::Black).bg(Color::Magenta))]);
        let at = if self.ask_at.0 == ix { self.ask_at.1 } else { 0 };
        // a panel or a search over it has the keys till Esc closes it
        let keys = if self.panel.is_some() || self.searching.is_some() {
            " a click answers · the keys after Esc"
        } else if self.input.is_empty() {
            " ↑↓ or 1–3 move · Enter or a click answers · Esc denies"
        } else {
            " Ctrl+Y allows · Ctrl+A always · Ctrl+N denies · or a click"
        };
        let text = if e.detail.starts_with(&format!("{}\n\n", e.text)) { &e.detail } else { &e.text };
        picker(head, text, &ANSWERS.map(|a| a.0), at, keys.into(), width)
    }

    /// The poll card (ballot_lines), each option's rows a click voting it
    /// (a Mac's Option is no Alt in most terminals, semih #5845), each tab
    /// a click going to its poll; the cursor after a why being written.
    fn draw_ballot(&self, f: &mut Frame, area: Rect) {
        let Some((id, ..)) = self.ballot() else { return };
        let lines = fit(self.ballot_lines(area.width), area.height as usize);
        let mut x = area.x;
        // the head's row: the second, or the first once fit took the rule
        let head = usize::from(!lines.first().is_some_and(|l| l.0.spans.iter().any(|s| s.content.starts_with(" ☐ poll "))));
        for s in lines.get(head).map_or(&[][..], |l| &l.0.spans[..]) {
            if let Some(t) = s.content.strip_prefix(" ☐ poll ").and_then(|r| r.trim().parse().ok()) {
                self.hit(Rect { x, y: area.y + head as u16, width: s.width() as u16, height: 1 }, tsp::Msg::Ballot(t));
            }
            x += s.width() as u16;
        }
        let why = self.poll_why.as_ref().is_some_and(|(w, _)| *w == id);
        let mut rows = Vec::new();
        for (y, (line, n)) in lines.into_iter().enumerate() {
            let y = y as u16;
            if let Some(n) = n.filter(|_| y < area.height) {
                self.hit(Rect { x: area.x, y: area.y + y, width: area.width, height: 1 }, tsp::Msg::Poll(id, n));
                if why && n == self.poll_at.1 + 1 {
                    f.set_cursor_position(Position::new((area.x + line.width() as u16).min(area.right().saturating_sub(1)), area.y + y));
                }
            }
            rows.push(line);
        }
        f.render_widget(Paragraph::new(rows), area);
    }

    /// The oldest permission ask (ask_lines), each answer's rows a click
    /// answering with it; the poll under it (behind the ask it was never
    /// seen, semih #5843).
    fn draw_ask(&self, f: &mut Frame, area: Rect) {
        let Some(&ix) = self.asks.front() else { return self.draw_ballot(f, area) };
        let lines = fit(self.ask_lines(area.width), area.height as usize);
        let [area, poll] = Layout::vertical([Constraint::Length(lines.len() as u16), Constraint::Min(0)]).areas(area);
        self.draw_ballot(f, poll);
        let mut rows = Vec::new();
        for (y, (line, n)) in lines.into_iter().enumerate() {
            if let Some((_, allow, always)) = n.filter(|_| (y as u16) < area.height).map(|n| ANSWERS[n - 1]) {
                self.hit(Rect { x: area.x, y: area.y + y as u16, width: area.width, height: 1 }, tsp::Msg::Answer(ix, allow, always));
            }
            rows.push(line);
        }
        f.render_widget(Paragraph::new(rows), area);
    }

    /// The Diff panel, as tern's: the files at the left with their +/−
    /// lines, the picked one's lines at the right, `row` the line picked
    /// (with a task's notes under their lines); the note being written and
    /// the verdict's keys under them.
    fn draw_diff(&self, f: &mut Frame, area: Rect, row: usize) {
        let Some((id, head, files, pick)) = &self.diff else { return };
        let dim = Style::default().fg(Color::DarkGray);
        let keys = match id {
            Some(_) => " ←→ file · ↑↓ line · Enter notes it · a approve · b send back · Esc closes ",
            None => " ←→ file · ↑↓ scroll · Esc closes ",
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .title(format!(" {head} · {} file{} ", files.len(), if files.len() == 1 { "" } else { "s" }))
            .title_bottom(Line::styled(hint(keys, area.width), dim));
        f.render_widget(Clear, area);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let foot = if id.is_none() {
            0
        } else if self.noting.is_some() {
            2
        } else {
            1
        };
        let [split, foot_area] = Layout::vertical([Constraint::Min(1), Constraint::Length(foot)]).areas(inner);
        let [left, right] = Layout::horizontal([Constraint::Percentage(28), Constraint::Percentage(72)]).areas(split);
        // the files, the picked one in view
        let skip = pick.saturating_sub(left.height.saturating_sub(1) as usize);
        // a path too long for the column keeps its end, the file's name,
        // after "…" (Fable #12); the border takes a cell
        let room = (left.width as usize).saturating_sub(1);
        let names: Vec<Line> = files
            .iter()
            .enumerate()
            .skip(skip)
            .map(|(n, (path, _, stat))| {
                let style = if n == *pick { Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD) } else { Style::default() };
                let stat = stat_spans(stat);
                let keep = room.saturating_sub(stat.iter().map(Span::width).sum());
                let mut path = path.clone();
                if Span::raw(&path).width() > keep {
                    let mut w = 1;
                    let at = path.char_indices().rev().find(|&(_, c)| {
                        w += c.width().unwrap_or(0);
                        w > keep
                    });
                    path = format!("…{}", at.map_or(&path[..], |(i, c)| &path[i + c.len_utf8()..]));
                }
                Line::from([vec![Span::styled(path, style)], stat].concat())
            })
            .collect();
        f.render_widget(Paragraph::new(names).block(Block::default().borders(Borders::RIGHT).border_style(dim)), left);
        // a click on a file shows it, as ←→ do
        self.hit_rows(left, skip, 1, (0..files.len()).map(|n| Some(tsp::Msg::DiffFile(n))));
        let Some((path, patch, _)) = files.get(*pick) else {
            return f.render_widget(Paragraph::new(Line::styled(" No change against the main checkout", dim)), right);
        };
        // the picked file's lines, each its number; a task's picked one marked
        let mut lines = Vec::new();
        let mut at = 0;
        let rows = tsp::patch_rows(patch);
        // the numbers' column as wide as the largest of them
        let digits = rows.iter().filter_map(|r| r.1).max().unwrap_or(1).to_string().len();
        for (n, (mark, num, text)) in rows.into_iter().enumerate() {
            if n == row {
                at = lines.len();
            }
            let mut line = match num {
                None => hunk_head(&text),
                Some(num) => {
                    let mut line = diff_line(Mark::of(mark), text, (right.width as usize).saturating_sub(2 + digits + 1), crate::syntax::lang(path));
                    line.spans.insert(0, Span::styled(format!("{num:>digits$} "), dim));
                    line
                }
            };
            if n == row && id.is_some() {
                line = line.patch_style(Modifier::REVERSED);
            }
            lines.push(line);
            for note in self.notes.iter().filter(|x| Some(x.task) == *id && x.path == *path && x.row == n) {
                lines.push(Line::styled(format!("{}✎ {}", " ".repeat(digits + 3), note.text), Style::default().fg(Color::Yellow)));
            }
        }
        // a commit's scrolls, as far as its last line on the panel's last
        // row (Fable #9); a task's keeps its picked line in view
        let end = lines.len().saturating_sub(right.height as usize);
        let top = if id.is_some() {
            at.saturating_sub(right.height.saturating_sub(1) as usize)
        } else {
            self.panel_end.set(end.min(u16::MAX as usize) as u16);
            row.min(end)
        };
        f.render_widget(
            Paragraph::new(lines).scroll((top.min(u16::MAX as usize) as u16, 0)),
            right.inner(ratatui::layout::Margin { horizontal: 1, vertical: 0 }),
        );
        let Some(task) = id else { return };
        let mut foot_lines = Vec::new();
        if let Some((noted, _)) = self.noting {
            let at = tsp::patch_rows(patch).get(noted).and_then(|r| r.1).map_or(String::new(), |n| format!("{path}:{n}"));
            let (before, after) = self.input.text().split_at(self.input.cursor());
            foot_lines.push(Line::from(vec![
                Span::styled(format!("✎ {at}: "), Style::default().fg(Color::Yellow)),
                Span::raw(before.to_owned()),
                Span::styled("▏", Style::default().fg(Color::Yellow)),
                Span::raw(after.to_owned()),
            ]));
            foot_lines.push(Line::styled("Enter adds the note · Esc drops it", dim));
        } else {
            let with = match self.notes.iter().filter(|x| x.task == *task).count() {
                0 => String::new(),
                1 => " · 1 note".to_owned(),
                n => format!(" · {n} notes"),
            };
            let key = Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD);
            foot_lines.push(Line::from(vec![
                Span::styled("a", key),
                Span::raw(format!(" Approve{with}   ")),
                Span::styled("b", key),
                Span::raw(format!(" Send back{with}")),
            ]));
        }
        f.render_widget(Paragraph::new(foot_lines), foot_area);
    }

    /// The Plan panel, as tern's: the plan's rows, `row` the one picked,
    /// each row's notes under it; the note being written, or the verdict's
    /// keys, under them.
    fn draw_plan(&self, f: &mut Frame, area: Rect, row: usize) {
        let Some((i, notes)) = &self.plan else { return };
        let e = &self.entries[*i];
        let dim = Style::default().fg(Color::DarkGray);
        let block = Block::default()
            .borders(Borders::ALL)
            .title(format!(" Plan · @{} · #{} ", e.who, e.post))
            .title_bottom(Line::styled(hint(" ↑↓ line · Enter notes it · a approve · b send back · Esc closes ", area.width), dim));
        f.render_widget(Clear, area);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let foot = if self.noting.is_some() { 2 } else { 1 };
        let [body, foot_area] = Layout::vertical([Constraint::Min(1), Constraint::Length(foot)]).areas(inner);
        // wrapped here, not by the Paragraph, so the picked row's place is
        // counted in the rows drawn (Fable #7): prose at its words under its
        // indent, code cut at the width
        let width = (body.width as usize).saturating_sub(1).max(1);
        let rows = |l: &str, code: bool| -> Vec<String> {
            if code {
                let mut out = vec![String::new()];
                let mut w = 0;
                for c in l.chars() {
                    let cw = c.width().unwrap_or(0);
                    if w + cw > width {
                        out.push(String::new());
                        w = 0;
                    }
                    out.last_mut().expect("one row").push(c);
                    w += cw;
                }
                return out;
            }
            let indent = &l[..l.len() - l.trim_start().len()];
            wrap(l.trim_start(), width.saturating_sub(indent.chars().count()).max(1)).into_iter().map(|r| format!("{indent}{r}")).collect()
        };
        let mut lines = Vec::new();
        let (mut at, mut end) = (0, 0);
        for (n, text) in tsp::plan_rows(&e.detail).into_iter().enumerate() {
            if n == row {
                at = lines.len();
            }
            // a code block's lines, not its fences
            let code = text.trim_start().starts_with("```");
            for l in text.lines().filter(|l| !(code && l.trim_start().starts_with("```"))) {
                for r in rows(l, code) {
                    let mut line = Line::styled(format!(" {r}"), if code { Style::default().fg(Color::Cyan) } else { Style::default() });
                    if n == row {
                        line = line.patch_style(Modifier::REVERSED);
                    }
                    lines.push(line);
                }
            }
            if n == row {
                end = lines.len().saturating_sub(1).max(at);
            }
            for (_, note) in notes.iter().filter(|x| x.0 == n) {
                lines.extend(
                    wrap(note, width.saturating_sub(4).max(1))
                        .into_iter()
                        .enumerate()
                        .map(|(k, r)| Line::styled(format!("{}{r}", if k == 0 { "   ✎ " } else { "     " }), Style::default().fg(Color::Yellow))),
                );
            }
        }
        // the picked row's last row on screen, and its first
        let top = end.saturating_sub(body.height.saturating_sub(1) as usize).min(at);
        f.render_widget(Paragraph::new(lines).scroll((top.min(u16::MAX as usize) as u16, 0)), body);
        let foot_lines = match self.noting {
            Some((noted, _)) => {
                let (before, after) = self.input.text().split_at(self.input.cursor());
                vec![
                    Line::from(vec![
                        Span::styled(format!("✎ line {}: ", noted + 1), Style::default().fg(Color::Yellow)),
                        Span::raw(before.to_owned()),
                        Span::styled("▏", Style::default().fg(Color::Yellow)),
                        Span::raw(after.to_owned()),
                    ]),
                    Line::styled("Enter adds the note · Esc drops it", dim),
                ]
            }
            None => {
                let with = match notes.len() {
                    0 => String::new(),
                    1 => " · 1 note".to_owned(),
                    n => format!(" · {n} notes"),
                };
                let key = Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD);
                // sending back needs a note
                let back = if notes.is_empty() { dim } else { Style::default() };
                vec![Line::from(vec![
                    Span::styled("a", key),
                    Span::raw(format!(" Approve{with}   ")),
                    Span::styled("b", if notes.is_empty() { dim } else { key }),
                    Span::styled(format!(" Send back{with}"), back),
                ])]
            }
        };
        f.render_widget(Paragraph::new(foot_lines), foot_area);
    }

    /// The Branch panel's rows, as tern's picker lists them: the members'
    /// branches (what each works on, ahead and behind, edited, ready), the
    /// main checkout's last commits (whose, which task, how long ago; "N
    /// more" for the rest) and the pull requests members opened. Each its
    /// id, as `pick_branch_row` takes it, or none for a group's head.
    fn branch_rows(&self) -> Vec<(Option<String>, Line<'static>)> {
        let (commits, dirty) = match &self.log {
            Some((c, d, _)) => (c.as_slice(), Some(d)),
            None => (&[][..], None),
        };
        let now = chrono::Utc::now().timestamp();
        let age = |at: &str| at.parse::<i64>().map_or(String::new(), |t| tsp::short_age(now - t));
        let dim = Style::default().fg(Color::DarkGray);
        let group = |label: &str, n: usize| (None, Line::styled(format!("{label} ({n})"), dim.add_modifier(Modifier::BOLD)));
        let ready = self.hub.ready();
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let tasks: Vec<_> = board.lines().filter_map(board_item).collect();
        let members: Vec<&Agent> = self.agents.iter().filter(|a| !a.removed).collect();
        let mut rows = vec![group("Members", members.len())];
        for a in members {
            let me = format!("@{}", a.name);
            let held: Vec<_> = tasks.iter().filter(|(_, state, _)| state.split([' ', ',']).next() == Some(me.as_str())).collect();
            let reviews = tasks.iter().find(|(_, state, _)| state.ends_with(&format!("in review by {me}")));
            let what = match (held.first(), reviews) {
                (Some((n, _, title)), _) if held.len() > 1 => format!("task {n} · {} +{}", part_of(title).1, held.len() - 1),
                (Some((n, _, title)), _) => format!("task {n} · {}", part_of(title).1),
                (None, Some((n, state, _))) => format!("reviews task {n} of {}", state.split(',').next().unwrap_or_default()),
                (None, None) => "no task".into(),
            };
            let mut spans =
                vec![Span::styled(me.clone(), Style::default().fg(name_color(&a.name)).add_modifier(Modifier::BOLD)), Span::raw(format!("  {what}"))];
            let mut badge = |text: String, color: Color| spans.push(Span::styled(format!("  {text}"), Style::default().fg(color)));
            if let Some((_, by)) = held.first().and_then(|(_, state, _)| state.split_once(", in review by ")) {
                badge(format!("review {by}"), Color::Cyan);
            }
            if let (Some(_), Some((n, _, _))) = (held.first(), reviews) {
                badge(format!("reviews {n}"), Color::Cyan);
            }
            let (ahead, behind) = self.branches.get(&a.name).copied().unwrap_or_default();
            let edited = dirty.and_then(|d| d.get(&a.name)).copied().unwrap_or(0);
            let waits = ready.iter().any(|(n, _)| *n == a.name);
            if ahead > 0 {
                badge(format!("↑{ahead}"), Color::Green);
            }
            if behind > 0 {
                badge(format!("↓{behind}"), Color::Yellow);
            }
            if edited > 0 {
                badge(format!("{edited} edited"), Color::Yellow);
            }
            if waits {
                badge("ready".into(), Color::Green);
            }
            if ahead == 0 && behind == 0 && edited == 0 && !waits && spans.len() == 2 {
                spans.push(Span::styled("  up to date", dim));
            }
            rows.push((Some(format!("m:{}", a.name)), Line::from(spans)));
        }
        rows.push(group("Recent commits", commits.len()));
        let shown = if self.branch_all { commits.len() } else { commits.len().min(tsp::COMMITS_SHOWN) };
        for [hash, who, when, subject] in &commits[..shown] {
            let (subject, task) = tsp::commit_parts(subject);
            let who = task.map_or(who.clone(), |t| format!("{who} · {t}"));
            let line = Line::from(vec![
                Span::raw(subject),
                Span::styled(format!("  {who}"), Style::default().fg(Color::Gray)),
                Span::styled(format!("  {}", age(when)), dim),
            ]);
            rows.push((Some(format!("c:{hash}")), line));
        }
        if shown < commits.len() {
            rows.push((Some("c:more".into()), Line::styled(format!("{} more", commits.len() - shown), Style::default().fg(Color::Cyan))));
        }
        if !self.prs.is_empty() {
            rows.push(group("Pull requests", self.prs.len()));
        }
        for [n, who, url, when] in &self.prs {
            let (title, state) = self.pr_seen.get(url).map_or((String::new(), String::new()), |(t, s)| (tsp::pr_title(t, who), s.to_lowercase()));
            let color = match state.as_str() {
                "open" => Color::Green,
                "merged" => Color::Magenta,
                _ => Color::Red,
            };
            let mut spans = vec![Span::raw(if title.is_empty() { format!("#{n}") } else { format!("#{n} {title}") })];
            if !state.is_empty() {
                spans.push(Span::styled(format!("  {state}"), Style::default().fg(color)));
            }
            spans.push(Span::styled(format!("  @{who}"), Style::default().fg(Color::Gray)));
            spans.push(Span::styled(format!("  {}", age(when)), dim));
            rows.push((Some(format!("p:{n}")), Line::from(spans)));
        }
        rows
    }

    /// The Branch panel, as tern's picker: the rows at the left, the picked
    /// one's change file by file (or a pull request's summary) at the
    /// right, `scroll` lines down; m merges a branch that waits.
    fn draw_branch(&self, f: &mut Frame, area: Rect, scroll: u16) {
        let dim = Style::default().fg(Color::DarkGray);
        let head = self.log.as_ref().map_or(self.head.as_str(), |l| l.2.as_str());
        let ready = self.branch_pick.strip_prefix("m:").is_some_and(|n| self.hub.ready().iter().any(|(r, _)| r == n));
        let keys = if ready { " ↑↓ pick · m merge · PgUp PgDn the change · Esc closes " } else { " ↑↓ pick · PgUp PgDn the change · Esc closes " };
        let block = Block::default().borders(Borders::ALL).title(format!(" {head} ")).title_bottom(Line::styled(hint(keys, area.width), dim));
        f.render_widget(Clear, area);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let [left, right] = Layout::horizontal([Constraint::Percentage(42), Constraint::Percentage(58)]).areas(inner);
        let rows = self.branch_rows();
        let at = rows.iter().position(|(id, _)| id.as_deref() == Some(self.branch_pick.as_str())).unwrap_or(0);
        // a row wider than its column cuts its longest part, the title,
        // with "…", so who and when stay on it (the border takes a cell)
        let room = (left.width as usize).saturating_sub(1);
        let fit = |mut l: Line<'static>| {
            let over = l.width().saturating_sub(room);
            if let Some(s) = l.spans.iter_mut().max_by_key(|s| s.width()).filter(|_| over > 0) {
                // by cells, so a wide character counts its two
                let mut keep = s.width().saturating_sub(over + 1);
                let head: String = s.content.chars().take_while(|c| keep.checked_sub(c.width().unwrap_or(0)).map(|k| keep = k).is_some()).collect();
                s.content = format!("{head}…").into();
            }
            l
        };
        let top = at.saturating_sub(left.height.saturating_sub(1) as usize);
        // a click picks a row, as ↑↓ do; on "N more" it lists the rest
        self.hit_rows(left, top, 1, rows.iter().map(|(id, _)| id.clone().map(tsp::Msg::BranchPick)));
        let lines: Vec<Line> = rows.into_iter().enumerate().map(|(n, (_, l))| if n == at { fit(l).patch_style(Modifier::REVERSED) } else { fit(l) }).collect();
        f.render_widget(
            Paragraph::new(lines).scroll((top.min(u16::MAX as usize) as u16, 0)).block(Block::default().borders(Borders::RIGHT).border_style(dim)),
            left,
        );
        let mut lines = Vec::new();
        if let Some(n) = self.branch_pick.strip_prefix("p:") {
            if let Some([_, who, url, _]) = self.prs.iter().find(|p| p[0] == n) {
                let (title, state) = self.pr_seen.get(url).map_or((String::new(), String::new()), |(t, s)| (tsp::pr_title(t, who), s.to_lowercase()));
                lines.push(Line::styled(format!("#{n} {title}"), Style::default().add_modifier(Modifier::BOLD)));
                lines.push(Line::raw(if state.is_empty() { format!("@{who}") } else { format!("@{who} · {state}") }));
                lines.push(Line::styled(url.clone(), Style::default().fg(Color::Cyan)));
            }
        } else {
            let files = self.diff.as_ref().filter(|d| d.0.is_none() && d.1 == self.branch_pick).map_or(&[][..], |d| d.2.as_slice());
            if files.is_empty() && self.branch_pick != "c:more" {
                let what = if self.branch_pick.starts_with("m:") { "Nothing changed against the main checkout" } else { "This commit changes no file" };
                lines.push(Line::styled(what, dim));
            }
            // each file's name over its change, its lines numbered as the
            // Diff panel's
            for (path, patch, stat) in files {
                lines.push(Line::from([vec![Span::styled(format!("{path} "), Style::default().add_modifier(Modifier::BOLD))], stat_spans(stat)].concat()));
                let rows = tsp::patch_rows(patch);
                let digits = rows.iter().filter_map(|r| r.1).max().unwrap_or(1).to_string().len();
                for (mark, num, text) in rows {
                    lines.push(match num {
                        None => hunk_head(&text),
                        Some(n) => {
                            let mut line = diff_line(Mark::of(mark), text, (right.width as usize).saturating_sub(digits + 3), crate::syntax::lang(path));
                            line.spans.insert(0, Span::styled(format!("{n:>digits$} "), dim));
                            line
                        }
                    });
                }
                lines.push(Line::raw(""));
            }
        }
        // the wheel and PgDn scroll the change as far as its last line
        // (semih #6027)
        let end = lines.len().saturating_sub(right.height as usize).min(u16::MAX as usize) as u16;
        self.panel_end.set(end);
        f.render_widget(Paragraph::new(lines).scroll((scroll.min(end), 0)), right.inner(ratatui::layout::Margin { horizontal: 1, vertical: 0 }));
    }

    /// Where the terminal's Members window opens: on the model the member
    /// picked in it runs on; tern's keeps 0. Each opening reads the kept
    /// sign-in once, for its rows; a frame reads none (task 1017).
    fn members_at(&mut self) -> u16 {
        self.sign_read();
        if self.tern {
            return 0;
        }
        let a = self.agents.iter().filter(|a| !a.removed).find(|a| Some(&a.name) == self.crew.as_ref()).or(self.agents.iter().find(|a| !a.removed));
        let on = a.and_then(|a| a.model.as_deref()).unwrap_or("default");
        self.picker_at(on)
    }

    /// Member `a` in full: what it does and for how long, its context,
    /// spend and branch, and the tasks it holds or reviews on `board`;
    /// the facts a line each when one line of `width` holds them not.
    fn member_facts(&self, a: &Agent, board: &str, width: usize) -> Vec<Line<'static>> {
        let dim = Style::default().fg(Color::DarkGray);
        let (dot, color) = dot(a);
        let mut head = vec![
            Span::styled(format!("{dot} "), Style::default().fg(color)),
            Span::styled(a.name.clone(), Style::default().add_modifier(Modifier::BOLD)),
            Span::styled(format!("  {}", activity(a)), Style::default().fg(Color::Gray)),
        ];
        if let Some(t) = a.doing_for() {
            head.push(Span::styled(format!("  for {}", elapsed(t.elapsed())), Style::default().fg(Color::Yellow)));
        }
        let mut lines = vec![Line::from(head)];
        let mut facts: Vec<Vec<Span<'static>>> = Vec::new();
        if let Some((text, style)) = context_span(a.context, a.window) {
            let mut context = vec![Span::styled("context ", dim), Span::styled(text, style)];
            if a.window > 0 {
                context.push(Span::styled(format!(" ({} tokens)", of_window(a)), dim));
            }
            facts.push(context);
        } else if compacted(a) {
            facts.push(vec![Span::styled("context compacted", dim)]);
        }
        if self.uses_api(a) {
            if let Some(cost) = self.spend_api(a) {
                facts.push(vec![Span::styled(format!("API · {cost}"), dim)]);
            }
            if let Some(limits) = self.openai_limits(a) {
                facts.push(vec![Span::styled(limits, dim)]);
            }
        } else {
            facts.push(vec![Span::styled(format!("spent {}", spent(a)), dim)]);
            if a.harness == harness::Kind::OpenAi {
                facts.push(vec![Span::styled(format!("{}: {}", harness::openai::MANAGE_USAGE_LABEL, harness::openai::MANAGE_USAGE), dim)]);
            }
        }
        if let Some(&(ahead, behind)) = self.branches.get(&a.name) {
            facts.push(vec![Span::styled(format!("collab/{}", a.name), dim), Span::styled(format!(" {}", ahead_behind(ahead, behind)), dim)]);
        }
        // one line where it fits; else a fact a line, each under the name
        // rather than wrapped to the column's edge, and a fact too long
        // for its line has its last part on the next, further in
        let one: usize = 2 + facts.iter().map(|f| f.iter().map(|s| s.width()).sum::<usize>()).sum::<usize>() + 3 * (facts.len() - 1);
        if one <= width {
            let mut line = vec![Span::raw("  ")];
            for (n, f) in facts.into_iter().enumerate() {
                if n > 0 {
                    line.push(Span::styled(" · ", dim));
                }
                line.extend(f);
            }
            lines.push(Line::from(line));
        } else {
            for mut f in facts {
                let last = (f.len() > 1 && 2 + f.iter().map(|s| s.width()).sum::<usize>() > width).then(|| f.pop()).flatten();
                lines.push(Line::from([vec![Span::raw("  ")], f].concat()));
                if let Some(s) = last {
                    lines.push(Line::from(vec![Span::raw("    "), Span::styled(s.content.trim_start().to_owned(), s.style)]));
                }
            }
        }
        let me = format!("@{}", a.name);
        for l in board.lines().filter(|l| board_item(l).is_some_and(|(_, state, _)| state.split([' ', ',']).any(|w| w == me))) {
            lines.push(Line::raw(format!("  {l}")));
        }
        lines
    }

    /// The tray's peek at the stream's top, as tern's: a member's state,
    /// what it does, its context and cache, its turn's time, Open (its
    /// sheet), Steer and Stop turn while it works, the task it holds, what
    /// it has cost and its last calls timed; a background shell's head
    /// with Stop, then its CI run's jobs or its last lines. × closes it.
    fn draw_peek(&self, f: &mut Frame, stream: Rect) {
        const SHELL_LINES: usize = 10;
        let Some(r) = self.peek.as_deref() else { return };
        let dim = Style::default().fg(Color::DarkGray);
        let members: Vec<&Agent> = self.agents.iter().filter(|a| !a.removed).collect();
        let mut lines: Vec<Line> = Vec::new();
        let mut head: Vec<Span> = Vec::new();
        let mut buttons: Vec<(&str, tsp::Msg)> = Vec::new();
        if let Some(a) = members.iter().find(|a| a.name == r) {
            let (dot, color) = dot(a);
            let mut meta = vec![activity(a).replace('\n', " ")];
            meta.extend(context_span(a.context, a.window).map(|(share, _)| format!("context {share}")));
            head.push(Span::styled(format!("{dot} "), Style::default().fg(color)));
            head.push(Span::styled(format!("@{}", a.name), Style::default().add_modifier(Modifier::BOLD)));
            let mut meta = format!("  {}", meta.join(" · "));
            let warning = tsp::with_cache_state(a, |cache| match cache {
                Some((text, true)) if a.harness == harness::Kind::OpenAi => Some(text.to_owned()),
                Some((text, _)) => {
                    meta.push_str(text);
                    None
                }
                None => None,
            });
            head.push(Span::styled(meta, Style::default().fg(Color::Gray)));
            if let Some(text) = warning {
                head.push(Span::styled(text, Style::default().fg(Color::Yellow)));
            }
            let working = matches!(a.status, Status::Working | Status::Asking) || a.doing_since.is_some();
            if let Some(t) = a.doing_for().filter(|_| working) {
                head.push(Span::styled(format!("  {}", elapsed(t.elapsed())), Style::default().fg(Color::Yellow)));
            }
            buttons.push(("Open", tsp::Msg::Open(a.name.clone())));
            if working {
                buttons.push(("Steer", tsp::Msg::Steer(a.name.clone())));
                buttons.push(("Stop turn", tsp::Msg::Stop(a.name.clone())));
            }
            let mut board = String::new();
            let _ = self.hub.board(&mut board);
            let me = format!("@{}", a.name);
            if let Some((id, _, title)) = board.lines().filter_map(board_item).find(|(_, state, _)| state.split([' ', ',']).next() == Some(me.as_str())) {
                lines.push(Line::raw(format!("task {id} · {}", part_of(title).1)));
            }
            let i = crate::agents::find(&self.agents, &a.name);
            let calls: Vec<usize> =
                (0..self.entries.len()).rev().filter(|&n| self.entries[n].agent == i && matches!(self.entries[n].kind, Kind::Tool(_))).collect();
            let mut facts = Vec::new();
            if a.window > 0 {
                facts.push(format!("{} tokens", of_window(a)));
            }
            if a.cost() > 0.0 {
                facts.push(format!("${:.2}", a.cost()));
            }
            facts.extend(requests(a));
            facts.extend(self.openai_limits(a));
            if !calls.is_empty() {
                facts.push(format!("{} tool call{}", calls.len(), if calls.len() == 1 { "" } else { "s" }));
            }
            if let Some(&(ahead, behind)) = self.branches.get(&a.name) {
                facts.push(format!("collab/{} {}", a.name, ahead_behind(ahead, behind)));
            }
            if !facts.is_empty() {
                lines.push(Line::styled(facts.join(" · "), dim));
            }
            // its last calls, newest first, the running one timed live
            for n in calls.into_iter().take(tsp::PEEK_CALLS) {
                let e = &self.entries[n];
                let line = tsp::tool_line(&e.text);
                let (mark, color, time) = match (e.kind, e.took) {
                    (Kind::Tool(ToolState::Running), _) => ("⚙", Color::Yellow, e.since.elapsed()),
                    (Kind::Tool(ToolState::Failed), took) => ("✗", Color::Red, took.unwrap_or_default()),
                    (_, took) => ("✓", Color::Green, took.unwrap_or_default()),
                };
                lines.push(Line::from(vec![
                    Span::styled(format!("{mark} "), Style::default().fg(color)),
                    Span::raw(format!("{} ", line.name)),
                    Span::styled(
                        cut(&line.target.replace('\n', " "), (stream.width as usize).saturating_sub(line.name.chars().count() + 16)),
                        Style::default().fg(Color::Cyan),
                    ),
                    Span::styled(format!("  {}", elapsed(time)), dim),
                ]));
            }
        } else if let Some((a, j)) = members.iter().flat_map(|a| a.jobs.iter().map(move |j| (*a, j))).find(|(a, j)| tsp::job_ref(a, j) == r) {
            head.push(Span::styled("● ", Style::default().fg(Color::Cyan)));
            head.push(Span::styled(j.what.clone(), Style::default().add_modifier(Modifier::BOLD)));
            head.push(Span::styled(format!("  @{} · {}  {}", a.name, j.id, elapsed(j.since.elapsed())), Style::default().fg(Color::Gray)));
            buttons.push(("Stop", tsp::Msg::Stop(r.to_owned())));
            match self.watched.get(r).and_then(|w| w.as_deref()) {
                Some(jobs) => {
                    lines.push(Line::styled(ci::summary(jobs), dim));
                    for job in jobs {
                        let (mark, color) = match job.state {
                            ci::State::Pass => ("✓", Color::Green),
                            ci::State::Fail => ("✗", Color::Red),
                            ci::State::Running => ("●", Color::Cyan),
                            ci::State::Queued => ("○", Color::Yellow),
                            ci::State::Skipped => ("–", Color::DarkGray),
                        };
                        let after: Vec<&str> = [job.took.as_str(), job.why.as_str()].into_iter().filter(|s| !s.is_empty()).collect();
                        lines.push(Line::from(vec![
                            Span::styled(format!("{mark} "), Style::default().fg(color)),
                            Span::raw(job.name.clone()),
                            Span::styled(format!("  {}", after.join("  ")), dim),
                        ]));
                    }
                }
                None => {
                    let out = j.out.as_deref().map(|p| tsp::tail(p, SHELL_LINES)).unwrap_or_default();
                    if out.is_empty() {
                        lines.push(Line::styled("no output yet", dim));
                    }
                    lines.extend(out.into_iter().map(|l| Line::styled(l, Style::default().fg(Color::Gray))));
                }
            }
        } else {
            return;
        }
        buttons.push(("×", tsp::Msg::Peek(String::new())));
        // the buttons after the head, each a click
        let inner_w = stream.width.saturating_sub(2);
        let mut x = head.iter().map(|s| s.width() as u16).sum::<u16>();
        let mut hits = Vec::new();
        for (label, m) in buttons {
            head.push(Span::raw("  "));
            let label = format!(" {label} ");
            hits.push((x + 2, label.chars().count() as u16, m));
            x += 2 + label.chars().count() as u16;
            head.push(Span::styled(label, Style::default().fg(Color::Cyan).add_modifier(Modifier::REVERSED)));
        }
        lines.insert(0, Line::from(head));
        let area = Rect { height: (lines.len() as u16 + 2).min(stream.height), ..stream };
        f.render_widget(Clear, area);
        f.render_widget(Paragraph::new(lines).block(Block::default().borders(Borders::ALL).border_style(dim)), area);
        for (x, w, m) in hits.into_iter().filter(|(x, w, _)| x + w <= inner_w) {
            self.hit(Rect { x: area.x + 1 + x, y: area.y + 1, width: w, height: 1 }, m);
        }
    }

    /// A member's sheet, as tern's: its row (state, context, spend,
    /// branch, the tasks it holds), its session (model, version, mode and
    /// MCP servers), then what it said and ran, its last entries,
    /// following the newest; `up` rows back from it.
    fn draw_member(&self, f: &mut Frame, area: Rect, i: usize, up: u16) {
        let dim = Style::default().fg(Color::DarkGray);
        let Some(a) = self.agents.get(i) else { return };
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let mut head = self.member_facts(a, &board, area.width.saturating_sub(2) as usize);
        if let Some(n) = &a.init {
            let what: Vec<String> = [n.model.clone(), format!("v{}", n.version), n.mode.clone()].into_iter().filter(|s| !s.is_empty() && s != "v").collect();
            let mut session = vec![Span::styled(format!("  {}", what.join(" · ")), dim)];
            for (name, status) in &n.servers {
                let (text, color) = match status.as_str() {
                    "connected" => (name.clone(), Color::Green),
                    "failed" => (format!("{name} {status}"), Color::Red),
                    _ => (format!("{name} {status}"), Color::Yellow),
                };
                session.push(Span::styled(format!("  {text}"), Style::default().fg(color)));
            }
            head.push(Line::from(session));
        }
        // its entries, oldest first
        let mut its: Vec<usize> = (0..self.entries.len())
            .rev()
            .filter(|&j| {
                let e = &self.entries[j];
                (e.agent == Some(i) || e.who == a.name) && !matches!(e.kind, Kind::Ask(_)) && e.under.is_empty()
            })
            .take(tsp::MEMBER_SHOWN)
            .collect();
        its.reverse();
        self.draw_sheet(f, area, &format!("@{}", a.name), head, its, up);
    }

    /// A subagent's steps, as tern's Steps sheet: whose it is, which kind
    /// and what it was asked, then its steps following the newest.
    fn draw_steps(&self, f: &mut Frame, area: Rect, up: u16) {
        let title = match self.entries.iter().rfind(|e| e.call == self.steps) {
            Some(e) => {
                let kind = e.sub.as_ref().map_or("", |(k, _)| k.as_str());
                [format!("@{}", e.who), kind.to_owned(), tsp::tool_line(&e.text).target.to_owned()]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ")
            }
            None => "Subagent".to_owned(),
        };
        let mut its: Vec<usize> = (0..self.entries.len()).rev().filter(|&i| self.entries[i].under == self.steps).take(tsp::MEMBER_SHOWN).collect();
        its.reverse();
        self.draw_sheet(f, area, &title, Vec::new(), its, up);
    }

    /// A sheet over the screen: `head`'s lines over a rule, then entries
    /// `its` as the stream draws them, oldest first, following the newest;
    /// `up` rows back from it.
    fn draw_sheet(&self, f: &mut Frame, area: Rect, title: &str, mut head: Vec<Line<'static>>, its: Vec<usize>, up: u16) {
        let dim = Style::default().fg(Color::DarkGray);
        let block = Block::default()
            .borders(Borders::ALL)
            .title(format!(" {} ", cut(title, area.width.saturating_sub(4) as usize)))
            .title_bottom(Line::styled(" ↑↓ PgUp PgDn scroll · Esc closes ", dim));
        f.render_widget(Clear, area);
        let inner = block.inner(area);
        f.render_widget(block, area);
        if !head.is_empty() {
            head.push(Line::styled("─".repeat(inner.width as usize), dim));
        }
        let head_h = (head.len() as u16).min(inner.height);
        let [top, rest] = Layout::vertical([Constraint::Length(head_h), Constraint::Min(0)]).areas(inner);
        f.render_widget(Paragraph::new(head), top);
        let who_w = its.iter().map(|&j| self.entries[j].who.len()).max().unwrap_or(6);
        let body_w = (rest.width as usize).saturating_sub(6 + who_w + 3).max(10);
        // its entries in blocks as the stream's, newest first, then in order
        let mut blocks = Vec::new();
        let mut walk = its.into_iter().rev().peekable();
        while let Some(ix) = walk.next() {
            blocks.push(self.block(ix, &mut walk, None, who_w, body_w));
        }
        let mut lines: Vec<Line> = Vec::new();
        let mut buttons = Vec::new();
        for (block, b) in blocks.into_iter().rev() {
            buttons.extend(b.into_iter().map(|(row, x, w, m)| (lines.len() + row, x, w, m)));
            lines.extend(block);
        }
        let end = lines.len().saturating_sub(rest.height as usize).min(u16::MAX as usize) as u16;
        self.panel_end.set(end);
        let top = (end - up.min(end)) as usize;
        f.render_widget(Paragraph::new(lines).scroll((top as u16, 0)), rest);
        // its cards' buttons click as the stream's, where they are now
        for (row, x, w, m) in buttons.into_iter().filter(|b| (top..top + rest.height as usize).contains(&b.0)) {
            let x = x.min(rest.width);
            self.hit(Rect { x: rest.x + x, y: rest.y + (row - top) as u16, width: w.min(rest.width - x), height: 1 }, m);
        }
    }

    /// The Members window, as tern's: the members at the left, each by a
    /// dot of its state; the picked one's models, the one it runs on
    /// checked and `at` the row picked; its effort under them, a bar
    /// filled up to its level; what it does in full at the right.
    fn draw_members(&self, f: &mut Frame, area: Rect, at: usize) {
        let dim = Style::default().fg(Color::DarkGray);
        let members: Vec<(usize, &Agent)> = self.agents.iter().enumerate().filter(|(_, a)| !a.removed).collect();
        let picked = members.iter().position(|(_, a)| Some(&a.name) == self.crew.as_ref()).unwrap_or(0);
        let Some(&(i, a)) = members.get(picked) else { return };
        let model = a.model.as_deref().unwrap_or("default");
        let effort = a.effort.as_deref().unwrap_or("default");
        let route = if a.harness != harness::Kind::OpenAi {
            ""
        } else if self.uses_api(a) {
            " · API"
        } else {
            " · plan"
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .title(hint(&format!(" Members · @{} runs on {} at {effort} effort{route} ", a.name, self.model_of(i)), area.width))
            .title_bottom(Line::styled(hint(" Tab member · ↑↓ model · Enter switches it · ←→ effort · r role · Esc closes ", area.width), dim));
        let names: Vec<Line> = members
            .iter()
            .enumerate()
            .map(|(n, (_, a))| {
                let (dot, color) = dot(a);
                let mut line = Line::from(vec![Span::styled(format!("{dot} "), Style::default().fg(color)), Span::raw(format!("@{}", a.name))]);
                // its role, dim after its name (semih #9056)
                if let Some(r) = self.hub.role(&a.name) {
                    line.push_span(Span::styled(format!(" {}", r.name()), dim));
                }
                if n == picked { line.patch_style(Modifier::REVERSED | Modifier::BOLD) } else { line }
            })
            .collect();
        let mut rows: Vec<Line> = self
            .picker_models()
            .enumerate()
            .map(|(n, (m, name))| {
                let mark = if m == model { Span::styled(" ✓ ", Style::default().fg(Color::Green)) } else { Span::raw("   ") };
                let (label, detail) = if sign_in_choice(&m).is_some() {
                    (name, String::new())
                } else {
                    let detail =
                        if m == "default" { self.opts.model.as_ref().map_or("Claude Code's own".to_owned(), |d| format!("collab's: {d}")) } else { name };
                    (shown(&m), detail)
                };
                let line = Line::from(vec![mark, Span::raw(format!("{label:<21}")), Span::styled(detail, dim)]);
                if n == at { line.patch_style(Modifier::REVERSED) } else { line }
            })
            .collect();
        // its effort a bar filled up to its level, the levels under it, each
        // STEP wide; default, Claude Code's own, leaves the bar empty
        const STEP: usize = 8;
        let levels = EFFORTS.len() - 1;
        let on = EFFORTS.iter().position(|&e| e == effort).filter(|&n| n < levels).map_or(0, |n| n + 1);
        let cyan = Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD);
        let what = if on == 0 { "default · Claude Code's own" } else { effort };
        rows.push(Line::raw(""));
        rows.push(Line::from(vec![Span::styled(" Effort  ", dim), Span::styled(what, cyan)]));
        rows.push(Line::from(vec![
            Span::raw(" "),
            Span::styled("━".repeat(on * STEP), Style::default().fg(Color::Cyan)),
            Span::styled("─".repeat((levels - on) * STEP), dim),
        ]));
        let bar_row = rows.len() as u16 - 1;
        let mut names_row = vec![Span::raw(" ")];
        for e in EFFORTS {
            names_row.push(Span::styled(format!("{e:<STEP$}"), if e == effort { cyan } else { dim }));
        }
        rows.push(Line::from(names_row));
        // its role, picked as its effort; none: collab picks as before
        let role = self.hub.role(&a.name);
        rows.push(Line::raw(""));
        let role_row = rows.len() as u16;
        let mut role_spans = vec![Span::styled(" Role    ", dim)];
        let mut role_hits = Vec::new();
        let mut x = 9;
        for r in ROLES {
            let label = r.map_or("none", Role::name);
            role_hits.push((x, label.len() as u16, r));
            role_spans.push(Span::styled(format!("{label}  "), if r == role { cyan } else { dim }));
            x += label.len() as u16 + 2;
        }
        rows.push(Line::from(role_spans));
        // each column as wide as its lines, the facts the rest; the panel
        // as high as its longest column
        let rail_w = names.iter().map(|l| l.width() as u16 + 2).max().unwrap_or(8);
        let models_w = rows.iter().map(|l| l.width() as u16 + 1).max().unwrap_or(10);
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let facts_w = area.width.saturating_sub(2 + rail_w + models_w + 2);
        let facts = Paragraph::new(self.member_facts(a, &board, facts_w as usize)).wrap(Wrap { trim: false });
        let high = names.len().max(rows.len()).max(facts.line_count(facts_w)) as u16 + 2;
        let area = Rect { height: area.height.min(high), ..area };
        f.render_widget(Clear, area);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let [rail, models, facts_area] = Layout::horizontal([Constraint::Length(rail_w), Constraint::Length(models_w), Constraint::Min(10)]).areas(inner);
        f.render_widget(Paragraph::new(names).block(Block::default().borders(Borders::RIGHT).border_style(dim)), rail);
        f.render_widget(Paragraph::new(rows).block(Block::default().borders(Borders::RIGHT).border_style(dim)), models);
        // a click on a member picks it, as Tab; on a model it switches to it
        self.hit_rows(rail, 0, 1, members.iter().map(|(_, a)| Some(tsp::Msg::Crew(a.name.clone()))));
        self.hit_rows(models, 0, 1, self.picker_models().map(|(m, _)| Some(tsp::Msg::SetModel(i, m))));
        // a click on a level, on its bar or its name, sets it
        if bar_row + 2 <= models.height {
            for (n, &e) in EFFORTS.iter().enumerate() {
                let x = 1 + (n * STEP) as u16;
                let rect = Rect { x: models.x + x, y: models.y + bar_row, width: (STEP as u16).min(models.width.saturating_sub(x)), height: 2 };
                self.hit(rect, tsp::Msg::SetEffort(i, e.to_owned()));
            }
        }
        if role_row < models.height {
            for (x, w, r) in role_hits {
                let rect = Rect { x: models.x + x, y: models.y + role_row, width: w.min(models.width.saturating_sub(x)), height: 1 };
                self.hit(rect, tsp::Msg::SetRole(i, r));
            }
        }
        f.render_widget(facts, facts_area.inner(ratatui::layout::Margin { horizontal: 1, vertical: 0 }));
    }

    /// The /model, /effort and /rewind pickers, as tern's: a member's
    /// models, the one it is on checked; its effort levels, each with a bar
    /// of its depth; its messages newest first, the picked one whole
    /// beside them. `at` is the row picked.
    fn draw_pick(&self, f: &mut Frame, area: Rect, open: Panel, at: usize) {
        let dim = Style::default().fg(Color::DarkGray);
        let (Panel::Model(i) | Panel::Effort(i) | Panel::Rewind(i)) = open else { return };
        let a = &self.agents[i];
        // asking, the row of the message asked about: a message since moves it
        let at = match (open, self.rewind_ask) {
            (Panel::Rewind(_), Some((k, _))) => a.turns.len().saturating_sub(1 + k),
            _ => at,
        };
        let mark = |on: bool| if on { Span::styled("✓ ", Style::default().fg(Color::Green)) } else { Span::raw("  ") };
        let (title, sub, rows): (String, String, Vec<Line>) = match open {
            Panel::Model(_) => {
                let on = a.model.as_deref().unwrap_or("default");
                let rows = self
                    .picker_models()
                    .map(|(m, name)| {
                        if sign_in_choice(&m).is_some() {
                            return Line::raw(format!("  {name}"));
                        }
                        let mut detail = match m.as_str() {
                            "default" => self.opts.model.as_ref().map_or("Claude Code's own".to_owned(), |d| format!("collab's: {d}")),
                            _ => name,
                        };
                        if m == on {
                            detail = if detail.is_empty() { "now".into() } else { format!("{detail} · now") };
                        }
                        Line::from(vec![mark(m == on), Span::raw(format!("{:<21}", shown(&m))), Span::styled(detail, dim)])
                    })
                    .collect();
                let mut sub = format!("Runs on {}; a switch starts its prompt cache cold", self.model_of(i));
                if let Some(why) = unlisted() {
                    sub = format!("{sub}; {why}");
                }
                (format!(" Model · @{} ", a.name), sub, rows)
            }
            Panel::Effort(_) => {
                let on = a.effort.as_deref().unwrap_or("default");
                let levels = EFFORTS.len() - 1;
                let rows = EFFORTS
                    .into_iter()
                    .map(|e| {
                        // a bar of its depth; default none
                        let n = EFFORTS.iter().position(|&x| x == e).unwrap_or(0);
                        let bar = if e == "default" { String::new() } else { format!("{:<8}", "▮".repeat((n + 1) * 8 / levels)) };
                        let mut detail = if e == "default" { "Claude Code's own".to_owned() } else { String::new() };
                        if e == on {
                            detail = if detail.is_empty() { "now".into() } else { format!("{detail} · now") };
                        }
                        Line::from(vec![
                            mark(e == on),
                            Span::raw(format!("{e:<10}")),
                            Span::styled(format!("{bar:<9}"), Style::default().fg(Color::Cyan)),
                            Span::styled(detail, dim),
                        ])
                    })
                    .collect();
                (format!(" Effort · @{} ", a.name), "How hard it thinks: more is slower and costs more; its prompt cache stays".into(), rows)
            }
            _ => {
                let rows = a.turns.iter().rev().map(|t| Line::from(vec![Span::styled(format!("{} ", t.at), dim), Span::raw(first_line(&t.text))])).collect();
                let sub = match self.rewind_ask {
                    Some((k, _)) => self.rewind_question(i, k),
                    None => "Back to before a message; files stay as they are".into(),
                };
                (format!(" Rewind @{} ", a.name), sub, rows)
            }
        };
        let ask = matches!(open, Panel::Rewind(_)) && self.rewind_ask.is_some();
        let hint = if ask { " Enter rewinds · Esc keeps it " } else { " ↑↓ pick · Enter takes it · Esc closes " };
        let block = Block::default().borders(Borders::ALL).title(title).title_bottom(Line::styled(hint, dim));
        f.render_widget(Clear, area);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let [sub_area, _, body] = Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Min(1)]).areas(inner);
        f.render_widget(Paragraph::new(Line::styled(sub, if ask { Style::default().fg(Color::Red) } else { dim })), sub_area);
        let (list, preview) = match open {
            Panel::Rewind(_) => {
                let [l, r] = Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)]).areas(body);
                (l, Some(r))
            }
            _ => (body, None),
        };
        if rows.is_empty() {
            return f.render_widget(Paragraph::new(Line::styled("no message to go back to", dim)), list);
        }
        let rows: Vec<Line> = rows.into_iter().enumerate().map(|(n, l)| if n == at { l.patch_style(Modifier::REVERSED) } else { l }).collect();
        let top = at.saturating_sub(list.height.saturating_sub(1) as usize);
        let border = if preview.is_some() { Borders::RIGHT } else { Borders::NONE };
        f.render_widget(Paragraph::new(rows).scroll((top.min(u16::MAX as usize) as u16, 0)).block(Block::default().borders(border).border_style(dim)), list);
        if matches!(open, Panel::Model(_)) {
            self.hit_rows(list, 0, 1, self.picker_models().skip(top).map(|(m, _)| Some(tsp::Msg::Model(m))));
        }
        if let (Some(r), Some(t)) = (preview, a.turns.len().checked_sub(1 + at).and_then(|k| a.turns.get(k))) {
            f.render_widget(Paragraph::new(t.text.clone()).wrap(Wrap { trim: false }), r.inner(ratatui::layout::Margin { horizontal: 1, vertical: 0 }));
        }
    }

    /// The Copy picker, as tern's: the stream's latest messages and shell
    /// commands, each followed by the code blocks, links and shas in it;
    /// the picked one whole at the right, `scroll` lines down.
    fn draw_copy(&self, f: &mut Frame, area: Rect, scroll: u16) {
        let dim = Style::default().fg(Color::DarkGray);
        let block = Block::default()
            .borders(Borders::ALL)
            .title(" Copy ")
            .title_bottom(Line::styled(hint(" ↑↓ pick · Enter copies it · PgUp PgDn scroll · Esc closes ", area.width), dim));
        f.render_widget(Clear, area);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let [left, right] = Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)]).areas(inner);
        let rows = self.copy_rows();
        let at = rows.iter().position(|r| r.0 == self.copy_pick).unwrap_or(0);
        let w = left.width.saturating_sub(5) as usize;
        let lines: Vec<Line> = rows
            .iter()
            .enumerate()
            .map(|(n, (id, icon, label, _))| {
                // a piece of a message under it, indented
                let (pad, mark) = match *icon {
                    // its label starts "$ " already
                    "terminal" => ("", " "),
                    "message" => ("", "◆"),
                    _ if id.contains('.') => ("  ", "·"),
                    _ => ("", "·"),
                };
                let line = Line::from(vec![Span::styled(format!("{pad}{mark} "), dim), Span::raw(cut(label, w.saturating_sub(pad.len())))]);
                if n == at { line.patch_style(Modifier::REVERSED) } else { line }
            })
            .collect();
        let top = at.saturating_sub(left.height.saturating_sub(1) as usize);
        f.render_widget(
            Paragraph::new(lines).scroll((top.min(u16::MAX as usize) as u16, 0)).block(Block::default().borders(Borders::RIGHT).border_style(dim)),
            left,
        );
        // a click picks a row, as ↑↓ do
        self.hit_rows(left, top, 1, rows.iter().map(|r| Some(tsp::Msg::CopyPick(r.0.clone()))));
        let right = right.inner(ratatui::layout::Margin { horizontal: 1, vertical: 0 });
        let preview = match rows.get(at) {
            Some((.., text)) => Paragraph::new(text.clone()).wrap(Wrap { trim: false }),
            None => Paragraph::new(Line::styled("nothing to copy yet", dim)),
        };
        // PgDn and the wheel scroll it as far as its last line (Fable #9)
        let end = preview.line_count(right.width).saturating_sub(right.height as usize).min(u16::MAX as usize) as u16;
        self.panel_end.set(end);
        f.render_widget(preview.scroll((scroll.min(end), 0)), right);
    }

    /// The Context picker, as tern's: the members, each with how full its
    /// context is and whether its /context was asked; the picked one's last
    /// table, brought to now, a row and a bar a category.
    fn draw_context(&self, f: &mut Frame, area: Rect) {
        let dim = Style::default().fg(Color::DarkGray);
        let block = Block::default().borders(Borders::ALL).title(" Context ").title_bottom(Line::styled(" ↑↓ pick · Enter asks again · Esc closes ", dim));
        f.render_widget(Clear, area);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let [left, right] = Layout::horizontal([Constraint::Percentage(34), Constraint::Percentage(66)]).areas(inner);
        let members: Vec<&Agent> = self.agents.iter().filter(|a| !a.removed).collect();
        let picked = members.iter().position(|a| a.name == self.context_pick).unwrap_or(0);
        let rows: Vec<Line> = members
            .iter()
            .enumerate()
            .map(|(n, a)| {
                let mut spans = vec![Span::styled(format!("@{}", a.name), Style::default().fg(name_color(&a.name)).add_modifier(Modifier::BOLD))];
                if a.window > 0 {
                    spans.push(Span::styled(format!("  {}", of_window(a)), dim));
                }
                if a.context_waits() {
                    spans.push(Span::styled("  asked", Style::default().fg(Color::Cyan)));
                }
                let line = Line::from(spans);
                if n == picked { line.patch_style(Modifier::REVERSED) } else { line }
            })
            .collect();
        f.render_widget(Paragraph::new(rows).block(Block::default().borders(Borders::RIGHT).border_style(dim)), left);
        let Some(a) = members.get(picked) else { return };
        // an OpenAI member's: its last request's tokens (task 992)
        let requested = requested(a, self.route(a));
        let saved = self.usages.get(&a.name).or(requested.as_ref());
        let mut lines = Vec::new();
        let wait = match a.status {
            // an OpenAI member's context is its session's, kept across a restart
            Status::NotStarted | Status::Exited if a.harness != harness::Kind::OpenAi => Some(format!("@{} is not running: it has no context", a.name)),
            _ if saved.is_some() => None,
            _ if a.harness == harness::Kind::OpenAi => Some(unmeasured(a)),
            _ if a.window > 0 => Some(format!("{} tokens; its table by category comes once @{}'s turn ends", of_window(a), a.name)),
            _ => Some(format!("its table by category comes once @{}'s turn ends", a.name)),
        };
        if let Some(w) = wait {
            lines.push(Line::styled(w, dim));
            lines.push(Line::raw(""));
        }
        if let Some(u) = saved.map(|u| live(u, a.context)) {
            let (size, model, cache) = u.heading();
            lines.push(Line::from(vec![Span::styled(size, dim), Span::raw("  "), Span::styled(model.to_owned(), Modifier::BOLD)]));
            if let Some(cache) = cache {
                lines.push(Line::styled(cache, dim));
            }
            const TONES: [Color; 5] = [Color::Cyan, Color::Green, Color::Yellow, Color::Red, Color::Magenta];
            let mut large = 0;
            let bar_w = (right.width as usize).saturating_sub(40).clamp(4, 30);
            for (c, n, share) in &u.rows {
                let color = match c.as_str() {
                    "Free space" | "Autocompact buffer" => Color::DarkGray,
                    _ if *share < 1.0 => Color::DarkGray,
                    _ => {
                        large += 1;
                        TONES[(large - 1) % TONES.len()]
                    }
                };
                lines.push(Line::from(vec![
                    Span::raw(format!("{c:<22}")),
                    Span::styled(format!("{:>7} {share:>5.1}%  ", k(*n)), dim),
                    Span::styled("█".repeat(((share / 100.0).clamp(0.0, 1.0) * bar_w as f64).round() as usize), Style::default().fg(color)),
                ]));
            }
        }
        f.render_widget(Paragraph::new(lines), right.inner(ratatui::layout::Margin { horizontal: 1, vertical: 0 }));
    }

    fn draw_input(&self, f: &mut Frame, area: Rect, rows: Vec<String>, cursor: (usize, usize)) {
        let [rule, area] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(area);
        // whom it goes to is the bar's under it; a reply's, its post's writer
        let to = self.replying().map_or(String::new(), |e| format!(" reply to @{} ", e.who));
        let dash = "─".repeat((rule.width as usize).saturating_sub(to.chars().count() + 1));
        let dim = Style::default().fg(Color::DarkGray);
        f.render_widget(Paragraph::new(Line::from(vec![Span::styled(dash, dim), Span::styled(to, Style::default().fg(Color::Cyan))])), rule);
        // a terminal too short to leave it a row under its rule
        if area.height == 0 {
            return;
        }
        // keep the cursor's row in view
        let h = area.height as usize;
        let top = (cursor.1 + 1).saturating_sub(h);
        let gh = self.gh_refs.borrow();
        let mut lines: Vec<Line> = rows
            .into_iter()
            .enumerate()
            .skip(top)
            .take(h)
            .map(|(n, r)| {
                let head = if n == 0 { Span::styled("> ", Style::default().fg(Color::Cyan)) } else { Span::raw("  ") };
                // a picked reference stands out in its kind's colour, as tern's
                let mut spans = vec![head];
                let mut at = 0;
                for (from, to, scheme, n) in refs::tokens(&r) {
                    spans.push(Span::raw(r[at..from].to_owned()));
                    spans.push(Span::styled(r[from..to].to_owned(), ref_style(refs::style(scheme, n, &gh.refs))));
                    at = to;
                }
                spans.push(Span::raw(r[at..].to_owned()));
                Line::from(spans)
            })
            .collect();
        drop(gh);
        // what a member thinks the person writes next, dim, for Tab
        // a reply's, what its member thinks the person answers
        let ghost = match self.replying() {
            Some(e) => {
                let theirs = format!("@{} ", e.who);
                self.ghosts.iter().find_map(|g| g.strip_prefix(&theirs))
            }
            None => self.ghosts.last().map(String::as_str),
        };
        if let (true, Some(g), Some(line)) = (self.input.is_empty(), ghost, lines.first_mut()) {
            line.spans.push(Span::styled(format!("{g}  ⇥"), dim));
        }
        // the rest of a message sent before, dim after the caret: its line
        if let (Some(g), Some(line)) = (self.history_ghost().and_then(|g| g.lines().next()), lines.get_mut(cursor.1 - top)) {
            line.spans.push(Span::styled(g.to_owned(), dim));
        }
        f.render_widget(Paragraph::new(lines), area);
        if self.detail.is_none() {
            f.set_cursor_position(Position::new(area.x + 2 + cursor.0 as u16, area.y + (cursor.1 - top) as u16));
        }
    }

    /// What a restart is at, if one is building, waiting or to be run.
    fn restart_label(&self) -> Option<(String, Style)> {
        if self.building {
            return Some(("⟳ Building".into(), Style::default().fg(Color::Yellow)));
        }
        if self.waiting {
            let busy: Vec<String> =
                self.agents.iter().filter(|a| !a.removed && matches!(a.status, Status::Working | Status::Asking)).map(|a| format!("@{}", a.name)).collect();
            return Some((format!("⟳ Restart waits for {}", busy.join(" ")), Style::default().fg(Color::Yellow)));
        }
        self.stale.map(|s| (format!("⟳ {s}"), Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)))
    }

    /// Who the message being written goes to, as the rule above it says:
    /// none for a command.
    fn recipients(&self) -> Option<String> {
        let text = self.input.text();
        if text.starts_with('/') {
            return None;
        }
        let (urgent, body) = match text.strip_prefix('!') {
            Some(b) => (true, b),
            None => (false, text),
        };
        let mut named = Vec::new();
        for_each_mention(body, |n| named.push(n.to_owned()));
        let verb = if urgent && !named.is_empty() { "interrupts" } else { "→" };
        if named.is_empty() || named.iter().any(|n| n == "all") {
            return Some(format!("{verb} everyone"));
        }
        let members: Vec<String> = named.iter().filter(|n| self.agents.iter().any(|a| !a.removed && a.name == **n)).map(|n| format!("@{n}")).collect();
        Some(if members.is_empty() { format!("→ no one: no member is named @{}", named[0]) } else { format!("{verb} {}", members.join(" ")) })
    }

    /// The members (and `@all`) whose name starts with the `@name` the
    /// cursor ends, with what each is doing: ↑↓ pick one for Tab or Enter.
    fn mentions(&self) -> Vec<(String, String)> {
        let w = self.input.word();
        let Some(typed) = w.strip_prefix('@').or_else(|| w.strip_prefix("!@")) else { return Vec::new() };
        let mut out: Vec<(String, String)> =
            self.agents.iter().filter(|a| !a.removed && a.name.starts_with(typed)).map(|a| (format!("@{}", a.name), activity(a))).collect();
        if "all".starts_with(typed) {
            out.push(("@all".into(), "everyone".into()));
        }
        out
    }

    /// Has gh read the CI run `args` name after `after`, for the background
    /// shell `r` that waits on it.
    fn read_run(&self, r: String, args: Vec<String>, after: Duration) {
        let Some(tx) = self.tx.clone() else { return };
        let root = self.paths.root.clone();
        let _ = thread::Builder::new().name("run".into()).spawn(move || {
            thread::sleep(after);
            let out =
                std::process::Command::new("gh").args(&args).current_dir(&root).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output();
            let jobs = out.ok().and_then(|o| String::from_utf8(o.stdout).ok()).and_then(|o| ci::read(&o));
            let _ = tx.send(Ev::Run(r, args, jobs));
        });
    }

    /// What `#word` offers: the board's tasks, the repository's pull
    /// requests and issues, the recent messages. The first `#` starts gh's
    /// read in the background; its list joins once read.
    fn hashes(&self) -> Vec<(String, String)> {
        let Some(typed) = self.input.word().strip_prefix('#') else { return Vec::new() };
        self.read_refs();
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let messages: Vec<(i64, String, String)> = self
            .entries
            .iter()
            .rev()
            .filter(|e| e.post > 0 && matches!(e.kind, Kind::Post { .. } | Kind::Mine))
            .take(50)
            .map(|e| {
                let body = e.text.strip_prefix('[').and_then(|t| t.split_once("] ")).map_or(e.text.as_str(), |(_, b)| b);
                (e.post, e.who.clone(), body.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().to_owned())
            })
            .collect();
        let now = chrono::Utc::now().timestamp();
        refs::items(typed, self.after_re(), &refs::board_tasks(&board), &self.gh_refs.borrow().refs, &messages, now)
    }

    /// Starts gh's read of the pull requests and issues in the background,
    /// unless it is fresh or under way.
    fn read_refs(&self) {
        if let Some(tx) = &self.tx
            && self.gh_refs.borrow().wants_read()
        {
            self.gh_refs.borrow_mut().reading = true;
            let (tx, root) = (tx.clone(), self.paths.root.clone());
            let _ = thread::Builder::new().name("refs".into()).spawn(move || {
                let _ = tx.send(Ev::Refs(refs::read(&root)));
            });
        }
    }

    /// Whether "re " comes just before the word being written: "re #" is
    /// a reply, to a message nearly always.
    fn after_re(&self) -> bool {
        let before = &self.input.text()[..self.input.cursor() - self.input.word().len()];
        before.to_lowercase().strip_suffix("re ").is_some_and(|b| b.is_empty() || b.ends_with(char::is_whitespace))
    }

    /// The rest of the newest message the person sent that starts with what
    /// is typed (omp's predict), while the caret is at its end and nothing
    /// else offers a completion.
    fn history_ghost(&self) -> Option<&str> {
        let typed = self.input.text();
        if typed.is_empty() || self.input.cursor() < typed.len() || self.input.all() || self.searching.is_some() || self.replying().is_some() {
            return None;
        }
        if !self.list().is_empty() {
            return None;
        }
        self.sent.iter().rev().find(|s| s.len() > typed.len() && s.starts_with(typed)).map(|s| &s[typed.len()..])
    }

    /// The list above the message line: the commands, else the members,
    /// else what `#` offers.
    fn list(&self) -> Vec<(String, String)> {
        if self.searching.is_some() {
            return self
                .found()
                .into_iter()
                .map(|i| {
                    let lines = self.sent[i].lines().count();
                    let more = if lines > 1 { format!("+{} lines", lines - 1) } else { String::new() };
                    (self.sent[i].lines().next().unwrap_or_default().to_owned(), more)
                })
                .collect();
        }
        // a pull request or issue written out, not picked, gets its state's colour too
        if refs::on_github(self.input.text()) {
            self.read_refs();
        }
        let commands = self.commands();
        if commands.is_empty() {
            let mentions = self.mentions();
            return if mentions.is_empty() { self.hashes() } else { mentions };
        }
        commands.into_iter().map(|(c, w)| (c.to_owned(), w.to_owned())).collect()
    }

    /// Completes the item picked in the list. On Enter, an item already
    /// written whole (or a command that takes nothing) is left to send:
    /// returns false then.
    fn complete(&mut self, enter: bool) -> bool {
        // Ctrl+R's pick goes in the message line whole, to edit or send
        if self.searching.is_some() {
            let found = self.found();
            let Some(&i) = found.get(self.pick.min(found.len().saturating_sub(1))) else { return false };
            self.pick = 0;
            self.searching = None;
            self.input.set(self.sent[i].clone());
            return true;
        }
        let list = self.list();
        let Some((item, _)) = list.get(self.pick.min(list.len().saturating_sub(1))) else { return false };
        let moved = self.pick > 0;
        self.pick = 0;
        // "#2841" written whole: Enter sends it unless the list's first is
        // that number, or ↑↓ picked another
        if let Some(n) = self.input.word().strip_prefix('#').filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            && enter
            && !moved
            && !refs::names(item, n)
        {
            return false;
        }
        if item.starts_with('/') {
            let name = item.split(' ').next().unwrap_or(item);
            if enter && (!item.contains(' ') || self.input.text() == name) {
                self.input.set(name.to_owned());
                return false;
            }
            self.input.set(format!("{name} "));
        } else {
            // "!@bo" keeps its "!"
            let w = self.input.word();
            let bang = if w.starts_with('!') { "!" } else { "" };
            if enter && w.trim_start_matches('!') == item {
                return false;
            }
            // "re #" and a message: re://2841 says the reply itself
            if item.starts_with("re://") && self.after_re() {
                let start = self.input.cursor() - w.len() - "re ".len();
                let at = self.input.text()[..start].encode_utf16().count();
                let cursor = self.input.text()[..self.input.cursor()].encode_utf16().count();
                self.input.edit(at, at + 3, "", cursor - 3);
            }
            self.input.replace_word(&format!("{bang}{} ", refs::shown(item)));
        }
        true
    }

    /// What Ctrl+R's query finds in what was sent: each message with every
    /// word of it, in any case, newest first.
    fn found(&self) -> Vec<usize> {
        let words: Vec<String> = self.input.text().split_whitespace().map(str::to_lowercase).collect();
        (0..self.sent.len())
            .rev()
            .filter(|&i| {
                let sent = self.sent[i].to_lowercase();
                words.iter().all(|w| sent.contains(w.as_str()))
            })
            .collect()
    }

    /// The commands that start with what is typed, while only a `/word` is:
    /// ↑↓ pick one for Tab or Enter.
    fn commands(&self) -> Vec<(&'static str, &'static str)> {
        let t = self.input.text();
        if !t.starts_with('/') || t.contains([' ', '\n']) {
            return Vec::new();
        }
        COMMANDS.iter().copied().filter(|(c, _)| c.starts_with(t)).collect()
    }

    fn draw_stream(&self, f: &mut Frame, area: Rect) {
        let (lines, buttons) = self.stream_rows(area.height as usize, area.width as usize);
        f.render_widget(Paragraph::new(lines), area);
        // a card's head opens it, or closes it, and its buttons click, as tern's
        for (row, x, w, m) in buttons {
            let x = x.min(area.width);
            self.hit(Rect { x: area.x + x, y: area.y + row as u16, width: w.min(area.width - x), height: 1 }, m);
        }
    }

    /// Nothing said yet: the stream holds only collab's intro, so both
    /// screens show the welcome in its place; any other line, as /help's
    /// answer, ends it. A release's notes or an installed update do not:
    /// they show under it (semih #5138).
    fn first_screen(&self) -> bool {
        self.entries.iter().all(|e| e.who == SYSTEM && e.kind == Kind::Info && (e.text.starts_with("collab for ") || is_update(e)))
    }

    /// While the welcome's logo blooms, how many of its dots show.
    fn blooming(&self) -> Option<usize> {
        // past the first screen, its first entry that is no intro ends this at once
        if !self.first_screen() {
            return None;
        }
        let intro = self.entries.iter().find(|e| e.who == SYSTEM && e.text.starts_with("collab for "))?;
        let shown = logo_shown(intro.since.elapsed().as_millis());
        (shown <= include_str!("tui/logo.svg").matches("<circle").count()).then_some(shown)
    }

    /// Whether `a` takes the user's message to no one, to plan it: an
    /// advisor in the group whose process has not ended.
    fn plans(&self, a: &Agent) -> bool {
        !a.removed && a.status != Status::Exited && self.hub.role(&a.name) == Some(Role::Advisor)
    }

    /// What a message to no one wakes, as on_post wakes it: the advisors
    /// when the group has one that runs, else everyone.
    fn wakes(&self) -> &'static str {
        if self.agents.iter().any(|a| self.plans(a)) {
            "a message wakes the advisor, who plans it; @name only that member"
        } else {
            "a message wakes everyone, @name only that member"
        }
    }

    /// The welcome as tern draws it, in the middle of the stream: Collab,
    /// the version, the members, a tip.
    fn welcome_lines(&self, height: usize) -> Vec<Line<'static>> {
        let names: Vec<String> = self.agents.iter().filter(|a| !a.removed).map(|a| format!("@{}", a.name)).collect();
        // collab's mark above, in the screen's blue, when the room is there
        let mark = logo(self.blooming().unwrap_or(usize::MAX));
        let mark = if height >= mark.len() + 12 { mark } else { Vec::new() };
        let gap = if mark.is_empty() { None } else { Some(Line::default()) };
        let body: Vec<Line<'static>> = mark.into_iter().chain(gap).chain(big_name()).collect();
        let body = [
            body,
            vec![
                Line::styled(format!("v{}", env!("CARGO_PKG_VERSION")), Style::default().add_modifier(Modifier::DIM)),
                Line::default(),
                Line::styled(names.join("  "), Style::default().fg(Color::Cyan)),
                Line::styled(format!("{} · /help", self.wakes()), Style::default().add_modifier(Modifier::DIM)),
            ],
        ]
        .concat();
        let news: Vec<Line<'static>> =
            self.entries.iter().filter(|e| is_update(e)).map(|e| Line::styled(e.text.clone(), Style::default().add_modifier(Modifier::DIM))).collect();
        let mut lines = vec![Line::default(); height.saturating_sub(body.len() + news.len() * 2) / 2];
        lines.extend(body.into_iter().map(Line::centered));
        for line in news {
            lines.push(Line::default());
            lines.push(line.centered());
        }
        lines
    }

    /// The stream's lines for an area `height` rows high: the newest, or
    /// the selected entry and what precedes it, then a line saying how many
    /// newer ones are below.
    #[cfg(test)]
    fn stream_lines(&self, height: usize, width: usize) -> Vec<Line<'static>> {
        self.stream_rows(height, width).0
    }

    /// The stream's lines, and the buttons in them: each one's row, where
    /// it starts, how wide, what its click sends.
    fn stream_rows(&self, height: usize, width: usize) -> (Vec<Line<'static>>, Vec<term::Button>) {
        if self.first_screen() {
            return (self.welcome_lines(height), Vec::new());
        }
        let who_w = self.agents.iter().map(|a| a.name.len()).chain([self.opts.human.len(), SYSTEM.len()]).max().unwrap_or(6);
        let prefix_w = 6 + who_w + 3; // "HH:MM " + who + " ◆ "
        let body_w = width.saturating_sub(prefix_w).max(10);
        let shown: Vec<usize> = (0..self.entries.len()).filter(|&i| self.visible(&self.entries[i])).collect();
        let Some(&newest) = shown.last() else { return (Vec::new(), Vec::new()) };
        let at = |i: usize| shown.partition_point(|&s| s < i);
        // lifted by the wheel, the stream stays on the entry it ended at:
        // what comes in does not move it, nor a click on what shows
        let lift = self.lift.get();
        if lift > 0 {
            let last = self.view.get().filter(|&v| v <= newest).unwrap_or(newest);
            let room = height.saturating_sub(1);
            let (mut lines, mut buttons, _) = self.rows_from(last, 0, room + lift, width, who_w, body_w);
            // never above the stream's first row
            let lift = lift.min(lines.len().saturating_sub(room));
            lines.truncate(lines.len() - lift);
            buttons.retain(|b| b.0 < lines.len());
            // a selection out of it, as a toast's click makes, brings the view to it
            let shows = self.sel.is_none_or(|s| buttons.iter().any(|b| matches!(&b.3, tsp::Msg::Goto(i) if *i == s)));
            self.lift.set(if shows { lift } else { 0 });
            if lift > 0 && shows {
                let newer = shown.len() - 1 - at(last);
                let below = if newer > 0 { format!("{newer} newer") } else { "more".to_owned() };
                lines.push(Line::styled(format!("   ↓ {below} below: Esc returns to the end"), Style::default().fg(Color::Cyan)));
                return (lines, buttons);
            }
        }
        // the stream ends where it was last drawn while the selection is
        // in it, as a click leaves it; else at the selection, or the end
        let mut last = match self.sel {
            None => newest,
            Some(s) => self.view.get().filter(|&v| v >= s && v <= newest).unwrap_or(s),
        };
        let mut drawn = self.rows_from(last, shown.len() - 1 - at(last), height, width, who_w, body_w);
        // the selection above it: the view goes back an entry at a time
        // till it shows whole
        while let (Some(s), false) = (self.sel, drawn.2) {
            if last <= s {
                break;
            }
            last = shown[at(last) - 1];
            drawn = self.rows_from(last, shown.len() - 1 - at(last), height, width, who_w, body_w);
        }
        // room left under it: newer entries fill it, while the selection stays whole
        while drawn.0.len() < height && last < newest {
            let next = shown[at(last) + 1];
            let more = self.rows_from(next, shown.len() - 1 - at(next), height, width, who_w, body_w);
            if self.sel.is_some() && !more.2 {
                break;
            }
            (last, drawn) = (next, more);
        }
        self.view.set(Some(last));
        (drawn.0, drawn.1)
    }

    /// The stream ending at entry `last`, `newer` shown entries after it:
    /// its lines, `height` at most, their buttons, and whether the selected
    /// entry shows whole in them.
    fn rows_from(&self, last: usize, newer: usize, height: usize, width: usize, who_w: usize, body_w: usize) -> (Vec<Line<'static>>, Vec<term::Button>, bool) {
        // the "newer" line takes a row of its own, under the last entry
        let room = height.saturating_sub((newer > 0) as usize);
        let mut sel_at = None;
        let mut blocks: Vec<(Vec<Line>, Vec<term::Button>)> = Vec::new();
        let mut used = 0;
        let mut walk = (0..self.entries.len().min(last + 1)).rev().filter(|&i| self.visible(&self.entries[i])).peekable();
        while used < room {
            let Some(ix) = walk.next() else { break };
            let (mut lines, mut buttons) = self.block(ix, &mut walk, self.sel, who_w, body_w);
            // a click anywhere else on it selects it, as Shift+↑ would
            let rest = (0..lines.len()).map(|row| (row, 0, u16::MAX, tsp::Msg::Goto(ix)));
            buttons.splice(0..0, rest);
            // the selected entry stands out across the stream's width
            if Some(ix) == self.sel {
                for l in &mut lines {
                    l.spans.push(Span::raw(" ".repeat(width.saturating_sub(l.width()))));
                    l.style = l.style.bg(SELECTED);
                }
            }
            // the selection in it, maybe in a rail's run: how far up from
            // the bottom its first line is
            if self.sel.is_some_and(|s| s <= ix && walk.peek().is_none_or(|&p| s > p)) {
                sel_at = Some(used + lines.len());
            }
            // a blank line where another starts, so each one's turn reads apart
            if walk.peek().is_some_and(|&p| self.entries[p].who != self.entries[ix].who) {
                lines.insert(0, Line::default());
                buttons.iter_mut().for_each(|b| b.0 += 1);
            }
            used += lines.len();
            blocks.push((lines, buttons));
        }
        let mut lines = Vec::with_capacity(used);
        let mut heads = Vec::with_capacity(blocks.len());
        for (block, buttons) in blocks.into_iter().rev() {
            heads.extend(buttons.into_iter().map(|(row, x, w, m)| (lines.len() + row, x, w, m)));
            lines.extend(block);
        }
        if lines.len() > room {
            let cut = lines.len() - room;
            lines.drain(..cut);
            heads = heads.into_iter().filter(|b| b.0 >= cut).map(|(row, x, w, m)| (row - cut, x, w, m)).collect();
        }
        if newer > 0 {
            lines.push(Line::styled(format!("   ↓ {newer} newer: Esc returns to the end"), Style::default().fg(Color::Cyan)));
        }
        (lines, heads, sel_at.is_some_and(|up| up <= room))
    }

    /// Entry `ix`'s block, as the stream draws it, and its buttons; a run
    /// it ends takes the entries before it from `earlier`, shown ones
    /// newest first: collab's quiet notices are one rail, as tern's, and so
    /// are a member's thoughts in a row.
    fn block<I: Iterator<Item = usize>>(
        &self,
        ix: usize,
        earlier: &mut std::iter::Peekable<I>,
        sel: Option<usize>,
        who_w: usize,
        body_w: usize,
    ) -> (Vec<Line<'static>>, Vec<term::Button>) {
        let e = &self.entries[ix];
        let joins = |p: &Entry| match e.kind {
            Kind::Notice => p.kind == Kind::Notice && !self.boxed(p),
            _ => p.kind == Kind::Thinking && p.agent == e.agent,
        };
        if !(matches!(e.kind, Kind::Notice if !self.boxed(e)) || e.kind == Kind::Thinking) {
            return self.entry_lines(ix, Some(ix) == sel, who_w, body_w);
        }
        let mut run = vec![ix];
        while let Some(p) = earlier.next_if(|&p| joins(&self.entries[p])) {
            run.push(p);
        }
        run.reverse();
        if e.kind == Kind::Notice { self.rail_lines(&run, sel, who_w, body_w) } else { self.thought_lines(&run, sel, who_w, body_w) }
    }

    /// Entry `ix`'s lines and their buttons.
    fn entry_lines(&self, ix: usize, selected: bool, who_w: usize, body_w: usize) -> (Vec<Line<'static>>, Vec<term::Button>) {
        let e = &self.entries[ix];
        match e.kind {
            // a run of calls as tern's trace, a call as its card; the
            // head opens either
            Kind::Tool(state) => {
                let open = self.opened.contains(&ix);
                let lines = if e.run > 0 && self.filter == Filter::All {
                    self.run_lines(ix, e, state, selected, who_w, body_w)
                } else {
                    self.tool_lines(ix, e, state, selected, who_w, body_w)
                };
                (lines, vec![(0, 0, u16::MAX, tsp::Msg::Unfold(ix, !open))])
            }
            _ => match self.special_lines(ix, e, selected, who_w, body_w) {
                Some(block) => block,
                None => {
                    let open = self.opened.contains(&ix);
                    let (mut lines, rest) = self.render_entry(e, selected, open, who_w, body_w);
                    let (more, mut buttons) = self.post_extras(ix, e, &mut lines, body_w);
                    lines.extend(more);
                    // a cut one opens whole on a click on its head or its
                    // "… N lines" line, and folds again on its head
                    if open || rest.is_some() {
                        buttons.extend([0].into_iter().chain(rest).map(|row| (row, 0, u16::MAX, tsp::Msg::Unfold(ix, !open))));
                    }
                    (lines, buttons)
                }
            },
        }
    }

    /// Entry `e`'s lines, whole when `open`, and the row of its "… N lines"
    /// line when it was cut.
    fn render_entry(&self, e: &Entry, selected: bool, open: bool, who_w: usize, body_w: usize) -> (Vec<Line<'static>>, Option<usize>) {
        let (mark, style, max_lines) = match e.kind {
            Kind::Mine => ("▶", Style::default().fg(Color::Cyan), 20),
            Kind::Post { to_me: true } => ("◆", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD), 20),
            Kind::Post { to_me: false } => ("◆", Style::default().fg(Color::Yellow), 20),
            Kind::Notice => ("◆", Style::default().fg(Color::DarkGray), 2),
            Kind::Text => (" ", Style::default(), 8),
            Kind::Thinking => ("∴", Style::default().fg(Color::DarkGray).add_modifier(Modifier::ITALIC), 1),
            Kind::Tool(ToolState::Running) => ("⚙", Style::default().fg(Color::Gray), 1),
            Kind::Tool(ToolState::Ok) => ("✓", Style::default().fg(Color::DarkGray), 1),
            Kind::Tool(ToolState::Failed) => ("✗", Style::default().fg(Color::Red), 1),
            Kind::Ask(AskState::Pending) => ("?", Style::default().fg(Color::Black).bg(Color::Magenta), 3),
            Kind::Ask(AskState::Allowed) => ("✓", Style::default().fg(Color::Magenta), 1),
            Kind::Ask(AskState::Denied) => ("✗", Style::default().fg(Color::Magenta), 1),
            Kind::Ask(AskState::Withdrawn) => ("·", Style::default().fg(Color::DarkGray), 1),
            Kind::Info => ("ℹ", Style::default().fg(Color::Blue), 20),
            Kind::Error => ("!", Style::default().fg(Color::Red), 6),
        };
        let text = match e.kind {
            Kind::Tool(_) if e.run > 0 && self.filter == Filter::All => format!("+{} · {}", e.run, e.text),
            _ => e.text.clone(),
        };
        let max_lines = if open {
            usize::MAX
        } else if e.fold {
            1
        } else {
            max_lines
        };
        // only the mark carries the color: messages read in the plain
        // color, a member's own talk a step quieter
        let body = match e.kind {
            Kind::Mine | Kind::Post { .. } | Kind::Ask(AskState::Pending) => Style::default(),
            Kind::Text => Style::default().fg(Color::Gray),
            _ => style,
        };
        // what people write is markdown; the rest is shown as it is. Each
        // line written makes one shown line or more, so past the first
        // `max_lines` nothing can show: a long text costs no more (one line
        // over, so the cut still gets its "… N lines")
        let keep = max_lines.saturating_add(1);
        // a fence line (```) shows nothing, so a cut text may render short:
        // whether it was cut decides the mark, not only the count
        let mut cut = false;
        let mut head = |t: &'_ str| -> String {
            let h = head_lines(t, keep);
            cut |= h.len() < t.len();
            h.to_owned()
        };
        let mut wrapped: Vec<md::MdLine> = match e.kind {
            // a post's "[kind]" gets a line of its own when a block follows
            Kind::Post { .. } if md::starts_with_block(&e.detail) && text.ends_with(e.detail.as_str()) => {
                let kind = text[..text.len() - e.detail.len()].trim_end();
                md::render(&format!("{kind}\n{}", head(&e.detail)), body_w, body)
            }
            Kind::Mine | Kind::Post { .. } | Kind::Text => md::render(&head(&text), body_w, body),
            _ => wrap(&head(&text), body_w).into_iter().map(|l| vec![Span::styled(l, body)]).collect(),
        };
        // what was cut says how long the whole is, on a line of its own
        let rest = (wrapped.len() > max_lines || cut).then(|| {
            wrapped.truncate(max_lines);
            // no blank line the cut left between it and the text
            while wrapped.len() > 1 && wrapped.last().is_some_and(|l| l.iter().all(|s| s.content.trim().is_empty())) {
                wrapped.pop();
            }
            let more = match text.lines().count() {
                n @ 2.. => format!("… {n} lines in all: a click opens them"),
                _ => "… a click opens the rest".to_owned(),
            };
            wrapped.push(vec![Span::styled(more, Style::default().fg(Color::DarkGray))]);
            wrapped.len() - 1
        });
        let head_style = if selected { Style::default().add_modifier(Modifier::REVERSED) } else { Style::default().fg(Color::DarkGray) };
        let who_style = if selected { head_style } else { Style::default().fg(name_color(&e.who)).add_modifier(Modifier::BOLD) };
        let mut out = Vec::with_capacity(wrapped.len());
        for (n, l) in wrapped.into_iter().enumerate() {
            let mut spans = Vec::with_capacity(4);
            if n == 0 {
                spans.push(Span::styled(format!("{} ", e.at), head_style));
                spans.push(Span::styled(format!("{:<who_w$}", e.who), who_style));
                spans.push(Span::styled(format!(" {mark} "), style));
            } else if e.kind == (Kind::Post { to_me: true }) {
                // a bar down the whole post, so a mention of the user stands out
                spans.push(Span::raw(" ".repeat(6 + who_w + 1)));
                spans.push(Span::styled("▌ ", Style::default().fg(Color::Yellow)));
            } else {
                spans.push(Span::raw(" ".repeat(6 + who_w + 3)));
            }
            spans.extend(l);
            out.push(Line::from(spans));
        }
        // an edit shows its first changed lines; Enter opens them all
        let indent = " ".repeat(6 + who_w + 3);
        let lang = crate::syntax::lang(tsp::tool_line(&e.text).target);
        for (mark, l) in e.diff.iter().take(DIFF_LINES) {
            let l: String = l.chars().take(body_w.saturating_sub(2)).collect();
            let mut line = diff_line(*mark, l, body_w, lang);
            line.spans.insert(0, Span::raw(indent.clone()));
            out.push(line);
        }
        if e.diff.len() > DIFF_LINES {
            let more = format!("{indent}… {} more lines: Enter opens the whole change", e.diff.len() - DIFF_LINES);
            out.push(Line::styled(more, Style::default().fg(Color::DarkGray)));
        }
        (out, rest)
    }
}

/// How many changed lines an edit shows in the stream.
const DIFF_LINES: usize = 10;

/// Unchanged lines of the file shown on each side of a change.
const CONTEXT: usize = 2;

/// What a line of an edit's diff is.
#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
enum Mark {
    /// Where the change is in the file: "@@ line N".
    At,
    /// An unchanged line around the change.
    Same,
    Del,
    Add,
}

impl Mark {
    /// A patch row's mark ('-', '+', else context).
    fn of(c: char) -> Mark {
        match c {
            '-' => Mark::Del,
            '+' => Mark::Add,
            _ => Mark::Same,
        }
    }
}

/// The lines an Edit, MultiEdit or Write call removes and adds. The lines
/// its old and new text share at the start and the end are left out: they
/// are context, not change. When the file holds the change's text, the
/// change starts with its line number and has a few of the file's lines
/// around it.
fn edit_diff(tool: &str, input: &Value) -> Vec<(Mark, String)> {
    // only an edit is placed in its file: any other call reads nothing here
    let file = match tool {
        "Edit" | "MultiEdit" => input["file_path"].as_str().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default(),
        _ => String::new(),
    };
    let lines: Vec<&str> = file.lines().collect();
    let mut out = Vec::new();
    let mut add = |old: &str, new: &str| {
        let (o, n): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
        let head = o.iter().zip(&n).take_while(|(a, b)| a == b).count();
        let tail = o[head..].iter().rev().zip(n[head..].iter().rev()).take_while(|(a, b)| a == b).count();
        let (del, ins) = (&o[head..o.len() - tail], &n[head..n.len() - tail]);
        // the file holds the old text, or the new one if the edit ran before
        // its call reached us: the changed lines start `head` lines into it
        let at = [(old, del.len()), (new, ins.len())]
            .into_iter()
            .filter(|(s, _)| !s.is_empty())
            .find_map(|(s, len)| file.find(s).map(|b| (file[..b].matches('\n').count() + head, len)));
        let ctx = |from: usize, to: usize| lines[from.min(lines.len())..to.min(lines.len())].iter().map(|l| (Mark::Same, (*l).to_owned()));
        if let Some((start, _)) = at {
            out.push((Mark::At, format!("@@ line {}", start + 1)));
            out.extend(ctx(start.saturating_sub(CONTEXT), start));
        }
        out.extend(del.iter().map(|l| (Mark::Del, (*l).to_owned())));
        out.extend(ins.iter().map(|l| (Mark::Add, (*l).to_owned())));
        if let Some((start, len)) = at {
            out.extend(ctx(start + len, start + len + CONTEXT));
        }
    };
    let text = |v: &Value, k: &str| v[k].as_str().unwrap_or_default().to_owned();
    match tool {
        "Edit" => add(&text(input, "old_string"), &text(input, "new_string")),
        "MultiEdit" => {
            for e in input["edits"].as_array().into_iter().flatten() {
                add(&text(e, "old_string"), &text(e, "new_string"));
            }
        }
        // the file is the content: its lines are numbered from 1
        "Write" => {
            add("", &text(input, "content"));
            out.insert(0, (Mark::At, "@@ line 1".into()));
        }
        _ => {}
    }
    out
}

/// The running collab's file, when it is this project's own build
/// (`root/target/...`, with a Cargo.toml): /restart builds it first.
fn own_build(root: &Path) -> Option<std::path::PathBuf> {
    let exe = crate::paths::exe().ok()?;
    (exe.starts_with(root.join("target")) && root.join("Cargo.toml").is_file()).then_some(exe)
}

/// What member `name` has spent in all.
fn spent_by(agents: &[Agent], name: &str) -> Option<f64> {
    agents.iter().find(|a| a.name == name).map(Agent::cost)
}

/// The member a notice of collab's is about: its actor, or the @name it
/// starts with in a notice from before collab kept that.
fn actor(p: &Posted) -> Option<&str> {
    p.about.actor.as_deref().or_else(|| p.body.strip_prefix('@')?.split_once(' ').map(|(who, _)| who))
}

/// Keeps what a task's requests used, one metric each, the same for every
/// harness; none when it made no request (task 952).
fn used(hub: &Hub, task: i64, [n, input, cached, output]: [u64; 4]) -> stoolap::Result<()> {
    if n == 0 {
        return Ok(());
    }
    let input = (input, Some("cache reads and writes in it"));
    for (name, (v, note)) in [("requests", (n, None)), ("tokens_input", input), ("tokens_cached", (cached, None)), ("tokens_output", (output, None))] {
        hub.add_metric(task, SYSTEM, name, v as f64, None, None, note)?;
    }
    Ok(())
}

/// `git diff --shortstat`'s "3 files changed, 184 insertions(+), 41
/// deletions(-)" as "+184 −41"; None for no change.
fn shortstat(s: &str) -> Option<String> {
    let count = |what: &str| s.split(", ").find(|p| p.contains(what)).and_then(|p| p.trim().split(' ').next()?.parse::<u64>().ok()).unwrap_or(0);
    let (add, del) = (count("insertion"), count("deletion"));
    (add + del > 0).then(|| format!("+{add} −{del}"))
}

/// A line of the task board ("task 4 (@bob, in review by @carol) title"):
/// its id, who has it ("open", "@bob", "@bob, in review by @carol") and its title.
fn board_item(line: &str) -> Option<(&str, &str, &str)> {
    let (id, rest) = line.strip_prefix("task ")?.split_once(" (")?;
    let (state, title) = rest.split_once(") ")?;
    Some((id, state, title))
}

/// A board title's "[part of 44] " taken off: the task it is part of, and the title.
fn part_of(title: &str) -> (Option<&str>, &str) {
    title.strip_prefix("[part of ").and_then(|t| t.split_once("] ")).map_or((None, title), |(p, t)| (Some(p), t))
}

/// A line of the board for an open poll ("poll 3 (open, 1 of 3 voted)
/// question"): its id, "1/3" and its question.
fn poll_item(line: &str) -> Option<(&str, String, &str)> {
    let (id, rest) = line.strip_prefix("poll ")?.split_once(" (open, ")?;
    let (voted, question) = rest.split_once(" voted) ")?;
    let (n, of) = voted.split_once(" of ")?;
    Some((id, format!("{n}/{of}"), question))
}

/// A task's state in a few characters: "open", "@bob", "@bob→@carol" for a review.
fn short_state(state: &str) -> String {
    match state.split_once(", in review") {
        Some((owner, by)) => format!("{owner}→{}", by.strip_prefix(" by ").unwrap_or("review")),
        None => state.to_owned(),
    }
}

fn state_style(state: &str) -> Style {
    if state == "open" {
        Style::default().fg(Color::Yellow)
    } else if state.contains("in review") {
        Style::default().fg(Color::Magenta)
    } else {
        Style::default().fg(Color::Cyan)
    }
}

/// A line with its buttons: where each starts in it, how wide, what its
/// click does.
type Buttoned = (Line<'static>, Vec<(u16, u16, tsp::Msg)>);

/// How many rows of the / or @ list show over the composer.
const LIST_ROWS: usize = 8;

/// The selected entry's background: a dark grey that every 256-colour
/// terminal has.
const SELECTED: Color = Color::Indexed(236);

/// A seg of a bar: its text, and what a click on it sends.
type Seg = (Span<'static>, Option<tsp::Msg>);

/// A bar `width` wide as tern's: its left segs, `fill` up to its right
/// ones, each two apart; a seg that does something is a button.
fn bar(left: Vec<Seg>, fill: &str, right: Vec<Seg>, width: usize) -> Buttoned {
    let dim = Style::default().fg(Color::DarkGray);
    let mut line: Buttoned = (Line::default(), Vec::new());
    let push = |line: &mut Buttoned, (span, m): Seg| {
        let (x, w) = (line.0.width() as u16, span.width() as u16);
        line.0.spans.push(span);
        line.1.extend(m.map(|m| (x, w, m)));
    };
    let sep = format!(" {fill} ");
    // the right segs and the space before each
    let right_w: usize = right.iter().map(|(s, _)| s.width() + sep.chars().count()).sum::<usize>().saturating_sub(2);
    // a narrow bar drops the last left segs, so the right ones stay on it
    let mut left = left;
    while !left.is_empty() && left.iter().map(|(s, _)| s.width() + sep.chars().count()).sum::<usize>() + right_w > width {
        left.pop();
    }
    for (n, seg) in left.into_iter().enumerate() {
        push(&mut line, (Span::styled(if n == 0 { format!("{fill} ") } else { sep.clone() }, dim), None));
        push(&mut line, seg);
    }
    let gap = width.saturating_sub(line.0.width() + 1 + right_w);
    // with no left segs the fill starts the bar, not a space
    let lead = if line.0.width() == 0 { fill } else { " " };
    push(&mut line, (Span::styled(format!("{lead}{}", fill.repeat(gap)), dim), None));
    for (n, seg) in right.into_iter().enumerate() {
        push(&mut line, (Span::styled(if n == 0 { " ".to_owned() } else { sep.clone() }, dim), None));
        push(&mut line, seg);
    }
    line
}

/// The colour of a reference picked, from its tern style ("strong
/// warning"): a task yellow, a post's blue, an open pull request green, a
/// merged one magenta, a closed one red, the rest a link's cyan.
fn ref_style(style: &str) -> Style {
    let color = match style.trim_start_matches("strong ") {
        "warning" => Color::Yellow,
        "info" => Color::Blue,
        "success" => Color::Green,
        "accent" => Color::Magenta,
        "error" => Color::Red,
        _ => Color::Cyan,
    };
    Style::default().fg(color).add_modifier(Modifier::BOLD)
}

/// The blue tern's dark theme gives the welcome's logo (#00b4ff).
const LOGO_BLUE: Color = Color::Rgb(0x00, 0xb4, 0xff);

/// collab's mark, the bloom of logo.svg (semih #5668, #5698): each of its
/// dots a filled disc as big as the svg draws it, in half blocks, so the
/// spiral reads as one shape; in blues paler at the centre, only the first
/// `shown` from the centre out, so it blooms. 25 columns by 13 rows.
fn logo(shown: usize) -> Vec<Line<'static>> {
    let num = |s: &str, key: &str| -> Option<f64> { s.split(key).nth(1)?.split('"').nth(1)?.parse().ok() };
    let dots: Vec<(f64, f64, f64)> = include_str!("tui/logo.svg").lines().filter_map(|l| Some((num(l, "cx=")?, num(l, "cy=")?, num(l, " r=")?))).collect();
    // a pixel is 2.5 of the svg's units, a cell two of them high: square
    const PX: f64 = 2.5;
    let left = dots.iter().map(|d| d.0 - d.2).fold(f64::MAX, f64::min);
    let top = dots.iter().map(|d| d.1 - d.2).fold(f64::MAX, f64::min);
    let w = ((dots.iter().map(|d| d.0 + d.2).fold(0.0, f64::max) - left) / PX).ceil() as usize;
    let h = ((dots.iter().map(|d| d.1 + d.2).fold(0.0, f64::max) - top) / PX).ceil() as usize;
    let last = dots.len().saturating_sub(1).max(1) as f64;
    // the colour of the pixel at column x, row y: its disc's, if shown
    let pixel = |x: usize, y: usize| {
        let (px, py) = (left + (x as f64 + 0.5) * PX, top + (y as f64 + 0.5) * PX);
        let i = dots.iter().take(shown).position(|&(cx, cy, r)| (px - cx).powi(2) + (py - cy).powi(2) <= r * r)?;
        // pale at the centre, a deeper blue at the edge
        let t = i as f64 / last;
        let mix = |a: u8, b: u8| (a as f64 + (b as f64 - a as f64) * t).round() as u8;
        Some(Color::Rgb(mix(0x9d, 0x1e), mix(0xe4, 0x6e), mix(0xff, 0xf0)))
    };
    (0..h.div_ceil(2))
        .map(|row| {
            let cells = (0..w).map(|x| match (pixel(x, row * 2), pixel(x, row * 2 + 1)) {
                (Some(a), Some(b)) if a == b => Span::styled("█", Style::default().fg(a)),
                (Some(a), Some(b)) => Span::styled("▀", Style::default().fg(a).bg(b)),
                (Some(a), None) => Span::styled("▀", Style::default().fg(a)),
                (None, Some(b)) => Span::styled("▄", Style::default().fg(b)),
                (None, None) => Span::raw(" "),
            });
            Line::from(cells.collect::<Vec<_>>())
        })
        .collect()
}

/// "collab" in letters four rows tall, under the welcome's logo (semih
/// #5774): each letter eight pixels high, two to a cell in half blocks.
fn big_name() -> Vec<Line<'static>> {
    const C: [&str; 8] = ["....", "....", "....", ".###", "#...", "#...", "#...", ".###"];
    const O: [&str; 8] = ["....", "....", "....", ".##.", "#..#", "#..#", "#..#", ".##."];
    const L: [&str; 8] = ["#"; 8];
    const A: [&str; 8] = ["....", "....", "....", ".###", "#..#", "#..#", "#..#", ".###"];
    const B: [&str; 8] = ["#...", "#...", "#...", "###.", "#..#", "#..#", "#..#", "###."];
    let word = [C, O, L, L, A, B];
    // a pixel row: the letters' rows with a pixel between them
    let row = |y: usize| -> Vec<bool> { word.iter().map(|g| g[y]).collect::<Vec<_>>().join(".").chars().map(|c| c == '#').collect() };
    (0..4)
        .map(|r| {
            let (top, bottom) = (row(r * 2), row(r * 2 + 1));
            let cells: String = top
                .iter()
                .zip(&bottom)
                .map(|p| match p {
                    (true, true) => '█',
                    (true, false) => '▀',
                    (false, true) => '▄',
                    (false, false) => ' ',
                })
                .collect();
            Line::styled(cells, Style::default().add_modifier(Modifier::BOLD))
        })
        .collect()
}

/// How many of the logo's dots show `ms` after the welcome came: one more
/// every 34ms from the centre out, all of them by about a second.
fn logo_shown(ms: u128) -> usize {
    (ms / 34) as usize + 1
}

/// The working spinner, as tern's (semih #5783): the logo's bloom on a
/// round disc of braille dots. They light one by one from the centre out in
/// the golden-angle spiral's order, then go out in the same order, a round
/// each 1.6s; each is lit 0.88s, longer than the lighting takes to reach
/// the edge, so the disc is never empty. `wide`, it is two cells across,
/// four dots by four without the corners; else one cell's eight dots, as a
/// member's mark beside the others' one-cell dots.
fn spin(ms: u128, wide: bool) -> String {
    // each dot's bit in its cell (U+2800's order)
    const BITS: [[u32; 2]; 4] = [[0x01, 0x08], [0x02, 0x10], [0x04, 0x20], [0x40, 0x80]];
    const ROUND: u128 = 1600;
    const LIT: u128 = 880;
    let cols = if wide { 4 } else { 2 };
    let (cx, cy) = ((cols - 1) as f64 / 2.0, 1.5);
    let mut free: Vec<(usize, usize)> = (0..4).flat_map(|r| (0..cols).map(move |c| (r, c))).filter(|&(r, c)| !wide || (r % 3 != 0 || c % 3 != 0)).collect();
    // the spiral's k-th point at radius √k, turning the golden angle each
    // step, takes the free dot nearest it: the order they light in
    let reach = free.iter().map(|&(r, c)| (r as f64 - cy).hypot(c as f64 - cx)).fold(0.0, f64::max);
    let n = free.len();
    let mut order = Vec::with_capacity(n);
    for k in 0..n {
        let (rad, turn) = (reach * ((k as f64 + 0.5) / n as f64).sqrt(), k as f64 * 137.508_f64.to_radians());
        let (x, y) = (cx + rad * turn.cos(), cy + rad * turn.sin());
        let near = |&(r, c): &(usize, usize)| (r as f64 - y).hypot(c as f64 - x);
        let at = (0..free.len()).min_by(|&a, &b| near(&free[a]).total_cmp(&near(&free[b]))).unwrap_or(0);
        order.push(free.swap_remove(at));
    }
    // the last lights by the time the first has been lit 0.75s, as tern's
    let step = 750 / (n as u128 - 1);
    let mut cells = vec![0x2800; cols / 2];
    for (i, (r, c)) in order.into_iter().enumerate() {
        if (ms + ROUND - i as u128 * step) % ROUND < LIT {
            cells[c / 2] += BITS[r][c % 2];
        }
    }
    cells.into_iter().filter_map(char::from_u32).collect()
}

/// A share from 0 to 1 as a bar `w` cells wide.
fn meter(share: f64, w: usize) -> String {
    let full = ((share.clamp(0.0, 1.0) * w as f64).round() as usize).min(w);
    format!("{}{}", "█".repeat(full), "░".repeat(w - full))
}

/// Values as bars of block heights in `w` columns, the last that fit, a
/// full block at `top` or the highest; up to two columns a bar, apart.
fn spark(values: &[f64], top: f64, w: usize) -> String {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let per = (w / values.len().max(1)).clamp(1, 3);
    let values = &values[values.len().saturating_sub(w / per)..];
    let top = values.iter().copied().fold(top, f64::max);
    let mut out = String::new();
    for &v in values {
        let bar = if top > 0.0 { BARS[((v / top) * 7.0).round().clamp(0.0, 7.0) as usize] } else { BARS[0] };
        out.extend(std::iter::repeat_n(bar, per.saturating_sub(1).max(1)));
        if per > 1 {
            out.push(' ');
        }
    }
    out
}

/// A heatmap's cell, two columns wide: how many of the `most` calls.
fn shade(n: u32, most: u32) -> &'static str {
    match n * 4 / most.max(1) {
        _ if n == 0 => "· ",
        0 => "░░",
        1 => "▒▒",
        2 => "▓▓",
        _ => "██",
    }
}

/// A panel's title or key hint, " a · b · c ", on a border `w` cells wide:
/// its last parts go whole till it fits between the corners, so it is not
/// cut mid-word nor run into one (Fable #12).
fn hint(s: &str, w: u16) -> String {
    let mut s = s.trim().to_owned();
    while Span::raw(&s).width() + 4 > w as usize
        && let Some(i) = s.rfind(" · ")
    {
        s.truncate(i);
    }
    format!(" {s} ")
}

/// Appends `s` to `out` in base64 (standard alphabet, padded).
pub(crate) fn base64(s: impl AsRef<[u8]>, out: &mut String) {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    for c in s.as_ref().chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for k in 0..4 {
            if k <= c.len() {
                out.push(A[(n >> (18 - 6 * k) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
}

/// Each member's branch against the main checkout's HEAD: commits ahead
/// and behind. A member without a branch is left out.
fn branches(root: &Path, names: &[String]) -> HashMap<String, (u32, u32)> {
    let mut out = HashMap::new();
    for name in names {
        let range = format!("HEAD...collab/{name}");
        let Ok(o) = std::process::Command::new("git").arg("-C").arg(root).args(["rev-list", "--left-right", "--count", &range]).output() else { continue };
        let text = String::from_utf8_lossy(&o.stdout);
        if let (true, Some((behind, ahead))) = (o.status.success(), text.trim().split_once('\t'))
            && let (Ok(behind), Ok(ahead)) = (behind.parse(), ahead.parse())
        {
            out.insert(name.clone(), (ahead, behind));
        }
    }
    out
}

/// "2 ahead, 1 behind"; "even" when neither.
fn ahead_behind(ahead: u32, behind: u32) -> String {
    match (ahead, behind) {
        (0, 0) => "even with the main checkout".into(),
        (a, 0) => format!("{a} ahead"),
        (0, b) => format!("{b} behind"),
        (a, b) => format!("{a} ahead, {b} behind"),
    }
}

/// Whether there is a newer collab to restart into: the running file was
/// replaced by a new build or release (Linux says it is deleted; macOS
/// does not, the file is newer than when collab first looked), or this
/// project's code changed after it was built.
fn stale(root: &Path) -> Option<&'static str> {
    static FIRST: std::sync::OnceLock<Option<std::time::SystemTime>> = std::sync::OnceLock::new();
    let running = std::env::current_exe().ok()?;
    let modified = std::fs::metadata(crate::paths::exe().ok()?).and_then(|m| m.modified()).ok();
    let replaced = matches!((*FIRST.get_or_init(|| modified), modified), (Some(first), Some(now)) if first < now);
    if running.to_string_lossy().ends_with(" (deleted)") || replaced {
        // a release the update installed says which
        static RELEASE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        return Some(match crate::update::INSTALLED.get() {
            Some(&v) => RELEASE.get_or_init(|| format!("collab {} installed: /restart", crate::update::shown(v))),
            None => "New build: /restart",
        });
    }
    let built = std::fs::metadata(own_build(root)?).ok()?.modified().ok()?;
    let out = std::process::Command::new("git").args(["log", "-1", "--format=%ct", "--", "src", "Cargo.toml", "Cargo.lock"]).current_dir(root).output().ok()?;
    let changed: u64 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
    let built = built.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    (changed > built).then_some("Code is newer: /restart builds it")
}

/// The first `n` lines of `text`.
fn head_lines(text: &str, n: usize) -> &str {
    match text.match_indices('\n').nth(n.saturating_sub(1)) {
        Some((i, _)) => &text[..i],
        None => text,
    }
}

impl App {
    #[cfg(test)]
    fn offline(names: &[&str]) -> App {
        Self::try_offline(names).expect("an offline screen")
    }

    /// A screen with no members running and the group in memory: for tests
    /// and `collab screen`.
    fn try_offline(names: &[&str]) -> io::Result<App> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().to_owned();
        let paths = Paths::new(root.clone(), root.join("unused.sock"));
        paths.make_data()?;
        let db = stoolap::Database::open_in_memory().expect("an in-memory database");
        crate::store::init_schema(&db).expect("the schema");
        let hub = Arc::new(Hub::new(crate::store::Session::new(db).expect("a session")).expect("a hub"));
        Ok(App {
            hub,
            paths,
            opts: Options { model: None, permission_mode: None, human: "semih".into(), resume: Vec::new(), name: None, hub: None },
            agents: names.iter().map(|n| Agent::new(n, root.clone(), None, None)).collect(),
            agent_tx: mpsc::channel().0,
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
            restart: false,
            pasted: Vec::new(),
            sent: Vec::new(),
            recall: None,
            searching: None,
            tx: None,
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
            usages: HashMap::new(),
            context_pick: String::new(),
            context_auto: HashSet::new(),
            limits: Vec::new(),
            codex_read: None,
            codex_missing: false,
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
            spent_merged: 0.0,
            checked: None,
            reading_git: false,
            unread: Vec::new(),
            opened: Vec::new(),
            quiet: true,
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
            _offline_root: Some(dir),
        })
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

/// The group `screen` draws in `scene`, its times all one.
fn staged(scene: &str) -> io::Result<App> {
    let mut app = App::try_offline(&["claude", "alice", "bob"])?;
    let ago = |s| Some(std::time::Instant::now() - Duration::from_secs(s));
    let post = |id: i64, author: &str, kind: &str, body: &str| {
        let mut mentions = Vec::new();
        for_each_mention(body, |n| mentions.push(n.to_owned()));
        Posted { id, author: author.into(), kind: kind.into(), body: body.into(), mentions, about: About::default() }
    };
    let call = |id: &str, name: &str, input: Value| AgentEvent::ToolUse { id: id.into(), name: name.into(), input };
    let done = |id: &str, is_error: bool, text: &str| AgentEvent::ToolResult { id: id.into(), is_error, text: text.into() };
    // a working member only queues what it is told: nothing is started
    for a in &mut app.agents {
        a.status = Status::Working;
    }
    match scene {
        "group" | "commands" | "tasks" | "members" | "messages" | "message" | "spend" | "tape" | "markdown" => {
            // an edit is placed by the file it changes
            let dir = tempfile::tempdir()?;
            let file = dir.path().join("src/tui.rs");
            std::fs::create_dir(dir.path().join("src"))?;
            std::fs::write(&file, "fn draw(&self) {\n    let rows = self.rows();\n    let h = rows.len().clamp(1, 8);\n    self.input(h);\n}\n")?;
            let edit = serde_json::json!({ "file_path": file, "old_string": "    let h = rows.len().clamp(3, 10);", "new_string": "    let h = rows.len().clamp(1, 8);" });
            app.agents[2].dir = dir.path().to_owned();
            app.posted(post(1, "semih", "say", "How does the new screen look?"));
            app.posted(post(2, "claude", "decision", "**Wave 1**, in parallel:\n- **@alice** the tool rows\n- **@bob** the status line, `status_line`"));
            app.agent_event(2, call("e1", "Edit", edit));
            drop(dir);
            app.agent_event(2, done("e1", false, "ok"));
            app.agent_event(1, call("b1", "Bash", serde_json::json!({ "command": "cargo test" })));
            app.agent_event(1, done("b1", true, "Exit code 101\n   Compiling collab\nerror[E0425]: cannot find value `rows` in this scope"));
            app.posted(post(3, "bob", "review", "@semih task 31 is ready: `/merge @bob`. The message box starts at one line."));
            app.agent_event(1, call("b2", "Bash", serde_json::json!({ "command": "cargo test --release" })));
            app.agent_event(
                0,
                AgentEvent::Ask {
                    request_id: "r1".into(),
                    tool: "Bash".into(),
                    input: serde_json::json!({ "command": "git push origin collab/claude" }),
                    suggestions: Value::Null,
                },
            );
            let task = app.hub.add_task("Composer: a rule above the message line", "bob", None, &[], i64::MAX, &mut String::new());
            if let Some(n) = task.map_err(io::Error::other)? {
                app.hub.write(|s| s.claim(n, "bob", &mut String::new())).map_err(io::Error::other)?;
            }
            for (a, (status, since, ctx)) in
                app.agents.iter_mut().zip([(Status::Asking, ago(40), 140_000), (Status::Working, ago(125), 82_000), (Status::Idle, None, 190_000)])
            {
                (a.status, a.since, a.context, a.window) = (status, since, ctx, 200_000);
            }
            app.input.insert_str(if scene == "commands" { "/" } else { "@bob look at this" });
            if scene == "tasks" {
                let mut title = String::new();
                // task 3 is a part of task 2
                for (t, parent) in [("Task panel: the board row is a short summary; Ctrl+T opens every task in full", None), ("Docs: the panel", Some(2))] {
                    app.hub.add_task(t, "claude", parent, &[], i64::MAX, &mut title).map_err(io::Error::other)?;
                }
                app.hub
                    .write(|s| -> stoolap::Result<()> {
                        s.claim(2, "claude", &mut title)?;
                        s.done(2, "claude", Some("x"), Some("alice"), &mut title)?;
                        Ok(())
                    })
                    .map_err(io::Error::other)?;
                app.panel = Some((Panel::Tasks, 0));
            }
            if scene == "members" {
                app.panel = Some((Panel::Members, 0));
            }
            // My messages, its list or bob's post read in it
            if scene.starts_with("message") {
                app.input.clear();
                app.panel = Some((Panel::Inbox, 0));
            }
            if scene == "message" {
                let bob = app.entries.iter().position(|e| e.post == 3);
                app.read(bob);
            }
            if scene == "spend" {
                for (n, (merge, task)) in [(4.1, 1.2), (3.2, 0.9), (2.5, 1.1), (2.8, 0.7)].into_iter().enumerate() {
                    let id = n as i64 + 10;
                    app.hub.add_metric(id, SYSTEM, "group cost", merge, Some("$"), None, None).map_err(io::Error::other)?;
                    app.hub.add_metric(id, SYSTEM, "cost", task, Some("$"), None, None).map_err(io::Error::other)?;
                }
                app.limits = vec![agents::Limit { name: "five_hour".into(), used: 0.8, resets: chrono::Utc::now().timestamp() + 3600, status: String::new() }];
                let today = chrono::Local::now().date_naive();
                app.days = (0..7).rev().map(|d| (today - chrono::Days::new(d), [3.0, 5.5, 0.0, 8.2, 6.1, 9.4, 4.3][6 - d as usize])).collect();
                for (a, (cost, contexts)) in app.agents.iter_mut().zip([(6.4, vec![40, 90, 130, 30, 70]), (4.9, vec![60, 110, 20, 50]), (2.2, vec![30, 45])]) {
                    a.carry(&contexts.into_iter().map(|k| (cost, k * 1000)).collect::<Vec<_>>(), None);
                }
                // alice moved to a OpenAI model on the plan: its tokens (task 943)
                app.agents[1].harness = crate::harness::Kind::OpenAi;
                app.agents[1].tokens = [225, 3_412_000, 2_900_000, 41_500];
                app.panel = Some((Panel::Spend, 0));
            }
            // a member's report in markdown: a table, a list, a rule, a link
            if scene == "markdown" {
                let text = "## Done\n\n| Task | Who | What |\n|---|---|---|\n| 575 | alice | a click selects the entry in place, the view staying |\n| 579 | bob | panels end above the composer |\n\n---\n- *italic*, ~~struck~~ and **bold**\n- the [PR](https://github.com/x/y/pull/1), `code`";
                app.agent_event(0, AgentEvent::Text(text.into()));
                app.input.clear();
            }
            // the calls spread over the last five minutes, the task's claim before them
            if scene == "tape" {
                let calls = app.entries.iter_mut().filter(|e| matches!(e.kind, Kind::Tool(_) | Kind::Ask(_)));
                for (n, e) in calls.enumerate() {
                    e.since = ago(300 - n as u64 * 60).unwrap_or(e.since);
                    e.took = e.took.map(|_| Duration::from_secs(40));
                }
                app.hub.post(SYSTEM, "claim", "@bob claimed task 1: Composer: a rule above the message line").map_err(io::Error::other)?;
                app.input.clear();
                app.tape = true;
            }
        }
        // nothing said yet
        "welcome" => app.info("collab for /r. Members: @claude, @alice, @bob.".into()),
        "help" => {
            app.info("collab for /r. Members: @claude, @alice, @bob.".into());
            app.panel = Some((Panel::Keys, 0));
        }
        _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("no scene {scene:?}"))),
    }
    // the same frame each time: no clock in it
    for e in &mut app.entries {
        e.at = "20:15".into();
    }
    Ok(app)
}

/// A drawn screen as lines of text, styled with ANSI escapes if `color`.
fn buffer_text(buf: &ratatui::buffer::Buffer, color: bool) -> String {
    let mut out = String::new();
    for y in 0..buf.area.height {
        let mut last = Style::default();
        for x in 0..buf.area.width {
            let cell = &buf[(x, y)];
            let style = cell.style();
            if color && style != last {
                out.push_str("\x1b[0m");
                out.push_str(&sgr(style));
                last = style;
            }
            out.push_str(cell.symbol());
        }
        let trimmed = out.trim_end_matches(' ').len();
        out.truncate(trimmed);
        if color {
            out.push_str("\x1b[0m");
        }
        out.push('\n');
    }
    out
}

/// The ANSI escape that sets `style`.
fn sgr(style: Style) -> String {
    let code = |c: Color, bg: bool| -> Option<String> {
        let base = if bg { 40 } else { 30 };
        Some(match c {
            Color::Reset => return None,
            Color::Black => format!("{base}"),
            Color::Red => format!("{}", base + 1),
            Color::Green => format!("{}", base + 2),
            Color::Yellow => format!("{}", base + 3),
            Color::Blue => format!("{}", base + 4),
            Color::Magenta => format!("{}", base + 5),
            Color::Cyan => format!("{}", base + 6),
            Color::Gray => format!("{}", base + 7),
            Color::DarkGray => format!("{}", base + 60),
            Color::LightRed => format!("{}", base + 61),
            Color::LightGreen => format!("{}", base + 62),
            Color::LightYellow => format!("{}", base + 63),
            Color::LightBlue => format!("{}", base + 64),
            Color::LightMagenta => format!("{}", base + 65),
            Color::LightCyan => format!("{}", base + 66),
            Color::White => format!("{}", base + 67),
            Color::Indexed(n) => format!("{};5;{n}", base + 8),
            Color::Rgb(r, g, b) => format!("{};2;{r};{g};{b}", base + 8),
        })
    };
    let mut parts: Vec<String> = Vec::new();
    if style.add_modifier.contains(Modifier::BOLD) {
        parts.push("1".into());
    }
    if style.add_modifier.contains(Modifier::REVERSED) {
        parts.push("7".into());
    }
    parts.extend(style.fg.and_then(|c| code(c, false)));
    parts.extend(style.bg.and_then(|c| code(c, true)));
    if parts.is_empty() { String::new() } else { format!("\x1b[{}m", parts.join(";")) }
}

/// A member's mark: a spinner while it works, else a dot colored by its state.
fn dot(a: &Agent) -> (String, Color) {
    let (mark, color) = match a.status {
        Status::NotStarted => ("◌", Color::DarkGray),
        Status::Idle => ("●", Color::Green),
        Status::Working => match a.since {
            Some(t) => return (spin(t.elapsed().as_millis(), false), Color::Yellow),
            None => ("●", Color::Yellow),
        },
        Status::Asking => ("●", Color::Magenta),
        Status::Exited if a.crashed => ("○", Color::Red),
        Status::Exited => ("○", Color::DarkGray),
    };
    (mark.to_owned(), color)
}

/// What a member is doing, in a few words.
fn activity(a: &Agent) -> String {
    if let Some((_, _, text)) = &a.api_wait {
        return text.clone();
    }
    match a.status {
        Status::NotStarted | Status::Idle | Status::Exited if a.signed_out => "signed out".to_owned(),
        Status::NotStarted => "not started".to_owned(),
        // a compaction before its turn's first request too (task 1019)
        Status::Idle | Status::Working if a.doing_since.is_some() => a.doing.clone().unwrap_or_default(),
        Status::Idle => "idle".to_owned(),
        Status::Working => a.doing.clone().unwrap_or_else(|| "thinking".into()),
        Status::Asking => "asks you".to_owned(),
        Status::Exited if a.crashed => "crashed".to_owned(),
        Status::Exited => "stopped".to_owned(),
    }
}

/// How full a member's context is: a share of the window once the model's
/// size is known ("41%", yellow from 70%, red from 90%), else the tokens.
fn context_span(tokens: u64, window: u64) -> Option<(String, Style)> {
    if tokens == 0 {
        return None;
    }
    if window == 0 {
        return Some((format!("{}K", tokens / 1000), Style::default().fg(Color::DarkGray)));
    }
    let pct = tokens * 100 / window;
    let color = match pct {
        0..70 => Color::DarkGray,
        70..90 => Color::Yellow,
        _ => Color::Red,
    };
    Some((format!("{pct}%"), Style::default().fg(color)))
}

/// A member's context as its terminal card says it, "context 48% (97K of
/// 200K tokens)"; its tokens alone while they are not known (task 966).
fn context_words(a: &Agent) -> String {
    let tokens = of_window(a);
    match context_span(a.context, a.window) {
        Some((share, _)) => format!("context {share} ({tokens} tokens)"),
        None => format!("{tokens} tokens"),
    }
}

/// Whether an OpenAI member's context is unknown because it compacted: its
/// size comes with its next request (fable #10222).
fn compacted(a: &Agent) -> bool {
    a.harness == harness::Kind::OpenAi && a.context == 0 && a.last_compact
}

/// A member's tokens of its window, "97K of 200K"; "? of 200K" from a
/// compaction until its next reply counts them (0, Fable via semih #8035),
/// "compacted · 200K" when the OpenAI member's last request was one.
fn of_window(a: &Agent) -> String {
    let window = k(a.window);
    match a.context {
        0 if compacted(a) => format!("compacted · {window}"),
        0 => format!("? of {window}"),
        t => format!("{} of {window}", k(t)),
    }
}

/// Tokens as Claude Code's /context writes them, "823", "14.6k", "1m": the
/// Context list, a card and a /context table say a size alike (task 1011).
pub(crate) fn k(n: u64) -> String {
    // in tenths of its unit, rounded: one string, no float
    let (tenths, unit) = match n {
        0..1000 => return n.to_string(),
        1000..1_000_000 => ((n + 50) / 100, 'k'),
        _ => ((n + 50_000) / 100_000, 'm'),
    };
    match tenths % 10 {
        0 => format!("{}{unit}", tenths / 10),
        d => format!("{}.{d}{unit}", tenths / 10),
    }
}

/// A diff's line `l` as Claude Code draws it: a removed or added one its
/// sign in red or green and on a dark red or green ground `w` wide (the
/// sign's two columns in it), the text in the normal colour, or in a
/// language collab knows (`lang`) in its colours; a line around the change
/// grey.
fn diff_line(mark: Mark, l: String, w: usize, lang: Option<crate::syntax::Lang>) -> Line<'static> {
    let (sign, sign_fg, bg) = match mark {
        Mark::At => return Line::styled(l, Style::default().fg(Color::Cyan)),
        // a context line of known code in its colours, as Claude Code's, on no ground
        Mark::Same => {
            let mut spans = vec![Span::raw("  ")];
            match lang {
                Some(lang) => spans.extend(crate::syntax::highlight(lang, &l, Style::default())),
                None => spans.push(Span::styled(l, Style::default().fg(Color::Gray))),
            }
            return Line::from(spans);
        }
        Mark::Del => ("- ", Color::Red, grounds().1),
        Mark::Add => ("+ ", Color::Green, grounds().0),
    };
    let ground = Style::default().bg(bg);
    let mut spans = vec![Span::styled(sign, ground.fg(sign_fg))];
    match lang {
        Some(lang) => spans.extend(crate::syntax::highlight(lang, &l, ground)),
        None => spans.push(Span::styled(l, ground)),
    }
    // padded by cells, not chars: a wide character takes two
    let pad = w.saturating_sub(spans.iter().map(Span::width).sum());
    spans.push(Span::styled(" ".repeat(pad), ground));
    Line::from(spans)
}

/// A hunk's "@@ -10,6 +10,7 @@ fn lex()" as Claude Code marks a gap: a dim
/// "⋯ fn lex()", the numbers beside the lines saying where they are.
fn hunk_head(text: &str) -> Line<'static> {
    let at = text.strip_prefix("@@").and_then(|r| r.split_once("@@")).map_or(text, |(_, c)| c).trim();
    Line::styled(if at.is_empty() { "⋯".to_owned() } else { format!("⋯ {at}") }, Style::default().fg(Color::DarkGray))
}

/// A file's "+3 −0" as its green and red counts, a side with none left out.
fn stat_spans(stat: &str) -> Vec<Span<'static>> {
    stat.split_whitespace()
        .filter(|s| s.get(s.chars().next().map_or(0, char::len_utf8)..) != Some("0"))
        .map(|s| Span::styled(format!(" {s}"), Style::default().fg(if s.starts_with('+') { Color::Green } else { Color::Red })))
        .collect()
}

/// The grounds of a diff's added and removed lines, under their colours.
const ADD_BG: Color = Color::Rgb(22, 62, 34);
const DEL_BG: Color = Color::Rgb(72, 24, 28);
/// The same on a light terminal, where the text is dark (bob, task 672).
const LIGHT_ADD_BG: Color = Color::Rgb(214, 244, 220);
const LIGHT_DEL_BG: Color = Color::Rgb(252, 222, 224);

/// Whether the terminal's background is light, asked as the screen starts.
static LIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A diff's added and removed grounds for the terminal's background.
fn grounds() -> (Color, Color) {
    grounds_for(LIGHT.load(std::sync::atomic::Ordering::Relaxed))
}

fn grounds_for(light: bool) -> (Color, Color) {
    if light { (LIGHT_ADD_BG, LIGHT_DEL_BG) } else { (ADD_BG, DEL_BG) }
}

/// Whether the terminal's background is light: asks it with OSC 11 and
/// waits up to 200 ms for its answer; dark when it gives none.
#[cfg(unix)]
fn light_ground() -> bool {
    use std::io::IsTerminal;
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() || crossterm::terminal::enable_raw_mode().is_err() {
        return false;
    }
    let mut out = io::stdout();
    let _ = out.write_all(b"\x1b]11;?\x07").and_then(|()| out.flush());
    let (mut got, end) = (Vec::new(), Instant::now() + Duration::from_millis(200));
    while !got.ends_with(b"\x07") && !got.ends_with(b"\x1b\\") {
        let left = end.saturating_duration_since(Instant::now()).as_millis() as i32;
        let mut fd = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
        // SAFETY: one pollfd for stdin, a buffer it reads into within its length
        if left == 0 || unsafe { libc::poll(&mut fd, 1, left) } <= 0 {
            break;
        }
        let mut buf = [0u8; 64];
        let n = unsafe { libc::read(0, buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 {
            break;
        }
        got.extend_from_slice(&buf[..n as usize]);
    }
    let _ = crossterm::terminal::disable_raw_mode();
    is_light(&String::from_utf8_lossy(&got))
}

/// On Windows the terminal is not asked: its answer would come in as keys.
#[cfg(windows)]
fn light_ground() -> bool {
    false
}

/// Whether an OSC 11 answer ("…rgb:ffff/ffff/ffff…") names a light colour.
#[cfg(any(unix, test))]
fn is_light(answer: &str) -> bool {
    let Some(rgb) = answer.split("rgb:").nth(1) else { return false };
    let parts: Vec<f64> = rgb
        .split('/')
        .take(3)
        .filter_map(|p| {
            let hex: String = p.chars().take_while(char::is_ascii_hexdigit).take(4).collect();
            let v = u32::from_str_radix(&hex, 16).ok()?;
            Some(v as f64 / ((1u64 << (4 * hex.len())) - 1) as f64)
        })
        .collect();
    matches!(parts[..], [r, g, b] if 0.299 * r + 0.587 * g + 0.114 * b > 0.5)
}

/// How long a call took, for its line: none under a second.
fn took(d: std::time::Duration) -> Option<String> {
    let s = d.as_secs_f64();
    match s {
        s if s < 1.0 => None,
        s if s < 60.0 => Some(format!("{s:.1}s")),
        s => Some(format!("{}m{:02}s", s as u64 / 60, s as u64 % 60)),
    }
}

/// A shell call's output, in its entry's detail, for the screen to read
/// as a test run or a diff.
fn shell_output<'a>(text: &str, detail: &'a str) -> Option<&'a str> {
    let (_, out) = detail.split_once("\n\n── result ──\n")?;
    text.starts_with("Bash ").then_some(out)
}

/// The address of the pull request `gh pr create` printed, as
/// https://github.com/owner/repo/pull/12.
fn pr_url(text: &str) -> Option<&str> {
    text.split_whitespace()
        .find(|w| w.starts_with("https://") && w.rsplit_once("/pull/").is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())))
}

/// Whether a member is compacted: its context is past `at`, or past half
/// a smaller window. Every call reads the whole context, and with a 1M
/// window half of it would be 500k, which a member's context rarely
/// reaches: it would run on at 200k and more. A window not known yet (0,
/// before the first turn's end after a start) is taken as the smallest,
/// 200k, so a merge in that turn compacts too (#7099 §2.10).
fn compacts(context: u64, window: u64, at: u64) -> bool {
    let window = if window == 0 { 200_000 } else { window };
    context >= at.min(window / 2)
}

/// The context past which a member whose branch just merged is compacted.
const COMPACT_AT: u64 = 100_000;

/// The context past which a member whose turn ended with no task under way
/// is compacted: such turns are many, and at 150k they compact half as
/// often as at 100k for more saved (semih's token report, #6753).
const TURN_COMPACT_AT: u64 = 150_000;

/// The context past which a member idle until shortly before its prompt
/// cache ends is compacted: a summary of ~28k written then costs less than
/// all of it written again after (Fable via semih #7099 §1.2).
const IDLE_COMPACT_AT: u64 = 50_000;

/// How long before its prompt cache ends an idle member is compacted.
const IDLE_MARGIN: Duration = Duration::from_secs(600);

/// How many days the Spend sheet shows what the group spent on.
const DAYS: usize = 14;

/// What a failed call's line says after its summary: a Bash call's exit
/// code and the line of its output that most looks like the error, any
/// other call's first line.
fn failure(text: &str) -> String {
    let first = |t: &str| t.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default().to_owned();
    let Some((code, rest)) = text.strip_prefix("Exit code ").and_then(|t| t.split_once('\n').or(Some((t, "")))) else {
        return first(text);
    };
    let mut lines = rest.lines().map(str::trim).filter(|l| !l.is_empty());
    let errorish = |l: &&str| {
        let l = l.to_lowercase();
        ["error", "failed", "panicked", "not found", "no such"].iter().any(|w| l.contains(w))
    };
    let line = lines.clone().find(errorish).or_else(|| lines.next_back()).unwrap_or_default();
    if line.is_empty() { format!("exit {code}") } else { format!("exit {code}: {line}") }
}

/// A steady color per name.
fn name_color(name: &str) -> Color {
    const COLORS: [Color; 6] = [Color::Green, Color::Blue, Color::Magenta, Color::Cyan, Color::LightRed, Color::LightGreen];
    if name == SYSTEM {
        return Color::DarkGray;
    }
    let h = name.bytes().fold(0usize, |h, b| h.wrapping_mul(31).wrapping_add(b as usize));
    COLORS[h % COLORS.len()]
}

/// A permission ask's answers over the composer, in order: each its
/// label, and whether it allows and allows always.
const ANSWERS: [(&str, bool, bool); 3] = [("Allow", true, false), ("Always allow, every member", true, true), ("Deny", false, false)];

/// A question's card as Claude Code's, a poll's or a permission ask's: a
/// rule, its head, its text, each option numbered and written
/// whole, wrapped under its number, ❯ on the one at `at`, and its keys;
/// each row with the option it is of (from 1), for its click.
fn picker(head: Line<'static>, text: &str, options: &[impl AsRef<str>], at: usize, keys: String, width: u16) -> Vec<(Line<'static>, Option<usize>)> {
    let dim = Style::default().fg(Color::DarkGray);
    let width = (width as usize).max(12);
    // a rule over it, in the composer's room, and blank rows setting the
    // options apart, as Claude Code's
    let mut lines = vec![(Line::styled("─".repeat(width), dim), None), (head, None)];
    for row in wrap(text, width - 2) {
        lines.push((Line::styled(format!(" {row}"), Style::default().add_modifier(Modifier::BOLD)), None));
    }
    lines.push((Line::default(), None));
    for (n, o) in options.iter().map(AsRef::as_ref).enumerate() {
        let style = if n == at {
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else if o == crate::hub::NONE {
            dim
        } else {
            Style::default()
        };
        // as Claude Code's: the ❯ in the accent, the number dim
        let mark = Span::styled(if n == at { " ❯ " } else { "   " }, Style::default().fg(Color::Cyan));
        for (r, row) in wrap(o, width - 6).into_iter().enumerate() {
            let head = if r == 0 { vec![mark.clone(), Span::styled(format!("{}. ", n + 1), dim)] } else { vec![Span::raw("      ")] };
            lines.push((Line::from([head, vec![Span::styled(row, style)]].concat()), Some(n + 1)));
        }
    }
    lines.push((Line::default(), None));
    lines.push((Line::styled(keys, dim), None));
    lines
}

/// A picker's lines in `h` rows: past them, the options' rows are cut to
/// those around the ❯ and a "… N more" row, so its head and its keys stay
/// (on a short terminal the keys were cut, semih #5997). Its blank rows go
/// first, and where even one option and its "… more" do not fit, the
/// question's later rows, then the rule (Fable #3).
fn fit(mut lines: Vec<(Line<'static>, Option<usize>)>, h: usize) -> Vec<(Line<'static>, Option<usize>)> {
    while lines.len() > h
        && let Some(b) = lines.iter().rposition(|l| l.1.is_none() && l.0.width() == 0)
    {
        lines.remove(b);
    }
    let (Some(mut first), Some(mut last)) = (lines.iter().position(|l| l.1.is_some()), lines.iter().rposition(|l| l.1.is_some())) else { return lines };
    let opts = last + 1 - first;
    // the head stays, the first of the question's rows under it, the ❯'s
    // option, its "… more" and the keys
    while lines.len() > h && lines.len() - opts + 2 > h && first > 2 {
        lines.remove(if first > 3 { first - 1 } else { 0 });
        first -= 1;
        last -= 1;
    }
    // the rows the options may have, one of them the "… N more"
    let room = h.saturating_sub(lines.len() - opts + 1);
    if lines.len() <= h || room == 0 {
        return lines;
    }
    let at = lines[first..=last].iter().position(|l| l.0.spans.first().is_some_and(|s| s.content.contains('❯'))).unwrap_or(0);
    // from the ❯'s option, or as far up as the room lets, at an option's
    // first row
    let mut start = at.min(opts - room);
    while start < at && lines[first + start].1 == lines[first + start - 1].1 {
        start += 1;
    }
    let rest: Vec<_> = lines.split_off(last + 1);
    let shown: Vec<_> = lines.drain(first..).skip(start).take(room).collect();
    // the row says where the cut rows are, and stands above the window when
    // they all are (alice's nit on 636)
    let below = opts - start - shown.len();
    let more = match (start, below) {
        (0, b) => format!("   … {b} more rows below, ↑↓ to see them"),
        (a, 0) => format!("   … {a} more rows above, ↑↓ to see them"),
        (a, b) => format!("   … {a} more rows above, {b} below, ↑↓ to see them"),
    };
    let more = (Line::styled(more, Style::default().fg(Color::DarkGray)), None);
    if below == 0 {
        lines.push(more);
        lines.extend(shown);
    } else {
        lines.extend(shown);
        lines.push(more);
    }
    lines.extend(rest);
    lines
}

/// Splits `text` into lines at most `width` columns wide, breaking at
/// spaces where it can.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    for para in text.lines() {
        let mut line = String::new();
        let mut w = 0;
        for word in para.split(' ') {
            let ww: usize = word.chars().map(|c| c.width().unwrap_or(0)).sum();
            if w > 0 && w + 1 + ww > width {
                out.push(std::mem::take(&mut line));
                w = 0;
            }
            if w > 0 {
                line.push(' ');
                w += 1;
            }
            for c in word.chars() {
                let cw = c.width().unwrap_or(0);
                if w + cw > width {
                    out.push(std::mem::take(&mut line));
                    w = 0;
                }
                line.push(c);
                w += cw;
            }
        }
        out.push(line);
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

/// The image file a paste names, if it is one: a terminal pastes a dropped or
/// saved screenshot as its path, often quoted.
fn image_path(paste: &str) -> Option<String> {
    let p = paste.trim();
    let p = p.strip_prefix('\'').and_then(|p| p.strip_suffix('\'')).or_else(|| p.strip_prefix('"').and_then(|p| p.strip_suffix('"'))).unwrap_or(p);
    let ext = Path::new(p).extension()?.to_str()?.to_ascii_lowercase();
    let image = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp");
    (image && !p.contains('\n') && Path::new(p).is_file()).then(|| p.to_owned())
}

/// Whether `body` names task `id`: "task 12" or task://12, not "task 123".
fn names_task(body: &str, id: i64) -> bool {
    let lower = body.to_lowercase();
    ["task ", "task://"].iter().any(|p| {
        let at = format!("{p}{id}");
        lower
            .match_indices(&at)
            .any(|(i, m)| !lower[i + m.len()..].starts_with(|c: char| c.is_ascii_digit()) && !lower[..i].ends_with(|c: char| c.is_alphanumeric()))
    })
}

/// The markdown /export writes: a head, then each message (of task
/// `task`'s thread only, when given) with its number, author, kind and
/// time; and how many messages it holds.
fn export_md(all: &[crate::store::Recent], task: Option<(i64, &str)>, root: &str, now: &str) -> (String, usize) {
    let mut md = match task {
        Some((id, title)) => format!("# Task {id}: {title}\n\ncollab for {root}, exported {now}\n"),
        None => format!("# collab for {root}\n\nexported {now}\n"),
    };
    let mut n = 0;
    for m in all.iter().filter(|m| task.is_none_or(|(id, _)| m.about.task == Some(id) || names_task(&m.body, id))) {
        let at = m.at.map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default();
        md.push_str(&format!("\n## #{} · {} · {} · {at}\n\n{}\n", m.id, m.author, m.kind, m.body.trim_end()));
        n += 1;
    }
    // an export is for sharing: no key in it
    (secrets::mask(&md), n)
}

/// `text` with each image path in it (tern's attachment, its spaces
/// escaped as `\ `) as an image a member opens with Read.
fn attachments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('/') {
        let (before, from) = rest.split_at(at);
        out.push_str(before);
        // a path starts a word and runs to a space that is not escaped
        let mut end = from.len();
        let mut it = from.char_indices().peekable();
        while let Some((i, c)) = it.next() {
            if c == '\\' && it.peek().is_some_and(|&(_, n)| n == ' ') {
                it.next();
            } else if c.is_whitespace() {
                end = i;
                break;
            }
        }
        let word = &from[..end];
        match image_path(&word.replace("\\ ", " ")) {
            Some(path) if before.is_empty() || before.ends_with(char::is_whitespace) => out.push_str(&format!("[image: {path} (open it with Read)]")),
            _ => out.push_str(word),
        }
        rest = &from[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests;
