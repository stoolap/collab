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

use crossterm::event::{self, Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind};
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

mod activity;
mod asks;
mod browser_link;
mod ci;
mod close_screen;
mod commands;
mod context;
mod delivery;
mod diags;
mod events;
mod gitdiff;
mod history;
mod job_output;
mod keys;
mod layout;
mod matches;
mod member_command;
mod members;
mod model_picker;
mod mouse;
pub mod nocommit;
mod other_endpoints;
mod panels;
mod preview;
mod program_resume;
mod project_check;
pub mod prompt;
mod question;
mod recap;
mod refs;
mod render;
pub(crate) mod secrets;
mod selection;
mod session;
mod setup;
mod signin;
mod skill_commands;
mod spend;
mod startup;
mod stream;
mod term;
mod testrun;
mod trust;
mod tsp;
#[cfg(all(any(target_os = "linux", target_os = "macos"), not(feature = "embedded-web")))]
mod web_package;

pub(crate) use crate::platform::paths::{NAME_FILE, TITLE_FILE};
pub(crate) use crate::text::base64;
use context::*;
use preview::*;
pub use program_resume::ResumeToken;
use render::*;
pub use session::{BrowserOptions, run, run_browser_enabled, run_with_web};
use spend::*;
use startup::*;
pub use tsp::WebScreenInbox;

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
    /// Terminal target for a command that needs a member.
    MemberCommand,
    /// A plan post line by line, to note and answer (tern only: Review on
    /// its card); which and its notes are in `App::plan`.
    Plan,
}

enum Ev {
    Key(KeyEvent),
    KeyReadFailed(io::Error),
    Paste(String),
    /// A left click in the terminal, at its column and row.
    #[cfg(test)]
    Click(u16, u16),
    Mouse(MouseEvent),
    TerminalResize,
    /// The mouse wheel: -1 up, 1 down.
    Scroll(isize),
    Redraw,
    Post(Posted),
    Agent(usize, AgentEvent),
    Forwarded(String, crate::runtime::forward::Card),
    Report(hub::ReportWake),
    IdleTasks(u64),
    /// /restart's build ended: its error output if it failed.
    Built(Result<(), String>),
    /// /logout's sign-out ended: what came of it, or why it failed.
    SignedOut(harness::sign_in::Provider, Result<String, String>),
    /// The kept sign-in changed on disk, as another session or the CLI
    /// signed in or out: `watch_sign_in` saw it.
    SignChanged,
    ExternalModels(Arc<AtomicBool>, Result<Vec<String>, &'static str>),
    /// What gh read of a pull request: its url, and its title and state
    /// unless gh failed.
    Pr(String, Option<(String, String)>),
    BranchRead(Option<BranchLog>),
    BranchPreview(String, Result<Vec<DiffFile>, String>),
    /// The repository's pull requests and issues gh listed, for `#`.
    Refs(Vec<refs::GhRef>),
    /// What gh read of the CI run a background shell waits on: the shell's
    /// ref, its gh arguments and the jobs, None when gh failed.
    Run(String, Vec<String>, Option<Vec<ci::Job>>),
    JobOutput(String, Instant, Option<job_output::Readout>),
    ProjectCheck(project_check::Reply),
    /// A side question's (/btw) answer came: the member asked, and Claude
    /// Code's json result, or why there is none.
    Btw(String, String, Result<harness::SideAnswer, String>),
    /// A member's model wrote the recap: the run's stop, its answer or
    /// why there is none, and the records line that stands in for it.
    Recap(Arc<AtomicBool>, io::Result<harness::SideAnswer>, String),
    /// The plan's limits, read of the codex program for /spend
    /// (`Provider::read_limits`), with the read's stop and the sign-in's
    /// account they were read for: None when the program's account is not
    /// collab's.
    CodexLimits(Arc<AtomicBool>, Option<String>, Option<Vec<agents::Limit>>),
    CodexMissing,
    AntigravityQuota(spend::AntigravityUsage),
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
    /// What the merge worker tells: a merge runs long, or one ended.
    Merge(server::MergeNews),
}

/// A scheduled /task: its time (unix seconds), whom it is held for, its title.
type Scheduled<'a> = (i64, Option<&'a str>, &'a str);
const TASK_AT_USAGE: &str = "/task at 18:00 @bob title: use a future time (18:00, 2026-12-08 18:00, +30m, +2h or +1d). \
The task opens on the board then; @bob is woken, or the group if no member is named.";

/// /task's `rest` read as `at TIME [@name] title`: the time (unix
/// seconds), whom it is held for and the title; None without `at`, or with
/// a word after it that is no time (a digit or `+` starts one): "at least
/// one test" is a title. TIME is [`hub::parse_due`]'s, a date and a time
/// two words.
fn scheduled(rest: &str, now: chrono::DateTime<chrono::Local>) -> Result<Option<Scheduled<'_>>, String> {
    let Some(rest) = rest.strip_prefix("at ") else { return Ok(None) };
    let rest = rest.trim_start();
    if !rest.starts_with(|c: char| c.is_ascii_digit() || c == '+') {
        return Ok(None);
    }
    let (first, after) = rest.split_once(' ').ok_or(TASK_AT_USAGE)?;
    // a date takes the time after it
    let (when, after) = match after.trim_start().split_once(' ') {
        Some((time, title)) if first.len() == 10 && first.as_bytes()[4] == b'-' => (format!("{first} {time}"), title),
        _ => (first.to_owned(), after),
    };
    let at = hub::parse_due(&when, now).ok_or(TASK_AT_USAGE)?;
    let after = after.trim_start();
    let (who, title) = match after.strip_prefix('@') {
        Some(a) => a.split_once(' ').map(|(w, t)| (Some(w), t.trim_start())).ok_or(TASK_AT_USAGE)?,
        None => (None, after),
    };
    if title.is_empty() {
        return Err(TASK_AT_USAGE.into());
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

// Keep the same closing note inline when the pane is resized.
const CLOSING_NOTE_WIDTH: usize = 64;

#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
enum ToolState {
    Running,
    Ok,
    Failed,
    #[serde(skip)]
    Interrupted,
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
    /// Session-local stream identity. Trimming keeps entries in this order.
    serial: u64,
    at: String,
    who: String,
    /// The member whose conversation this is from, if any.
    agent: Option<usize>,
    kind: Kind,
    text: String,
    /// Whether Tern should give the completed message its full line width.
    wide_table: std::cell::OnceCell<bool>,
    /// The full content, for the detail view.
    detail: String,
    /// Tool presentation from the live event. Older entries derive it from their heading.
    tool_style: Option<crate::runtime::agents::ToolStyle>,
    /// Tern-only compaction detail. Do not keep it in the saved stream.
    compaction: Option<Box<CompactionSummary>>,
    ask: Option<AskReq>,
    /// Shown on one line: a member's closing words in a turn it posted in,
    /// which mostly repeat the post.
    fold: bool,
    /// A tool call a later one of the same member's run stands for: shown
    /// only when one member's stream is.
    hidden: bool,
    /// A stored post restored for My messages, not for the stream.
    inbox_only: bool,
    attempt: AttemptLine,
    /// How many tool calls before this one its run hides.
    run: usize,
    /// An edit's diff: where, the lines it removes and adds, and the
    /// unchanged lines around them.
    diff: Vec<(Mark, String)>,
    patch: Option<crate::harness::native::patch::RecordedPatch>,
    /// When the entry came, to tell how long a tool call took.
    since: Instant,
    /// What a notice of collab's is about: "review", "merge", "join"…
    topic: String,
    /// Whom, which task and which commit a notice of collab's is about;
    /// empty for the rest, and for a notice from before collab kept it.
    about: About,
    /// How long a tool call took, once it ended.
    took: Option<std::time::Duration>,
    /// Start observed on the provider stream, separate from entry order.
    remote_start: Option<Instant>,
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
    /// The members a message of the person's went to, read once from its
    /// mentions: one member's stream shows it.
    to: Vec<usize>,
    /// The HTTP status a failed turn's provider gave, for its badge.
    code: Option<u16>,
    /// A tool call the model still writes: the lines its text has so far.
    /// The call's input comes with its `ToolUse`.
    preparing: Option<usize>,
    /// Display only. The pending mask and its masked text leave together.
    live_code: Option<Box<LiveCode>>,
}

#[derive(Default)]
struct LiveCode {
    text: String,
    mask: secrets::Stream,
    newlines: usize,
    /// An edit's: its text is whole lines, each after its sign (`-`, `+`).
    diff: Option<Box<DiffMask>>,
}

/// An edit's lines as they come, masked a whole line at a time without
/// its sign. One mask sees every line in order, those around the change
/// too, as `secrets::mask_lines` reads the finished diff: once a PEM key's
/// BEGIN line is seen, on either side, its lines stay hidden on both.
#[derive(Default)]
struct DiffMask {
    line: String,
    mask: secrets::LineMask,
}

const CODE_TAIL: usize = 8;

const TURN_ENDED: &str = "· turn ended";

struct CompactionSummary {
    text: Box<str>,
    open: bool,
    truncated: bool,
    plain: bool,
}

impl Entry {
    /// A member post's kind and body: "[finding] …" gives ("finding", "…").
    /// Only a post carries a kind; any other entry, the person's
    /// "[image: …] …" too, is body whole.
    fn post_kind(&self) -> (&str, &str) {
        match self.kind {
            Kind::Post { .. } => self.text.strip_prefix('[').and_then(|t| t.split_once("] ")).unwrap_or(("", &self.text)),
            _ => ("", &self.text),
        }
    }

    /// A message's first non-blank line, after its kind: what the `#` list
    /// and a `re://` card show of it.
    fn first_line(&self) -> &str {
        self.post_kind().1.lines().find(|l| !l.trim().is_empty()).unwrap_or_default()
    }

    /// Tern expands summarized tool runs, but not superseded member plans.
    fn is_tool_step(&self) -> bool {
        matches!(self.kind, Kind::Tool(_)) && (!self.hidden || !self.text.starts_with("TodoWrite"))
    }

    fn can_retry(&self) -> bool {
        self.kind == Kind::Info && matches!(self.topic.as_str(), "failed" | "btw failed" | "report failed")
    }

    fn is_retry_notice(&self) -> bool {
        self.can_retry() || (self.kind == Kind::Info && matches!(self.topic.as_str(), "retried" | "btw retried"))
    }

    /// A failure row's head: whose turn, or side answer, failed.
    fn failure_head(&self) -> String {
        // a side question's Retry asks it again aside
        let said = if self.topic.starts_with("btw") { "side answer" } else { "turn" };
        format!("@{}'s {said} failed", self.who)
    }

    /// What a failure row's Copy error copies: its head, its status and
    /// why, as the row shows them.
    fn failure_text(&self) -> String {
        match self.code {
            Some(code) => format!("{} [{code}]: {}", self.failure_head(), self.detail),
            None => format!("{}: {}", self.failure_head(), self.detail),
        }
    }
}

struct AskReq {
    request_id: String,
    input: Value,
    suggestions: Value,
    group_commands: bool,
    /// A rule's ask (`AgentEvent::RuleAsk`): its refusal, sent on a no; a
    /// yes allows this one call, never always.
    rule: Option<String>,
    /// An MCP call's ask (`AgentEvent::McpAsk`): its own approval scope.
    mcp: bool,
    /// The Claude warning this card showed, if any: tool and prior call.
    mcp_warning: Option<(String, String)>,
    /// An Antigravity card belongs to the pending server request.
    server_answer: Option<mpsc::Sender<crate::mcp_tools::Approval>>,
    /// Its key in the asks table's writer.
    row: u64,
    /// The person allowed it always: the row's outcome is "always".
    always: bool,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    patch: Option<crate::harness::native::patch::RecordedPatch>,
    topic: String,
    took: Option<Duration>,
    post: i64,
    #[serde(default)]
    about: About,
    /// Unread in My messages: a restart keeps it so.
    #[serde(default)]
    unread: bool,
    /// A failed turn's HTTP status. The rest keep their bytes without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    code: Option<u16>,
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
    if !a.harness.features().records_requests || a.window == 0 || a.context == 0 || input == 0 || a.last_compact {
        return None;
    }
    let provider = harness::provider::Provider::for_kind(a.harness)?;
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
    let buffer = (a.window - provider.compact_at(Some(a.window), route)).min(a.window.saturating_sub(input + output));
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

/// A recent commit. The author is "@x" when a merge names the member.
struct Commit {
    full: String,
    short: String,
    who: String,
    when: String,
    subject: String,
}
type BranchLog = (Vec<Commit>, HashMap<String, usize>, String);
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
    member_palette: HashMap<String, u8>,
    entries: Vec<Entry>,
    inbox_history: history::InboxHistory,
    next_entry_serial: u64,
    /// Open tool calls: tool_use id → entry. A call the model still writes
    /// is here from its first piece.
    tools: HashMap<String, usize>,
    /// The tool call of each permission request, where the provider names it.
    ask_calls: HashMap<String, String>,
    /// The calls whose request the person denied: their cards say so.
    denied: HashSet<String>,
    /// The person's `$` commands that run, by process group, kept apart
    /// from `tools` so /stop $ finds one whose card the stream dropped.
    shells: Vec<u32>,
    commands: commands::State,
    /// Permission requests waiting for an answer, oldest first.
    asks: VecDeque<usize>,
    /// Writes each card shown and its answer to the asks table.
    ask_log: asks::Log,
    sign_in: Option<signin::Group>,
    other_endpoints: Option<other_endpoints::Window>,
    /// Per member, in its current turn: whether it posted, and its last text.
    turns: Vec<(bool, Option<usize>)>,
    /// Per member, its last tool call while nothing else came from it.
    runs: Vec<Option<usize>>,
    /// Per member, the text entry it is writing, grown by each delta.
    live: Vec<Option<usize>>,
    live_masks: Vec<secrets::Stream>,
    thoughts: Vec<events::LiveThought>,
    input: Prompt,
    terminal_hint: Option<&'static str>,
    /// The selected entry (an index into `entries`); none follows the end.
    sel: Option<usize>,
    /// The entry open in the detail view, and its scroll.
    detail: Option<(usize, u16)>,
    /// The panel open over the stream (Ctrl+T tasks, Ctrl+O members), and its scroll.
    panel: Option<(Panel, u16)>,
    /// The member whose counters are open in Spend.
    spend_detail: Option<usize>,
    spend: spend::State,
    /// The member picked in tern's Members window, by name (none: the
    /// first): its model and effort are the window's to switch.
    crew: Option<String>,
    /// tern's Work Tape is open (the tray's Tape button).
    tape: bool,
    /// The member whose closer look shows in tern's tray (a click on its card).
    peek: Option<String>,
    /// How far the open panel scrolls, as last drawn: its wrapped lines
    /// past its height.
    panel_end: std::cell::Cell<u16>,
    layout: layout::State,
    /// How many rows the wheel has lifted the stream above that entry's
    /// end; kept under the stream's top where drawn.
    lift: std::cell::Cell<usize>,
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
    /// While Ctrl+R searches `sent`: the draft Esc gives back.
    searching: Option<String>,
    /// Where /restart's build reports back; none in tests.
    tx: Option<Sender<Ev>>,
    /// New tasks finished since the last native completion notification.
    finished: Option<i64>,
    /// /restart's build is running.
    building: bool,
    /// Each member's branch against the main checkout's: commits ahead,
    /// behind. Refreshed with `stale`.
    branches: HashMap<String, (u32, u32)>,
    /// The main checkout's branch, as tern's composer shows it.
    head: String,
    /// collab's mark as the blob tern holds it, for the first screen (tern only).
    surface: tsp::State,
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
    log: Option<BranchLog>,
    /// The Branch picker's picked row ("m:ann", "c:abc1234", "p:12"), whose
    /// change or summary its preview shows.
    branch_pick: String,
    review: tsp::Review,
    /// The /copy picker's picked row, whose text its preview shows.
    copy_pick: String,
    /// Each member's last /context reply read, the Context picker's, and
    /// the member it shows.
    usages: HashMap<String, Usage>,
    context_pick: String,
    member_command: Option<member_command::Pick>,
    /// Each Claude member's MCP calls a restart cut, (call, full name),
    /// while the word about them is not yet sent to it.
    mcp_cut: HashMap<String, Vec<(String, String)>>,
    /// The merges into the main checkout, off the screen's thread; none in
    /// tests, which merge at once.
    merges: Option<server::Merges>,
    events: events::State,
    /// The account's usage limits, as the last call of any member left
    /// them: the Spend sheet's.
    limits: Vec<agents::Limit>,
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
    /// The CI runs members' background shells wait on, by the shell's ref
    /// ("alice/b1"): each job's state as gh last read it, None until read.
    watched: HashMap<String, Option<Vec<ci::Job>>>,
    job_reader: Option<mpsc::Sender<job_output::Request>>,
    job_readouts: HashMap<String, Option<job_output::Readout>>,
    completed_jobs: HashMap<String, job_output::Completed>,
    /// The post My messages shows whole (tern only), else its list.
    reading: Option<usize>,
    /// One next-message suggestion per member, in receipt order. The
    /// empty composer offers the newest, and Tab takes it.
    ghosts: Vec<Suggestion>,
    /// Each task's title, from its notice of being added or claimed: a
    /// done's rail line names it.
    titles: HashMap<i64, String>,
    /// The notices a later one answered: their rail dot is pending no
    /// more (`delivery::State::waits`).
    settled: HashSet<i64>,
    /// Polls whose card over the composer the person closed: their seg
    /// on the composer's rule brings one back.
    put_off: HashSet<i64>,
    /// The poll over the composer and the option its ❯ is on.
    poll_at: (i64, usize),
    /// Pending user questions. Refresh on a question event, never on a frame.
    questions: Vec<store::questions::PendingQuestion>,
    question_drafts: question::State,
    delivery: delivery::State,
    checked: Option<std::time::Instant>,
    /// What the last group check said of the rules file: why it cannot be
    /// read, else the lines it ignores; said again only when it changes.
    rules_said: Result<Vec<String>, String>,
    /// A /clear's notice waits for the branches: false till a git read
    /// that starts after it runs, true while that one runs.
    clear_reads: Option<bool>,
    /// Posts that mention the user and that the user has not looked at yet,
    /// oldest first: Ctrl+G goes to the first.
    unread: Vec<usize>,
    /// The tool calls the person opened in tern: past the last few, a call
    /// carries its output only once opened.
    opened: Vec<usize>,
    /// tern draws the screen, not the terminal.
    tern: bool,
    /// The member whose `restart` is under way: a failed build goes back
    /// to it.
    asked: Option<String>,
    /// A member's restart waits for every member's turn to end.
    waiting: bool,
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
    picker: model_picker::State,
    /// A sign-out under way stops when collab quits.
    logout_stop: Arc<AtomicBool>,
    project_check: project_check::State,
    /// tern's checklist of the board, kept with the board it was made from:
    /// it reads the parts done since, which only a new board changes.
    phases: std::cell::RefCell<(String, Option<serde_json::Value>)>,
    /// The root tasks with delegated plan approval, kept with the board they
    /// were read with: a closed root changes the board; a grant or revoke,
    /// only the person's (`change_plan_delegation`), clears the board kept.
    delegated: std::cell::RefCell<(String, Vec<i64>)>,
    /// The repository's pull requests and issues for `#`, read by gh in the
    /// background when `#` is typed.
    gh_refs: std::cell::RefCell<refs::Cache>,
    preview: preview::State,
    recap: recap::State,
}

const MAX_ENTRIES: usize = 20_000;
const VISIBLE_SUGGESTIONS: usize = 3;
const SUGGESTION_TTL: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Debug, PartialEq, Eq)]
struct Suggestion {
    text: String,
    expires: Instant,
}

impl Suggestion {
    fn for_member(&self, name: &str) -> Option<&str> {
        self.text.strip_prefix('@')?.strip_prefix(name)?.strip_prefix(' ')
    }
}

fn forget_suggestion(suggestions: &mut Vec<Suggestion>, name: &str) {
    suggestions.retain(|s| s.for_member(name).is_none());
}

impl App {
    fn remember_suggestion(&mut self, name: &str, body: &str, now: Instant) {
        forget_suggestion(&mut self.ghosts, name);
        self.ghosts.push(Suggestion { text: format!("@{name} {body}"), expires: now + SUGGESTION_TTL });
    }

    /// Receipt order is also deadline order. When nothing is due, read
    /// only the first deadline; otherwise remove the expired prefix.
    fn suggestion_tick(&mut self, now: Instant) -> (bool, Option<Instant>) {
        let expired = self.ghosts.iter().take_while(|s| s.expires <= now).count();
        if expired > 0 {
            self.ghosts.drain(..expired);
        }
        (expired > 0, self.ghosts.first().map(|s| s.expires))
    }
}

fn suggestion_placeholder(text: &str, width: usize) -> String {
    use unicode_width::UnicodeWidthStr;
    const HINT: &str = "⇥ Tab  ";
    if width <= HINT.width() {
        return suggestion_label(HINT, width);
    }
    format!("{HINT}{}", suggestion_label(text, width - HINT.width()))
}

fn suggestion_label(text: &str, width: usize) -> String {
    use unicode_width::UnicodeWidthStr;
    if text.width() <= width {
        text.to_owned()
    } else if width == 0 {
        String::new()
    } else {
        cut(text, width - 1)
    }
}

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

/// Each program's suggested models in picker order, each followed by the
/// ones its service lists, then the group's default; beside each, the
/// name its service gives it ("GPT-6.2 Sol"), else "".
fn model_rows(include_others: bool) -> impl Iterator<Item = (String, String)> {
    harness::Kind::ALL
        .into_iter()
        // the codex wrapper is no choice: its models run on OpenAI
        .filter(|&k| k != harness::Kind::Wrapper)
        .filter(move |&k| include_others || k != harness::Kind::Others)
        .flat_map(|k| {
            let f = k.features();
            let listed = f.listed.map(|l| l()).unwrap_or_default();
            f.models.iter().map(|m| ((*m).to_owned(), String::new())).chain(listed.into_iter().map(move |(m, name)| (format!("{}{m}", f.prefix), name)))
        })
        .chain([("default".to_owned(), String::new())])
}

/// `model_rows`' models alone.
fn model_ids() -> impl Iterator<Item = String> {
    model_rows(true).map(|(m, _)| m)
}

fn sign_in_choice(id: &str) -> Option<harness::sign_in::Provider> {
    harness::sign_in::Provider::named(id.strip_prefix("login:")?)
}

/// Why no OpenAI model is listed, when none is: the plan's list comes
/// with a sign-in.
fn unlisted() -> Option<&'static str> {
    harness::provider::Provider::group_account().models().is_empty().then_some("sign in to see the plan's models")
}

/// Whether /model and /spawn accept this choice.
fn known_model(m: &str) -> bool {
    let m = crate::model_names::openai_of(m);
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
    let m = crate::model_names::openai_of(m);
    harness::Kind::of(Some(&m)).features().typed(&m).to_owned()
}

/// The models by their shown names, for a usage line.
fn models_shown(default: bool) -> String {
    let choices = model_ids().filter(|m| default || m != "default").map(|m| shown(&m));
    let custom = harness::Kind::ALL
        .into_iter()
        .filter(|&k| k != harness::Kind::Wrapper)
        .map(|k| k.features())
        .filter(|f| !f.bare_aliases && f.listed.is_none() && !f.catalog_ids)
        .map(|f| format!("{}…", f.prefix));
    choices.chain(custom).chain(unlisted().map(str::to_owned)).collect::<Vec<_>>().join(", ")
}

/// The effort levels a member can think at (/effort), least first.
const EFFORTS: [&str; 6] = ["low", "medium", "high", "xhigh", "max", "default"];

fn efforts_for(kind: harness::Kind) -> &'static [&'static str] {
    kind.features().efforts.unwrap_or(&EFFORTS)
}

/// The steps of Tern's Members effort control: default first, then least to most.
fn effort_steps(kind: harness::Kind) -> impl Iterator<Item = &'static str> {
    let efforts = efforts_for(kind);
    std::iter::once("default").chain(efforts[..efforts.len() - 1].iter().copied())
}

fn members_effort_label<'a>(kind: harness::Kind, effort: &'a str, claude_default: &'a str) -> &'a str {
    if effort != "default" { effort } else { kind.features().default_effort.unwrap_or(claude_default) }
}

/// The roles a member can be given in the Members window, none first.
const ROLES: [Option<Role>; 4] = [None, Some(Role::Writer), Some(Role::Reviewer), Some(Role::Advisor)];

const COMMANDS: &[(&str, &str)] = &[
    ("/help", "show commands and keys"),
    ("/status", "show each member's state, model and context"),
    ("/model @name M", "switch a member's model; /model @name lists its choices"),
    ("/login [platform]", "sign-in help for Antigravity, Claude Code, or OpenAI"),
    ("/stop @name", "stop a member's turn (@all: everyone; $: your own running $ commands)"),
    ("/copy", "copy a recent message, or a code block, command, sha or link in it"),
    ("/recap", "show what merged, runs or waits for you since your last message"),
    ("/check", "show the project's check command or open its setup card"),
    ("/quit", "stop every member and leave, without asking (Ctrl+D asks first)"),
    ("/context @name", "show context use; Antigravity has no category breakdown"),
    ("/task title", "add a task now or schedule it with /task at 18:00 @bob title"),
    ("/assign 4 @bob", "give task 4 to bob and wake him"),
    ("/poll q | a | b", "ask everyone to vote; votes stay hidden until all members vote (/poll close 3 ends it)"),
    ("/vote 3 a why", "vote by option number or text, then say why; /vote alone reopens polls put off"),
    ("/review 3 ok [note]", "approve a task or plan, or use back with a reason to send it back"),
    ("/plan-delegate 3 [revoke]", "let a member approve plans for task 3 and its parts; revoke to take back approval"),
    ("/keep 12", "keep message 12 as a standing decision, or run again to stop keeping it"),
    ("/export 12", "save task 12's thread as Markdown; /export alone saves every message"),
    ("/merge @name", "fast-forward main to the member's ready commit after it rebases"),
    ("/compact @name", "compact a member's context after its turn (@all: everyone)"),
    ("/rewind @name", "take a member's conversation back to before a message without changing its files"),
    ("/effort @name L", "set how hard a member thinks: low, medium, high, xhigh, max or default"),
    ("/role @name R", "set a member's role: writer, reviewer, advisor or none (Members window: r)"),
    ("/btw @name Q", "ask a member aside, even mid-turn, without showing the group"),
    ("/spawn name", "add a member while the group runs; a model after the name: on it"),
    ("/logout openai", "choose to sign out of ChatGPT or remove the saved OpenAI API key"),
    ("/kill @name", "stop a member and take it out; its claimed tasks reopen"),
    ("/rename …", "rename a member or the session; /rename - clears the session name"),
    ("/restart", "rebuild Collab in its own project, then restart without losing member conversations"),
    ("/pause", "let turns finish and hold new posts and wakes until /resume or restart"),
    ("/resume", "end /pause: what waited goes to the members"),
    ("/clear", "clear contexts and stream; drop open, claimed and scheduled tasks (@ann: context only)"),
    ("/uses", "show local command and button counts, with never-used commands last"),
    ("/usage", "show group spending, limits, daily turns and each member's context"),
    ("/tape", "show tools and task stages in time; select a member's name to open its stream"),
    ("/web", "open this group in a browser"),
];

// Help's reading order, separate from the slash picker's order.
const HELP_COMMAND_GROUPS: &[(&str, &[&str])] = &[
    ("Group", &["/help", "/status", "/recap", "/usage", "/uses", "/tape", "/web", "/copy", "/export"]),
    (
        "Members",
        &["/model", "/effort", "/role", "/context", "/compact", "/rewind", "/clear", "/btw", "/stop", "/spawn", "/kill", "/rename", "/login", "/logout"],
    ),
    ("Tasks", &["/task", "/assign", "/review", "/plan-delegate", "/poll", "/vote", "/keep", "/merge", "/check"]),
    ("Session", &["/restart", "/pause", "/resume", "/quit"]),
];

fn help_commands() -> impl Iterator<Item = (&'static str, impl Iterator<Item = (&'static str, &'static str)>)> {
    HELP_COMMAND_GROUPS.iter().map(|&(head, names)| {
        (
            head,
            names.iter().filter_map(|name| {
                COMMANDS.iter().copied().find(|(usage, _)| usage.strip_prefix(*name).is_some_and(|rest| rest.is_empty() || rest.starts_with(' ')))
            }),
        )
    })
}

/// The boundary between whole blocks nearest the middle of their total height.
fn help_split(heights: impl Iterator<Item = usize> + Clone) -> usize {
    let total: usize = heights.clone().sum();
    let mut left = 0usize;
    heights
        .enumerate()
        .min_by_key(|&(_, height)| {
            let gap = (2 * left).abs_diff(total);
            left += height;
            gap
        })
        .map_or(0, |(i, _)| i)
}

/// The terminal's own keys, under tern's in its Help panel: what tern
/// does with a click or its native editor.
const TERM_KEYS: &[(&str, &str)] = &[
    ("Shift+↑ ↓  PgUp PgDn", "select a line in the stream; Enter opens it; Esc goes back to the end"),
    ("← → Home End", "move in the message; Ctrl+W deletes a word, Ctrl+U the line"),
    ("a click", "takes the button under it; Shift+drag selects text"),
    ("Ctrl+B", "show member branches, recent commits and pull requests, with the selected change"),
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
/// with words; a wake's "[collab] #3 @robin wrote to you:" head is
/// "#3 @robin:" before the line under it.
fn first_line(text: &str) -> String {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.next().unwrap_or_default();
    match first.strip_prefix("[collab] ").and_then(|h| h.strip_suffix(" wrote to you:")) {
        Some(who) => {
            let who = who.split_once(agents::SKILL_HINT_START).map_or(who, |(who, _)| who);
            format!("{who}: {}", lines.next().unwrap_or_default())
        }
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
    if scene == "question" {
        let (posts, posted) = mpsc::channel();
        app.hub.set_listener(posts);
        startup::forward(posted, tx.clone(), Ev::Post);
    }
    // in tern, its surface: the same scene as tern shows a group
    if let Some(session) = tsp::connect() {
        let _keep = tx;
        return app.run_tsp(session, rx, &mut None, &mut false, None);
    }
    let mut term = ratatui::init();
    let capture = mouse::capture();
    let _ = crossterm::execute!(io::stdout(), crossterm::event::EnableBracketedPaste);
    if capture {
        let _ = crossterm::execute!(io::stdout(), crossterm::event::EnableMouseCapture);
    }
    let mut result = read_keys(tx);
    while result.is_ok() && !app.quit {
        app.poll_endpoints();
        app.tick_spend_history();
        if let Err(e) = term.draw(|f| app.draw(f)) {
            result = Err(e);
            break;
        }
        match rx.recv_timeout(Duration::from_millis(if app.blooming().is_some() { 34 } else { 100 })) {
            Ok(ev) => {
                app.handle(ev);
                app.write_selection(term.backend_mut());
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    if capture {
        let _ = crossterm::execute!(io::stdout(), crossterm::event::DisableMouseCapture);
    }
    let _ = crossterm::execute!(io::stdout(), crossterm::event::DisableBracketedPaste);
    ratatui::restore();
    result.and(app.events.key_error.take().map_or(Ok(()), Err))
}

/// How many days the Spend sheet shows what the group spent on.
const DAYS: usize = 14;

#[cfg(test)]
mod tests;
