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
use crate::hub::{self, About, Hub, Posted, SYSTEM, cut, elapsed, for_each_mention, valid_name};
use crate::paths::Paths;
use crate::prompt::Prompt;
use crate::store::Refusal;
use crate::{md, server};

mod ci;
mod diags;
mod gitdiff;
mod matches;
mod refs;
mod secrets;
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
    Btw(String, String, Result<serde_json::Value, String>),
    /// The person's `$ command` ended: its card's id in `tools`, whether it
    /// succeeded, and its output as a member's Bash call gives it.
    Shell(String, bool, String),
    /// A member's failed turn is due to be retried: its name, and which
    /// try this is, so a turn that went on meanwhile is not retried.
    Retry(String, u32),
    /// A member started for a wake: its collab server joined, or waiting
    /// for it gave up.
    Joined(usize),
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
    e.who == SYSTEM && e.kind == Kind::Info && matches!(e.topic.as_str(), "news" | "update")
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
    let mut u = Usage { model: String::new(), used: 0, window: 0, rows: Vec::new() };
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

/// Where a member's last /context reply is kept, so a restart, which goes
/// on with its session, has its table at once.
fn context_file(paths: &Paths, name: &str) -> std::path::PathBuf {
    paths.data.join("context").join(format!("{name}.md"))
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
    /// Those /stop $ ended, by their `tools` id: on Windows taskkill leaves
    /// an exit code, not a signal, so their end alone does not say it.
    stopped: HashSet<String>,
    /// Permission requests waiting for an answer, oldest first.
    asks: VecDeque<usize>,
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
    /// What the group spent on each of the last DAYS days, by date, the
    /// last the day it was read: the Spend sheet's, read at the start and
    /// as each turn ends.
    days: Vec<(chrono::NaiveDate, f64)>,
    /// The /rewind picker's picked row: a turn's index.
    rewind_pick: String,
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
    /// When each task was first claimed, and what its owner had spent
    /// then: the done notice gets how long it took and what it cost.
    claims: HashMap<i64, (Instant, f64)>,
    /// Dones whose cost waits on their owner's turn end: the owner, the
    /// task, what it had spent at the claim, the done's card and its post.
    unpriced: Vec<(String, i64, f64, usize, i64)>,
    /// What all the members had spent at the last merge: the next one
    /// keeps what the group spent since.
    spent_merged: f64,
    checked: Option<std::time::Instant>,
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
    /// How many times in a row each member's turn failed and was set to
    /// be retried by collab; gone once a turn ends otherwise.
    retries: HashMap<String, u32>,
    /// tern's checklist of the board, kept with the board it was made from:
    /// it reads the parts done since, which only a new board changes.
    phases: std::cell::RefCell<(String, Option<serde_json::Value>)>,
    /// The tasks' measurements for the done cards' charts, read once and
    /// again after a new one.
    measured: std::cell::RefCell<Option<Vec<crate::store::Measured>>>,
    /// The repository's pull requests and issues for `#`, read by gh in the
    /// background when `#` is typed.
    gh_refs: std::cell::RefCell<refs::Cache>,
}

const MAX_ENTRIES: usize = 20_000;
/// A held task past this many times the median cost of a finished one is
/// over its budget, once BUDGET_KNOWN tasks have a cost.
const BUDGET: f64 = 3.0;
const BUDGET_KNOWN: usize = 5;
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

/// The commands, as /help and the list under a typed `/` show them.
/// What /model takes: Claude Code's aliases, and collab's own model back.
const MODELS: [&str; 5] = ["opus", "sonnet", "haiku", "fable", "default"];

/// The effort levels a member can think at (/effort), least first; default:
/// Claude Code's own.
const EFFORTS: [&str; 6] = ["low", "medium", "high", "xhigh", "max", "default"];

const COMMANDS: &[(&str, &str)] = &[
    ("/task title", "add a task to the board"),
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
    ("/model @name M", "switch a member's model: opus, sonnet, haiku, fable or default"),
    ("/effort @name L", "set how hard a member thinks: low, medium, high, xhigh, max or default"),
    (
        "/btw @name Q",
        "ask a member aside, even mid-turn: a fork of its conversation answers without tools; neither it nor the group sees it; the next carries its last 3 (/btw @name alone forgets them)",
    ),
    ("/spawn name", "add a member while the group runs"),
    ("/kill @name", "stop a member and take it out; its claimed tasks reopen"),
    ("/rename name", "name this session: shown here, in the terminal's title and in the members' Claude Code sessions; /rename - takes your name away"),
    ("/restart", "build collab if it is this project's, then stop every member and start again; members go on with their conversations"),
    ("/pause", "let members end the turns under way, then send them nothing new: posts and wakes wait; a restart ends the pause"),
    ("/resume", "end /pause: what waited goes to the members"),
    ("/clear", "clear the stream back to the welcome; spend, activity and the board stay"),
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

/// Runs the screen until the user quits. Returns whether the user asked
/// for /restart.
pub fn run(paths: Paths, names: Vec<String>, mut opts: Options) -> io::Result<bool> {
    paths.make_data()?;
    opts.name = std::fs::read_to_string(paths.data.join(NAME_FILE)).ok().map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
    crate::log::to_file(&paths.data.join("collab.log"))?;
    let (hub, _accept) = crate::server::start(&paths)?;
    let (tx, rx) = mpsc::channel::<Ev>();

    let (post_tx, post_rx) = mpsc::channel::<Posted>();
    hub.set_listener(post_tx);
    forward(post_rx, tx.clone(), Ev::Post);
    let (agent_tx, agent_rx) = mpsc::channel::<(usize, AgentEvent)>();
    forward(agent_rx, tx.clone(), |(i, e)| Ev::Agent(i, e));

    // in tern the session reads the keys
    let tsp = tsp::connect();
    if tsp.is_none() {
        // asked before the keys' reader starts, which would take the answer
        LIGHT.store(light_ground(), std::sync::atomic::Ordering::Relaxed);
        read_keys(tx.clone())?;
    }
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
            // the model and effort the person picked for it, before a restart
            (a.model, a.effort) = paths.picks(n);
            // its spend and contexts before a restart
            match hub.write(|s| s.turns(n, agents::CONTEXTS)) {
                Ok(turns) => a.carry(&turns),
                Err(e) => crate::log!("collab: @{n}'s turns: {e}"),
            }
            // a plan waiting holds it in plan mode across a restart
            a.planning = hub.write(|s| s.planning(n)).unwrap_or_else(|e| {
                crate::log!("collab: @{n}'s plan: {e}");
                false
            });
            a
        })
        .collect();
    // only a member going on with its session: a new one's table is not it
    let resumed: Vec<String> = agents.iter().filter(|a| a.session.is_some()).map(|a| a.name.clone()).collect();
    let usages = kept_usages(&paths, &resumed);
    let mut app = App {
        hub,
        paths,
        opts,
        agents,
        agent_tx,
        entries: Vec::new(),
        tools: HashMap::new(),
        shells: Vec::new(),
        stopped: HashSet::new(),
        asks: VecDeque::new(),
        turns: vec![(false, None); names.len()],
        runs: vec![None; names.len()],
        live: vec![None; names.len()],
        input: Prompt::default(),
        sel: None,
        detail: None,
        panel: None,
        crew: None,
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
        days: Vec::new(),
        rewind_pick: String::new(),
        steps: String::new(),
        prs: Vec::new(),
        pr_seen: HashMap::new(),
        pr_reading: HashSet::new(),
        watched: HashMap::new(),
        wide: false,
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
        spent_merged: 0.0,
        checked: None,
        unread: Vec::new(),
        opened: Vec::new(),
        quiet: false,
        tern: false,
        asked: None,
        waiting: false,
        waited: None,
        held: Vec::new(),
        paused: false,
        retries: HashMap::new(),
        phases: Default::default(),
        measured: Default::default(),
        gh_refs: Default::default(),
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
            "collab for {}. Members: {}. They start on their first message: a message wakes everyone, @name only that member. /help lists the commands.",
            app.paths.root.display(),
            names.iter().map(|n| format!("@{n}")).collect::<Vec<_>>().join(", ")
        ));
    }
    // the first start on a newer release: its notes, once
    let version = app.paths.data.join(VERSION_FILE);
    if let Some((head, notes)) = std::fs::read_to_string(&version).ok().and_then(|last| crate::update::news(&last, crate::update::notes)) {
        app.update_notice("news", head, notes);
    }
    let _ = std::fs::write(&version, env!("CARGO_PKG_VERSION"));
    app.read_days();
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
    app.resume_held(asked.as_deref(), &waking);
    for (name, about, msg) in told {
        if let Some(i) = agents::find(&app.agents, &name) {
            app.tell(i, about, msg);
        }
    }

    // the terminal's own title comes back on leaving, in tern too
    let _ = io::stdout().write_all(b"\x1b[22;0t");
    let result = if let Some(session) = tsp {
        app.run_tsp(session, rx)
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
        let result = app.run(&mut term, rx);
        if mouse {
            let _ = crossterm::execute!(io::stdout(), crossterm::event::DisableMouseCapture);
        }
        let _ = crossterm::execute!(io::stdout(), crossterm::event::DisableBracketedPaste);
        ratatui::restore();
        result
    };
    let _ = io::stdout().write_all(b"\x1b[23;0t");
    let _ = io::stdout().flush();
    // what members hold stays theirs, to go on with when collab starts again
    app.hub.stop();
    for a in &mut app.agents {
        a.kill();
    }
    // and nothing it started runs on: a check, the person's $ commands
    crate::server::stop_check();
    let _ = crate::proc::kill_groups(&app.shells, false);
    if app.restart && !app.input.is_empty() {
        let _ = std::fs::write(app.paths.data.join(DRAFT_FILE), app.input.text());
    }
    if app.restart {
        let _ = std::fs::write(app.paths.data.join(RESTARTED_FILE), app.asked.as_deref().unwrap_or_default());
        // no member builds now: one grown too big goes
        crate::agents::clean_builds(&app.paths, crate::agents::BUILD_LIMIT);
    }
    // the stream too, also on /quit: the next start shows it again
    if let Err(e) = app.keep() {
        crate::log!("collab: keeping the stream: {e}");
    }
    // also on /quit: the next start delivers them
    if !app.held.is_empty() {
        let lines: Vec<String> = app.held.iter().filter_map(|h| serde_json::to_string(h).ok()).collect();
        let _ = std::fs::write(app.paths.data.join(WAKES_FILE), lines.join("\n"));
    }
    result.map(|()| app.restart)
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

/// A usage limit's window as said: "five_hour" is "5-hour".
fn limit_name(name: &str) -> String {
    match name {
        "five_hour" => "5-hour".into(),
        "seven_day" => "7-day".into(),
        _ => name.replace('_', " "),
    }
}

/// When a usage limit resets (unix seconds), local time: its time within a
/// day, its weekday and time after.
fn resets_at(secs: i64) -> String {
    let Some(at) = chrono::DateTime::from_timestamp(secs, 0) else { return "later".into() };
    let at = at.with_timezone(&chrono::Local);
    let fmt = if at - chrono::Local::now() < chrono::TimeDelta::hours(24) { "at %H:%M" } else { "%a %H:%M" };
    at.format(fmt).to_string()
}

/// Sets the terminal's title; not from tests, which run in someone's terminal.
fn set_title(t: &str) {
    if !cfg!(test) {
        let _ = crossterm::execute!(io::stdout(), crossterm::terminal::SetTitle(t));
    }
}

impl App {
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

    fn run(&mut self, term: &mut ratatui::DefaultTerminal, rx: Receiver<Ev>) -> io::Result<()> {
        // in tern, what collab waits on shows in its tab, inbox and Agents widget
        let tern = std::env::var_os("TERM_PROGRAM").is_some_and(|t| t == "tern");
        let (mut reported, mut status, mut scratch) = (String::new(), String::new(), String::new());
        while !self.quit {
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
                self.stale = stale(&self.paths.root);
                self.announce_update();
                self.branches = branches(&self.paths.root, &self.agents);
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
            let ev = if self.agents.iter().any(|a| a.since.is_some()) || !self.hub.checks().is_empty() || bloom {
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

    /// The Spend sheet's days, read again: a turn ended, or collab started.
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
            Ev::Built(Ok(())) => {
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
                if !self.edit_queued(&k) && !self.recall(&k) {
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
                    && let Some(ix) = self.entries.iter().rposition(|e| e.agent == Some(i))
                {
                    self.retry(ix);
                }
            }
            Ev::Joined(i) => self.joined(i),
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
        for e in self.entries[self.entries.len().saturating_sub(KEPT)..].iter().filter(|e| e.under.is_empty()) {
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
            // a start's own lines come again with this one, not once per restart
            if k.who == SYSTEM && k.kind == Kind::Info && (k.topic == "restarted" || k.text.starts_with("collab for ")) {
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
            self.measured.borrow_mut().take();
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
        // message that mentions no one is for everyone
        let all = p.author == human && p.mentions.is_empty();
        let mut targets: Vec<usize> = if all { (0..self.agents.len()).collect() } else { Vec::new() };
        targets.retain(|&i| !self.agents[i].removed);
        for m in &p.mentions {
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
        for i in targets {
            let text = format!(
                "[collab] #{} @{} wrote to {}:\n{}\n\nCall `read` first: it has everything new in the group and the task board.",
                p.id,
                p.author,
                if all || p.mentions.iter().any(|m| m == "all") { "everyone" } else { "you" },
                p.body
            );
            self.tell(i, p.id, text);
        }
    }

    /// A claim notice starts a task's clock; a done notice gets the size of
    /// its change, how long since and what its owner spent ("· +184 −41 ·
    /// 14m · $1.20").
    fn receipt(&mut self, ix: usize, p: &Posted) {
        use std::fmt::Write as _;
        let Some(who) = actor(p) else { return };
        let verb = if p.kind == "claim" {
            "claimed task "
        } else if p.kind == "done" {
            "finished task "
        } else {
            return;
        };
        // "@who finished task 7 at 1a2b3c4 …": read in a notice from before collab kept its task and sha
        let rest = p.body.get(1 + who.len()..).and_then(|r| r.strip_prefix(' ')).and_then(|r| r.strip_prefix(verb));
        let id = rest.and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next()).and_then(|n| n.parse::<i64>().ok());
        let Some(id) = p.about.task.or(id) else { return };
        let Some(spent) = self.agents.iter().find(|a| a.name == who).map(Agent::cost) else { return };
        if p.kind == "claim" {
            // a task sent back and claimed again keeps its first clock
            self.claims.entry(id).or_insert((Instant::now(), spent));
            return;
        }
        let mut line = String::new();
        // the change from where it parts from the checkout
        let at = || rest?.trim_start_matches(|c: char| c.is_ascii_digit()).strip_prefix(" at ")?.split([' ', ';']).next().filter(|s| !s.is_empty());
        if let Some(sha) = p.about.sha.as_deref().or_else(at)
            && let Some(size) = crate::server::git(&self.paths.root, &["diff", "--shortstat", &format!("HEAD...{sha}")]).and_then(|s| shortstat(&s))
        {
            let _ = write!(line, " · {size}");
        }
        let before = self.claims.get(&id).map(|&(at, before)| {
            let _ = write!(line, " · {}", elapsed(at.elapsed()));
            before
        });
        if let Some(line) = line.strip_prefix(' ') {
            let _ = write!(self.entries[ix].text, "\n{line}");
        }
        // what it cost: Claude Code counts a turn's spend only at its end,
        // so a done in a turn is costed when that turn ends
        if let Some(before) = before {
            self.unpriced.push((who.to_owned(), id, before, ix, p.id));
            if !self.agents.iter().any(|a| a.name == who && matches!(a.status, Status::Working | Status::Asking)) {
                self.costed(who);
            }
        }
    }

    /// Member `who`'s turn ended (or it had none): each done of its that
    /// waits on its spend gets it, on the receipt and as the task's cost.
    fn costed(&mut self, who: &str) {
        use std::fmt::Write as _;
        let Some(spent) = self.agents.iter().find(|a| a.name == who).map(Agent::cost) else { return };
        let (mine, rest) = std::mem::take(&mut self.unpriced).into_iter().partition(|u| u.0 == who);
        self.unpriced = rest;
        for (_, id, before, ix, post) in mine {
            let cost = (spent - before).max(0.0);
            // kept with the task too, to weigh a change to what members spend
            let _ = self.hub.write(|s| s.add_metric(id, SYSTEM, "cost", cost, Some("$"), None, None).map(drop));
            // its card, unless dropped from the stream since
            if let Some(e) = self.entries.get_mut(ix).filter(|e| e.post == post) {
                let _ = write!(e.text, " · ${cost:.2}");
            }
        }
    }

    /// The task budget (omp's goal budget): a task member `i` holds whose
    /// spend since its claim passes BUDGET times the median cost of the
    /// finished tasks (once BUDGET_KNOWN of them have one) has its owner
    /// told, once, to wrap it up.
    fn over_budget(&mut self, i: usize) {
        let mut measured = Vec::new();
        let _ = self.hub.metrics(&mut measured);
        let mut costs: Vec<f64> = measured.iter().filter(|m| m.name == "cost").map(|m| m.last).collect();
        if costs.len() < BUDGET_KNOWN {
            return;
        }
        costs.sort_by(f64::total_cmp);
        let line = BUDGET * costs[costs.len() / 2];
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let (name, spent) = (self.agents[i].name.clone(), self.agents[i].cost());
        let me = format!("@{name}");
        // its own claim, not one in review
        let held = board.lines().filter_map(board_item).filter(|(_, state, _)| *state == me).filter_map(|(id, ..)| id.parse::<i64>().ok());
        let over: Vec<(i64, f64)> = held.filter_map(|id| Some((id, spent - self.claims.get(&id)?.1))).filter(|&(_, cost)| cost > line).collect();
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
        let mut held = Vec::new();
        if let Err(e) = self.hub.write(|s| s.held(&mut held)) {
            return self.error(format!("database error: {e}"));
        }
        let member = |n: &str| self.agents.iter().any(|a| !a.removed && a.name == n);
        let mut gone: Vec<(String, bool)> = Vec::new();
        for h in &held {
            let who = if h.review { h.reviewer.clone() } else { Some(h.owner.clone()) };
            if let Some(w) = who.filter(|w| !member(w))
                && !gone.contains(&(w.clone(), h.review))
            {
                gone.push((w, h.review));
            }
        }
        let mut handed = Vec::new();
        for (name, review) in gone {
            let result = if review {
                crate::server::hand_over_reviews(&self.hub, &name).map(|ids| handed.extend(ids))
            } else {
                let mut ids = Vec::new();
                self.hub.write(|s| s.release(&name, &mut ids)).and_then(|()| {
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
            "take open work, or start what moves the project".to_owned()
        } else {
            let list: String = kept.iter().map(|m| format!("\n- #{}: {}", m.id, m.body.lines().next().unwrap_or_default())).collect();
            format!(
                "take open work; else, if one of these the user keeps is a goal, open a task for its next step and invent no other work:{list}\n\nWith no goal among them (a rule is not one), start what moves the project"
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
                // an empty board and nothing said since its read: a wake would find nothing
                && (open > 0 || self.said_since_read(&name))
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
        let Some(e) = self.entries.get_mut(ix).filter(|e| e.topic == "failed") else { return };
        let Some(i) = e.agent.filter(|&i| !self.agents[i].removed) else { return };
        e.topic = "retried".into();
        let text = format!("[collab] Your last turn failed ({}). Go on from where you stopped.", e.detail);
        self.tell(i, 0, text);
    }

    /// The person's verdict on message `post`: when it is a plan from plan
    /// mode not yet approved, approved its author leaves plan mode, sent back
    /// it stays. Some(ok) then; None for any other message.
    fn plan_settled(&mut self, post: i64, ok: bool) -> Option<bool> {
        let found = self.hub.write(|s| -> stoolap::Result<_> {
            let Some((author, ..)) = s.plan(post)?.filter(|p| p.1 != "plan.approved") else { return Ok(None) };
            s.set_plan(post, if ok { "plan.approved" } else { "plan.back" })?;
            Ok(Some(author))
        });
        let author = match found {
            Ok(Some(author)) => author,
            Ok(None) => return None,
            Err(e) => {
                self.error(format!("could not settle plan #{post}: {e}"));
                return None;
            }
        };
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
        let a = &mut self.agents[i];
        if a.removed {
            return;
        }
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
        let now = a.status == Status::Idle && !a.joining;
        let text = match ((about > 0 || a.read_due) && now).then(|| server::read_for(&self.hub, &a.name)).flatten() {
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
        if self.agents[i].joining && !waited {
            let (hub, name) = (self.hub.clone(), self.agents[i].name.clone());
            match self.tx.clone() {
                Some(tx) => {
                    let _ = thread::Builder::new().name("join".into()).spawn(move || {
                        let start = Instant::now();
                        while hub.online_slot(&name).is_none() && start.elapsed() < JOIN_WAIT {
                            thread::sleep(Duration::from_millis(100));
                        }
                        let _ = tx.send(Ev::Joined(i));
                    });
                }
                None => self.joined(i),
            }
        }
    }

    /// Member `i`'s collab server joined, or waiting for it gave up: the
    /// wakes that waited go, with its read when it has one.
    fn joined(&mut self, i: usize) {
        let a = &mut self.agents[i];
        if !std::mem::take(&mut a.joining) {
            return;
        }
        let name = a.name.clone();
        let seen = self.hub.seen(&name);
        let hub = &self.hub;
        if let Err(e) = self.agents[i].flush(seen, || server::read_for(hub, &name)) {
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
        let detail = if diff.is_empty() { serde_json::to_string_pretty(input).unwrap_or_default() } else { String::new() };
        let name = self.agents[i].name.clone();
        let ix = self.entry(&name, Some(i), Kind::Tool(ToolState::Running), s, detail);
        self.entries[ix].diff = diff;
        ix
    }

    fn agent_event(&mut self, i: usize, e: AgentEvent) {
        let name = self.agents[i].name.clone();
        match e {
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
                    let rows = u.rows.iter().map(|(c, n, share)| format!("{c} {}K ({share}%)", n / 1000)).collect::<Vec<_>>().join(" · ");
                    self.info(format!("@{name}'s context: {}K of {}K · {rows}", u.used / 1000, u.window / 1000));
                }
                let file = context_file(&self.paths, &name);
                if let Err(e) = std::fs::create_dir_all(file.parent().unwrap_or(&self.paths.data)).and_then(|()| std::fs::write(&file, &t)) {
                    crate::log!("collab: @{name}'s context table: {e}");
                }
                self.usages.insert(name, u);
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
                self.turns[i].1 = Some(ix);
                self.runs[i] = None;
            }
            // a thought between tool calls leaves their run whole
            AgentEvent::Thinking(t) => {
                self.entry(&name, Some(i), Kind::Thinking, t, String::new());
            }
            AgentEvent::ToolUse { id, name: tool, input } => {
                if agents::is_quiet_tool(&tool) {
                    // a call still running stays what it is doing
                    if self.agents[i].calls.is_empty() {
                        self.agents[i].doing = Some(tool.trim_start_matches("mcp__collab__").to_owned());
                    }
                    return;
                }
                self.agents[i].calls.insert(id.clone(), crate::rules::call_key(&tool, &input));
                // no key in what it is doing
                self.agents[i].doing = Some(secrets::mask(&agents::summary(&tool, &input, &self.agents[i].dir)));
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
                if !self.entries[ix].diff.is_empty() {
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
                if let Some(key) = self.agents[i].calls.remove(&id) {
                    self.repeated(i, key, &text);
                }
                // every call answered: it thinks again, not runs its last tool
                if self.agents[i].calls.is_empty() {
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
            AgentEvent::Ask { request_id, tool, input, suggestions } => {
                let s = agents::summary(&tool, &input, &self.agents[i].dir);
                let detail = serde_json::to_string_pretty(&input).unwrap_or_default();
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
            AgentEvent::Context(tokens, ttl) => {
                let a = &mut self.agents[i];
                a.context = tokens;
                // a reply that only read the cache keeps it as long again
                if let Some(ttl) = ttl.or(a.cache.map(|c| c.1)) {
                    a.cache = Some((Instant::now(), ttl));
                }
            }
            AgentEvent::TurnEnd { is_error, cost, window, error } => {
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
                self.agents[i].on_turn_end(cost, window);
                // tern: a member's /context table once, after its first
                // turn, so the Context picker has it at once from then on
                if self.tern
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
                // kept, so a restart carries on from it
                let (spent, context) = (self.agents[i].cost(), self.agents[i].context);
                if let Err(e) = self.hub.write(|s| s.add_turn(&name, spent, context)) {
                    crate::log!("collab: @{name}'s turn: {e}");
                }
                self.read_days();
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
                    if let Some(after) = retry_after(&error, tries)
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
                let seen = self.hub.seen(&name);
                let hub = &self.hub;
                if let Err(e) = self.agents[i].flush(seen, || server::read_for(hub, &name)) {
                    self.error(format!("could not reach @{name}: {e}"));
                }
            }
            // silent in Claude Code's output otherwise: the person sees why
            // a member may have forgotten something
            AgentEvent::Compacted { auto, before, after } => {
                let how = if auto { "it was full" } else { "asked" };
                // no "0K" when Claude Code gave no count
                let text = match (before / 1000, after / 1000) {
                    (0, _) => format!("@{name}'s context was compacted ({how})"),
                    (k, 0) => format!("@{name}'s context was compacted ({how}; {k}K tokens before)"),
                    (k, a) => format!("@{name}'s context was compacted ({how}; {k}K → {a}K tokens)"),
                };
                let ix = self.entry(&name, Some(i), Kind::Info, text, String::new());
                self.entries[ix].topic = "compacted".into();
                // the board it read may be gone from its context: whole again
                self.hub.forget_board(&name);
                // a summary may drop what it holds and owes: the board's word
                // on it, after the turn under way (alive only: no start)
                if let Some(note) = self.compacted_note(&name)
                    && matches!(self.agents[i].status, Status::Idle | Status::Working | Status::Asking)
                {
                    self.tell(i, 0, note);
                }
                // one collab asked for, after a merge or /compact: its numbers
                // stay with the member's last finished task, to weigh it later
                if !auto && before > 0 && after > 0 {
                    let _ = self.hub.write(|s| {
                        let Some(task) = s.last_done(&name)? else { return Ok(()) };
                        s.add_metric(task, SYSTEM, "context before", before as f64, Some("tokens"), None, Some("compacted"))?;
                        s.add_metric(task, SYSTEM, "context after", after as f64, Some("tokens"), None, Some("compacted")).map(|_| ())
                    });
                }
            }
            // the shells it runs in the background now: one already known
            // keeps its start and output file
            AgentEvent::Jobs(now) => {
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
            }
            AgentEvent::Reply(u) => self.agents[i].last_reply = u,
            // one account's limits, so one word for the group: a window
            // that leaves "allowed" is said as it does, not again each call
            // that finds it so, though every member's calls report it; an
            // event may carry only some windows, so each is kept by its name
            // the Member sheet's head says it from now
            AgentEvent::Model(model) => {
                if let Some(init) = &mut self.agents[i].init {
                    init.model = model;
                }
            }
            AgentEvent::StopRefused(why) => self.error(format!("@{name} could not stop a background task: {why}")),
            AgentEvent::Limits(limits) => {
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
            // what the person might write next, to the member that thought
            // of it: the empty composer offers it, Tab takes it;
            // not one that guesses collab's own word to it
            AgentEvent::Suggestion(text) => {
                let text = text.trim();
                if !text.is_empty() && !text.starts_with("[collab]") {
                    let mine = format!("@{name} ");
                    self.ghosts.retain(|g| !g.starts_with(&mine));
                    self.ghosts.push(format!("{mine}{text}"));
                }
            }
            AgentEvent::Exited if self.agents[i].resuming => {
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
                a.joining = false;
                for (about, text) in std::mem::take(&mut a.queue) {
                    self.tell(i, about, text);
                }
            }
            AgentEvent::Exited => {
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
                self.agents[i].on_exit();
                // told mid-turn and that turn never ended: no point to go back to
                self.agents[i].turns.retain(|t| !t.uuid.is_empty());
                // a rewind waited for it to end: the fork starts on its note
                if let Some(note) = self.agents[i].rewound.take() {
                    self.tell(i, 0, note);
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
                // on the list ↑↓ pick a conversation and Enter opens it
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
                        self.panel = Some((Panel::Inbox, 0));
                    }
                    return;
                }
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
                KeyCode::Down => self.panel = Some((Panel::Members, (at + 1).min(MODELS.len() as u16 - 1))),
                KeyCode::Enter => {
                    self.on_msg(tsp::Msg::SetModel(i, MODELS[(at as usize).min(MODELS.len() - 1)].to_owned()));
                }
                KeyCode::Left | KeyCode::Right => {
                    let to = if k.code == KeyCode::Left { effort.saturating_sub(1) } else { (effort + 1).min(EFFORTS.len() - 1) };
                    self.on_msg(tsp::Msg::SetEffort(i, EFFORTS[to].to_owned()));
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
                Panel::Model(_) => MODELS.len(),
                Panel::Effort(_) => EFFORTS.len(),
                _ => turns,
            };
            let at = (at as usize).min(rows.saturating_sub(1));
            match k.code {
                KeyCode::Up | KeyCode::Down if rows > 0 => {
                    let to = if k.code == KeyCode::Up { at.saturating_sub(1) } else { (at + 1).min(rows - 1) };
                    self.panel = Some((open, to as u16));
                    // the newest first: the preview shows the one picked
                    if let Panel::Rewind(_) = open {
                        self.rewind_pick = (turns - 1 - to).to_string();
                    }
                }
                KeyCode::Enter if rows > 0 => {
                    let m = match open {
                        Panel::Model(_) => tsp::Msg::Model(MODELS[at].to_owned()),
                        Panel::Effort(_) => tsp::Msg::Effort(EFFORTS[at].to_owned()),
                        _ => tsp::Msg::Rewind((turns - 1 - at).to_string()),
                    };
                    self.on_msg(m);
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
        if matches!(e.kind, Kind::Ask(_)) || !e.under.is_empty() {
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
        match cmd {
            "/quit" | "/exit" => self.quit = true,
            "/uses" => self.uses(),
            "/spend" => self.panel = Some((Panel::Spend, 0)),
            "/tape" => self.tape = true,
            "/restart" => self.restart(),
            "/pause" => self.pause(true),
            "/resume" => self.pause(false),
            "/rename" => self.rename(rest),
            // the stream starts over at the welcome; spend and activity stay
            "/clear" => self.drop_oldest(self.entries.len()),
            "$" if !rest.is_empty() => self.shell(rest),
            // both screens list them in a panel
            "/help" => self.panel = Some((Panel::Keys, 0)),
            "/copy" => {
                self.copy_pick.clear();
                self.panel = Some((Panel::Copy, 0));
            }
            // the user sees everything, so is never behind
            "/task" if !rest.is_empty() => {
                if let Err(e) = self.hub.add_task(rest, &human, None, &[], i64::MAX, &mut String::new()) {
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
                match crate::server::review(&self.hub, &self.paths.root, &human, id, verdict == "ok", note, findings, &[], nits, &mut out) {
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

    /// Adds a member while the group runs; it starts on its first message.
    fn spawn(&mut self, rest: &str) {
        let name = rest.trim_start_matches('@');
        if !valid_name(name) || name == self.opts.human {
            return self.info("/spawn name: 1 to 32 of a-z 0-9 _ -, not yours".into());
        }
        match agents::find(&self.agents, name) {
            Some(i) if !self.agents[i].removed => return self.info(format!("@{name} is already a member")),
            Some(i) => {
                self.agents[i].removed = false;
                self.agents[i].status = Status::NotStarted;
            }
            None => {
                let dir = agents::workdir(&self.paths, name);
                self.agents.push(Agent::new(name, dir, None, None));
                self.turns.push((false, None));
                self.runs.push(None);
                self.live.push(None);
            }
        }
        self.sync_roster();
        self.info(format!("@{name} is a member; it starts on its first message"));
    }

    /// Takes a member out: its process stops and its claimed tasks reopen.
    /// /rewind @name: its points to rewind to, newest first (tern: a
    /// picker); /rewind @name N goes back to the Nth, its conversation
    /// forked just before that message. Files are not rewound.
    /// /model @name [MODEL]: a member's model, switched at once (its
    /// next turn on it) and kept for its next process; none: tern's picker,
    /// or what it runs on and the choices.
    fn model(&mut self, rest: &str) {
        let mut words = rest.split_whitespace();
        let name = words.next().unwrap_or_default().trim_start_matches('@');
        let Some(i) = agents::find(&self.agents, name).filter(|&i| !self.agents[i].removed) else {
            return self.info(format!("/model @name MODEL: one of {}", MODELS.join(", ")));
        };
        match words.next() {
            // the picker, on both screens; the terminal's on the one it runs on
            None => {
                let on = self.agents[i].model.as_deref().unwrap_or("default");
                let at = if self.tern { 0 } else { MODELS.iter().position(|m| *m == on).unwrap_or(0) };
                self.panel = Some((Panel::Model(i), at as u16));
            }
            Some(m) if MODELS.contains(&m) => self.set_model(i, m),
            Some(m) => self.info(format!("/model @{name} {m}: not one of {}", MODELS.join(", "))),
        }
    }

    /// What member `i` runs on: the model its process said, else the one it
    /// starts on.
    fn model_of(&self, i: usize) -> String {
        let a = &self.agents[i];
        match a.init.as_ref().filter(|x| !x.model.is_empty()) {
            Some(x) => x.model.clone(),
            None => a.model.clone().or(self.opts.model.clone()).unwrap_or_else(|| "Claude Code's default".into()),
        }
    }

    /// Member `i` switches to `m` (one of `MODELS`; "default" is collab's
    /// --model, else Claude Code's own).
    pub(crate) fn set_model(&mut self, i: usize, m: &str) {
        let own = (m != "default").then(|| m.to_owned());
        let a = &mut self.agents[i];
        let name = a.name.clone();
        match a.set_model(own, self.opts.model.as_deref()) {
            Ok(()) => self.info(format!("@{name} now runs on {m}; its prompt cache starts cold")),
            Err(e) => self.error(format!("could not switch @{name}'s model: {e}")),
        }
        self.keep_picks();
    }

    /// Keeps the members' models and efforts for collab's next start.
    fn keep_picks(&self) {
        let picks = self.agents.iter().map(|a| (a.name.as_str(), a.model.as_deref(), a.effort.as_deref()));
        if let Err(e) = self.paths.keep_picks(picks) {
            crate::log!("collab: keeping the members' models and efforts: {e}");
        }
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
        let cmd = match self.agents[i].btw(&self.paths, &self.opts, question) {
            Ok(Some(cmd)) => cmd,
            Ok(None) => return self.info(format!("@{name} has no conversation yet to ask aside")),
            Err(e) => return self.error(format!("could not ask @{name} aside: {e}")),
        };
        let Some(tx) = self.tx.clone() else { return };
        let name = self.agents[i].name.clone();
        self.info(format!("asking @{name} aside: {question}"));
        let question = question.to_owned();
        let _ = thread::Builder::new().name("btw".into()).spawn(move || {
            let mut cmd = cmd;
            let answer = match cmd.stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output() {
                Ok(o) => agents::btw_result(&o.stdout).ok_or_else(|| format!("Claude Code ended with {}", o.status)),
                Err(e) => Err(e.to_string()),
            };
            let _ = tx.send(Ev::Btw(name, question, answer));
        });
    }

    /// A side question's answer: the member's, marked btw, then what it
    /// cost; a turn that ended without one (it reached for a tool) says so.
    /// An answer joins the member's side thread.
    fn btw_answer(&mut self, name: &str, question: String, answer: Result<serde_json::Value, String>) {
        let i = agents::find(&self.agents, name);
        let r = match answer {
            Ok(r) => r,
            Err(e) => return self.error(format!("@{name}'s side answer failed: {e}")),
        };
        let Some(text) = r["result"].as_str().filter(|t| r["is_error"] != true && !t.trim().is_empty()) else {
            let why = r["subtype"].as_str().unwrap_or("no answer");
            return self.error(format!("@{name} gave no side answer ({why})"));
        };
        if let Some(i) = i {
            self.agents[i].side_answer(question, text.to_owned());
        }
        self.entry(name, i, Kind::Text, format!("**btw** {text}"), String::new());
        let cost = r["total_cost_usd"].as_f64().unwrap_or(0.0);
        let cached = r["usage"]["cache_read_input_tokens"].as_u64().unwrap_or(0);
        self.info(format!("@{name}'s side answer: ${cost:.2}, {}k tokens read from its cache; not in its conversation", cached / 1000));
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

    fn rewind(&mut self, rest: &str) {
        let mut words = rest.split_whitespace();
        let name = words.next().unwrap_or_default().trim_start_matches('@');
        let Some(i) = agents::find(&self.agents, name).filter(|&i| !self.agents[i].removed) else {
            return self.info("/rewind @name: that member's messages, to go back to before one".into());
        };
        if self.agents[i].turns.is_empty() {
            return self.info(format!("@{name} has no message to go back to before yet in this run of collab"));
        }
        match words.next().map(str::parse::<usize>) {
            None => {
                self.rewind_pick.clear();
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
    /// note would start a turn for nothing.
    fn compacted_note(&self, name: &str) -> Option<String> {
        let mut held = Vec::new();
        self.hub.write(|s| s.held(&mut held)).ok()?;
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
    fn rewind_to(&mut self, i: usize, k: usize) {
        let name = self.agents[i].name.clone();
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
        for i in 0..self.agents.len() {
            if named.iter().any(|n| n == "all" || *n == self.agents[i].name)
                && let Err(e) = self.agents[i].interrupt()
            {
                let name = self.agents[i].name.clone();
                self.error(format!("could not interrupt @{name}: {e}"));
            }
        }
    }

    /// Starts collab again. When collab is built from this project, the
    /// new build is made first: the restart comes when it succeeds.
    fn restart(&mut self) {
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
        if name.is_empty() {
            match &self.opts.name {
                Some(n) => self.info(format!("This session is {n}. /rename name changes it, /rename - takes it away.")),
                None => self.info("This session has no name: /rename name gives it one.".into()),
            }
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
        if agents::find(&self.agents, who).is_none() {
            return self.info(format!("@{who} is not a member"));
        }
        let mut title = String::new();
        match self.hub.write(|s| s.claim(id, who, &mut title)) {
            Ok(None) => {
                let human = self.opts.human.clone();
                let _ = self.hub.post(&human, "assign", &format!("@{who} task {id} is yours: {title}"));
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

    /// Fast-forwards the main checkout to a member's branch, at the commit
    /// the member marked ready if it did. A branch that is not ahead of it
    /// is refused, and its owner is told to rebase.
    fn merge(&mut self, rest: &str) {
        let Some(who) = rest.strip_prefix('@').filter(|w| !w.is_empty() && !w.contains(' ')) else {
            return self.info("/merge @name".into());
        };
        let branch = format!("collab/{who}");
        let git = |args: &[&str]| std::process::Command::new("git").arg("-C").arg(&self.paths.root).args(args).output();
        let head = |git_out: io::Result<std::process::Output>| {
            git_out.ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        };
        if head(git(&["rev-parse", "--verify", "--quiet", &branch])).is_none() {
            return self.info(format!("there is no branch {branch}"));
        }
        let Some(base) = head(git(&["rev-parse", "--abbrev-ref", "HEAD"])).filter(|b| b != "HEAD") else {
            return self.info("the main checkout is not on a branch".into());
        };
        let marked = self.hub.ready_at(who);
        let target = marked.clone().unwrap_or_else(|| branch.clone());
        // an amend or rebase after the mark leaves the marked commit off the branch
        if marked.is_some() && head(git(&["merge-base", "--is-ancestor", &target, &branch])).is_none() {
            self.hub.clear_ready(who);
            let _ = self.hub.notice_to(
                "merge",
                &format!("@{who} {branch} changed since you marked it ready; call ready again for what should be merged"),
                Some(who),
                About { sha: marked, ..About::of(who, None, Some("merge.fail")) },
            );
            return;
        }
        if head(git(&["merge-base", "--is-ancestor", "HEAD", &target])).is_none() {
            self.hub.clear_ready(who);
            let _ = self.hub.notice_to(
                "merge",
                &format!(
                    "@{who} {branch} does not fast-forward {base}: rebase it on {base}, resolve the conflicts, ask for review again, then call ready again"
                ),
                Some(who),
                About { sha: marked, ..About::of(who, None, Some("merge.fail")) },
            );
            return;
        }
        let before = head(git(&["rev-parse", "--short", "HEAD"])).unwrap_or_default();
        match git(&["merge", "--ff-only", "--quiet", &target]) {
            Ok(o) if o.status.success() => {
                self.hub.clear_ready(who);
                let after = head(git(&["rev-parse", "--short", "HEAD"])).unwrap_or_default();
                if before == after {
                    return self.info(format!("{branch} has nothing new for {base}"));
                }
                let range = format!("{before}..{after}");
                let stat = head(git(&["diff", "--shortstat", &range])).unwrap_or_default();
                let task = self.hub.write(|s| s.last_done(who)).ok().flatten();
                let about = About { sha: head(git(&["rev-parse", "HEAD"])), ..About::of(who, task, Some("merge.ok")) };
                // how far a push is behind, so no one has to look (semih #5169)
                let ahead = head(git(&["rev-parse", "--abbrev-ref", "@{upstream}"]))
                    .zip(head(git(&["rev-list", "--count", "@{upstream}..HEAD"])))
                    .map_or(String::new(), |(up, n)| format!("; {base} is {n} commit{} ahead of {up}", if n == "1" { "" } else { "s" }));
                let _ = self.hub.notice_to("merge", &format!("merged {branch} into {base} ({range}): {stat}{ahead}"), None, about);
                agents::main_tree(&self.paths);
                // what the whole group spent since the last merge, reviews and
                // reads too, stays with the merged task as its group cost
                let spent: f64 = self.agents.iter().map(Agent::cost).sum();
                let group = (spent - std::mem::replace(&mut self.spent_merged, spent)).max(0.0);
                if let Some(task) = task {
                    let _ = self.hub.write(|s| s.add_metric(task, SYSTEM, "group cost", group, Some("$"), None, None));
                }
                if marked.is_some() && head(git(&["rev-parse", &branch])) != marked {
                    self.info(format!("{branch} has commits after the one marked ready; they were not merged"));
                }
                // its work is in: a big context is compacted, so each later
                // call reads less
                if let Some(i) = crate::agents::find(&self.agents, who)
                    && compacts_after_merge(self.agents[i].context, self.agents[i].window)
                    && let Err(e) = self.agents[i].compact()
                {
                    self.error(format!("could not reach @{who}: {e}"));
                }
            }
            Ok(o) => {
                let why = format!("git merge {branch}: {}", String::from_utf8_lossy(&o.stderr).trim());
                // its member, told collab merges now, hears it did not
                if marked.is_some() {
                    self.hub.clear_ready(who);
                    let _ = self.hub.notice_to(
                        "merge",
                        &format!("@{who} {branch} was not merged; call ready again once it is fixed:\n{why}"),
                        Some(who),
                        About { sha: marked, ..About::of(who, None, Some("merge.fail")) },
                    );
                }
                self.error(why);
            }
            Err(e) => self.error(format!("could not run git: {e}")),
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
                    // the account's limits as the last call left them
                    for l in &self.limits {
                        let color = if l.used >= 0.9 {
                            Color::Red
                        } else if l.used >= 0.75 {
                            Color::Yellow
                        } else {
                            Color::Cyan
                        };
                        lines.push(Line::raw(""));
                        lines.push(Line::from(vec![
                            Span::raw(format!("{} limit  ", limit_name(&l.name))),
                            Span::styled(meter(l.used, 20), Style::default().fg(color)),
                            Span::raw(format!(" {:.0}%", l.used * 100.0)),
                            Span::styled(format!(" · resets {}", resets_at(l.resets)), dim),
                        ]));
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
                        let title = format!("@{} context at each turn's end, now {now}K; a merge compacts past {}K", a.name, COMPACT_AT / 1000);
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
                    let name_w = members.iter().map(|a| a.name.len() + 1).max().unwrap_or(0);
                    for a in &members {
                        let context = if a.window > 0 { format!("  {}K of {}K tokens", a.context / 1000, a.window / 1000) } else { String::new() };
                        lines.push(Line::from(vec![
                            Span::styled(format!("{:<name_w$}", format!("@{}", a.name)), bold),
                            Span::styled(context, dim),
                            Span::raw(format!("  ${:.2}", a.cost())),
                        ]));
                    }
                    " Spend · ↑↓ scroll · Esc closes "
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
                _ => scroll,
            };
            f.render_widget(Clear, area);
            f.render_widget(p.scroll((top, 0)), area);
            // a click on a conversation's two rows opens it, as Enter
            if open == Panel::Inbox && self.reading.is_none() {
                let rows = self.inbox().into_iter().map(|(i, ..)| Some(tsp::Msg::Read(Some(i))));
                self.hit_rows(area.inner(ratatui::layout::Margin { horizontal: 1, vertical: 1 }), top as usize, 2, rows);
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
            self.hub.set_doing(&a.name, &activity(a), a.since);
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
        // too wide for the terminal: a member's context goes first, then
        // the members' part ends in "…", so the spend and the key stay whole
        let (mut spans, mut hits) = self.status_members(&shown, true, peek);
        if area.width > 0 && width(&spans) + width(&tail) > area.width {
            (spans, hits) = self.status_members(&shown, false, peek);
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
    fn status_members(&self, shown: &[&Agent], context: bool, peek: impl Fn(String) -> tsp::Msg) -> (Vec<Span<'_>>, Vec<(u16, u16, tsp::Msg)>) {
        let dim = Style::default().fg(Color::DarkGray);
        let mut spans: Vec<Span> = Vec::new();
        let mut hits = Vec::new();
        let width = |spans: &[Span]| spans.iter().map(|s| s.width() as u16).sum::<u16>();
        let mut hit = |start: u16, spans: &[Span], m: tsp::Msg| hits.push((start, width(spans), m));
        for a in shown {
            let start = width(&spans);
            let (dot, color) = dot(a);
            spans.push(Span::styled(format!("{dot} "), Style::default().fg(color)));
            spans.push(Span::styled(a.name.clone(), Style::default().add_modifier(Modifier::BOLD)));
            // what a member does and since when the dock's spinner row says
            // (poll 21); one stopped or not started it has not, so it stays
            if matches!(a.status, Status::Exited | Status::NotStarted) {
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
        picker(head, &e.text, &ANSWERS.map(|a| a.0), at, keys.into(), width)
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
    /// picked in it runs on; tern's keeps 0.
    fn members_at(&self) -> u16 {
        if self.tern {
            return 0;
        }
        let a = self.agents.iter().filter(|a| !a.removed).find(|a| Some(&a.name) == self.crew.as_ref()).or(self.agents.iter().find(|a| !a.removed));
        let on = a.and_then(|a| a.model.as_deref()).unwrap_or("default");
        MODELS.iter().position(|m| *m == on).unwrap_or(0) as u16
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
        if let Some(t) = a.since {
            head.push(Span::styled(format!("  for {}", elapsed(t.elapsed())), Style::default().fg(Color::Yellow)));
        }
        let mut lines = vec![Line::from(head)];
        let mut facts: Vec<Vec<Span<'static>>> = Vec::new();
        if let Some((text, style)) = context_span(a.context, a.window) {
            let mut context = vec![Span::styled("context ", dim), Span::styled(text, style)];
            if a.window > 0 {
                context.push(Span::styled(format!(" ({}K of {}K tokens)", a.context / 1000, a.window / 1000), dim));
            }
            facts.push(context);
        }
        facts.push(vec![Span::styled(format!("spent ${:.2}", a.cost()), dim)]);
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
            meta.extend(tsp::cache_state(a).map(|c| c.0));
            head.push(Span::styled(format!("{dot} "), Style::default().fg(color)));
            head.push(Span::styled(format!("@{}", a.name), Style::default().add_modifier(Modifier::BOLD)));
            head.push(Span::styled(format!("  {}", meta.join(" · ")), Style::default().fg(Color::Gray)));
            let working = matches!(a.status, Status::Working | Status::Asking);
            if let Some(t) = a.since.filter(|_| working) {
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
                facts.push(format!("{}K of {}K tokens", a.context / 1000, a.window / 1000));
            }
            if a.cost() > 0.0 {
                facts.push(format!("${:.2}", a.cost()));
            }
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
        let block = Block::default()
            .borders(Borders::ALL)
            .title(hint(&format!(" Members · @{} runs on {} at {effort} effort ", a.name, self.model_of(i)), area.width))
            .title_bottom(Line::styled(hint(" Tab member · ↑↓ model · Enter switches it · ←→ effort · Esc closes ", area.width), dim));
        let names: Vec<Line> = members
            .iter()
            .enumerate()
            .map(|(n, (_, a))| {
                let (dot, color) = dot(a);
                let line = Line::from(vec![Span::styled(format!("{dot} "), Style::default().fg(color)), Span::raw(format!("@{}", a.name))]);
                if n == picked { line.patch_style(Modifier::REVERSED | Modifier::BOLD) } else { line }
            })
            .collect();
        let mut rows: Vec<Line> = MODELS
            .iter()
            .enumerate()
            .map(|(n, &m)| {
                let mark = if m == model { Span::styled(" ✓ ", Style::default().fg(Color::Green)) } else { Span::raw("   ") };
                let detail =
                    if m == "default" { self.opts.model.as_ref().map_or("Claude Code's own".to_owned(), |d| format!("collab's: {d}")) } else { String::new() };
                let line = Line::from(vec![mark, Span::raw(format!("{m:<9}")), Span::styled(detail, dim)]);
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
        for &e in &EFFORTS {
            names_row.push(Span::styled(format!("{e:<STEP$}"), if e == effort { cyan } else { dim }));
        }
        rows.push(Line::from(names_row));
        // each column as wide as its lines, the facts the rest; the panel
        // as high as its longest column
        let rail_w = members.iter().map(|(_, a)| a.name.chars().count() as u16 + 5).max().unwrap_or(8);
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
        self.hit_rows(models, 0, 1, MODELS.iter().map(|m| Some(tsp::Msg::SetModel(i, (*m).to_owned()))));
        // a click on a level, on its bar or its name, sets it
        if bar_row + 2 <= models.height {
            for (n, &e) in EFFORTS.iter().enumerate() {
                let x = 1 + (n * STEP) as u16;
                let rect = Rect { x: models.x + x, y: models.y + bar_row, width: (STEP as u16).min(models.width.saturating_sub(x)), height: 2 };
                self.hit(rect, tsp::Msg::SetEffort(i, e.to_owned()));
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
        let mark = |on: bool| if on { Span::styled("✓ ", Style::default().fg(Color::Green)) } else { Span::raw("  ") };
        let (title, sub, rows): (String, String, Vec<Line>) = match open {
            Panel::Model(_) => {
                let on = a.model.as_deref().unwrap_or("default");
                let rows = MODELS
                    .iter()
                    .map(|&m| {
                        let mut detail = match m {
                            "default" => self.opts.model.as_ref().map_or("Claude Code's own".to_owned(), |d| format!("collab's: {d}")),
                            _ => String::new(),
                        };
                        if m == on {
                            detail = if detail.is_empty() { "now".into() } else { format!("{detail} · now") };
                        }
                        Line::from(vec![mark(m == on), Span::raw(format!("{m:<10}")), Span::styled(detail, dim)])
                    })
                    .collect();
                (format!(" Model · @{} ", a.name), format!("Runs on {}; a switch starts its prompt cache cold", self.model_of(i)), rows)
            }
            Panel::Effort(_) => {
                let on = a.effort.as_deref().unwrap_or("default");
                let levels = EFFORTS.len() - 1;
                let rows = EFFORTS
                    .iter()
                    .enumerate()
                    .map(|(n, &e)| {
                        // a bar of its depth; default none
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
                (format!(" Rewind @{} ", a.name), "Back to before a message; files stay as they are".into(), rows)
            }
        };
        let block = Block::default().borders(Borders::ALL).title(title).title_bottom(Line::styled(" ↑↓ pick · Enter takes it · Esc closes ", dim));
        f.render_widget(Clear, area);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let [sub_area, _, body] = Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Min(1)]).areas(inner);
        f.render_widget(Paragraph::new(Line::styled(sub, dim)), sub_area);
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
                    spans.push(Span::styled(format!("  {}K of {}K", a.context / 1000, a.window / 1000), dim));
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
        let saved = self.usages.get(&a.name);
        let mut lines = Vec::new();
        let wait = match a.status {
            Status::NotStarted | Status::Exited => Some(format!("@{} is not running: it has no context", a.name)),
            _ if saved.is_some() => None,
            _ if a.window > 0 => {
                Some(format!("{}K of {}K tokens; its table by category comes once @{}'s turn ends", a.context / 1000, a.window / 1000, a.name))
            }
            _ => Some(format!("its table by category comes once @{}'s turn ends", a.name)),
        };
        if let Some(w) = wait {
            lines.push(Line::styled(w, dim));
            lines.push(Line::raw(""));
        }
        if let Some(u) = saved.map(|u| live(u, a.context)) {
            // "14.6k", as Claude Code writes them
            let k = |n: u64| match n {
                0..1000 => n.to_string(),
                1000..1_000_000 => format!("{:.1}k", n as f64 / 1e3).replace(".0k", "k"),
                _ => format!("{:.1}m", n as f64 / 1e6).replace(".0m", "m"),
            };
            lines.push(Line::from(vec![
                Span::styled(u.model.clone(), Style::default().add_modifier(Modifier::BOLD)),
                Span::styled(format!("  {} of {} tokens", k(u.used), k(u.window)), dim),
            ]));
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
                Line::styled("a message wakes everyone, @name only that member · /help", Style::default().add_modifier(Modifier::DIM)),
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

/// The member a notice of collab's is about: its actor, or the @name it
/// starts with in a notice from before collab kept that.
fn actor(p: &Posted) -> Option<&str> {
    p.about.actor.as_deref().or_else(|| p.body.strip_prefix('@')?.split_once(' ').map(|(who, _)| who))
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
fn base64(s: &str, out: &mut String) {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    for c in s.as_bytes().chunks(3) {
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
fn branches(root: &Path, agents: &[Agent]) -> HashMap<String, (u32, u32)> {
    let mut out = HashMap::new();
    for a in agents.iter().filter(|a| !a.removed) {
        let range = format!("HEAD...collab/{}", a.name);
        let Ok(o) = std::process::Command::new("git").arg("-C").arg(root).args(["rev-list", "--left-right", "--count", &range]).output() else { continue };
        let text = String::from_utf8_lossy(&o.stdout);
        if let (true, Some((behind, ahead))) = (o.status.success(), text.trim().split_once('\t'))
            && let (Ok(behind), Ok(ahead)) = (behind.parse(), ahead.parse())
        {
            out.insert(a.name.clone(), (ahead, behind));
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
    /// A screen with no members running and the group in memory: for tests
    /// and `collab screen`.
    fn offline(names: &[&str]) -> App {
        let db = stoolap::Database::open_in_memory().expect("an in-memory database");
        crate::store::init_schema(&db).expect("the schema");
        let hub = Arc::new(Hub::new(crate::store::Session::new(db).expect("a session")).expect("a hub"));
        let root = std::env::temp_dir();
        App {
            hub,
            paths: Paths::new(root.clone(), root.join("unused.sock")),
            opts: Options { model: None, permission_mode: None, human: "semih".into(), resume: Vec::new(), name: None },
            agents: names.iter().map(|n| Agent::new(n, root.clone(), None, None)).collect(),
            agent_tx: mpsc::channel().0,
            entries: Vec::new(),
            tools: HashMap::new(),
            shells: Vec::new(),
            stopped: HashSet::new(),
            asks: VecDeque::new(),
            turns: vec![(false, None); names.len()],
            runs: vec![None; names.len()],
            live: vec![None; names.len()],
            input: Prompt::default(),
            sel: None,
            detail: None,
            panel: None,
            crew: None,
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
            days: Vec::new(),
            rewind_pick: String::new(),
            steps: String::new(),
            prs: Vec::new(),
            pr_seen: HashMap::new(),
            pr_reading: HashSet::new(),
            watched: HashMap::new(),
            wide: false,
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
            spent_merged: 0.0,
            checked: None,
            unread: Vec::new(),
            opened: Vec::new(),
            quiet: true,
            tern: false,
            asked: None,
            waiting: false,
            waited: None,
            held: Vec::new(),
            paused: false,
            retries: HashMap::new(),
            phases: Default::default(),
            measured: Default::default(),
            gh_refs: Default::default(),
        }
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
    let mut app = App::offline(&["claude", "alice", "bob"]);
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
            let dir = std::env::temp_dir().join(format!("collab-screen-{}", std::process::id()));
            let file = dir.join("src/tui.rs");
            std::fs::create_dir_all(dir.join("src"))?;
            std::fs::write(&file, "fn draw(&self) {\n    let rows = self.rows();\n    let h = rows.len().clamp(1, 8);\n    self.input(h);\n}\n")?;
            let edit = serde_json::json!({ "file_path": file, "old_string": "    let h = rows.len().clamp(3, 10);", "new_string": "    let h = rows.len().clamp(1, 8);" });
            app.agents[2].dir = dir.clone();
            app.posted(post(1, "semih", "say", "How does the new screen look?"));
            app.posted(post(2, "claude", "decision", "**Wave 1**, in parallel:\n- **@alice** the tool rows\n- **@bob** the status line, `status_line`"));
            app.agent_event(2, call("e1", "Edit", edit));
            let _ = std::fs::remove_dir_all(&dir);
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
                    app.hub.write(|s| s.add_metric(id, SYSTEM, "group cost", merge, Some("$"), None, None).map(drop)).map_err(io::Error::other)?;
                    app.hub.write(|s| s.add_metric(id, SYSTEM, "cost", task, Some("$"), None, None).map(drop)).map_err(io::Error::other)?;
                }
                app.limits = vec![agents::Limit { name: "five_hour".into(), used: 0.8, resets: chrono::Utc::now().timestamp() + 3600, status: String::new() }];
                let today = chrono::Local::now().date_naive();
                app.days = (0..7).rev().map(|d| (today - chrono::Days::new(d), [3.0, 5.5, 0.0, 8.2, 6.1, 9.4, 4.3][6 - d as usize])).collect();
                for (a, (cost, contexts)) in app.agents.iter_mut().zip([(6.4, vec![40, 90, 130, 30, 70]), (4.9, vec![60, 110, 20, 50]), (2.2, vec![30, 45])]) {
                    a.carry(&contexts.into_iter().map(|k| (cost, k * 1000)).collect::<Vec<_>>());
                }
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
        Status::Exited => ("○", Color::Red),
    };
    (mark.to_owned(), color)
}

/// What a member is doing, in a few words.
fn activity(a: &Agent) -> String {
    match a.status {
        Status::NotStarted => "not started".to_owned(),
        Status::Idle => "idle".to_owned(),
        Status::Working => a.doing.clone().unwrap_or_else(|| "thinking".into()),
        Status::Asking => "asks you".to_owned(),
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

/// Whether a member whose branch just merged is compacted: its context is
/// past 100k tokens, or past half a smaller window. Every call reads the
/// whole context, and with a 1M window half of it would be 500k, which a
/// member's context rarely reaches: it would run on at 200k and more.
fn compacts_after_merge(context: u64, window: u64) -> bool {
    window > 0 && context >= COMPACT_AT.min(window / 2)
}

/// The context past which a member is compacted after a merge.
const COMPACT_AT: u64 = 100_000;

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
mod tests {
    use super::*;

    pub(super) fn app() -> App {
        App::offline(&["alice"])
    }

    #[test]
    fn a_compacted_member_is_told_what_it_holds_and_owes() {
        let mut app = App::offline(&["alice", "bob", "carol"]);
        let compacted = |app: &mut App, i: usize| app.agent_event(i, AgentEvent::Compacted { auto: true, before: 0, after: 0 });
        let mine = app.hub.add_task("lexer", "alice", None, &["a test for tabs"], i64::MAX, &mut String::new()).unwrap().unwrap();
        let theirs = app.hub.add_task("parser", "bob", None, &[], i64::MAX, &mut String::new()).unwrap().unwrap();
        let done = app.hub.add_task("planner", "alice", None, &[], i64::MAX, &mut String::new()).unwrap().unwrap();
        app.hub
            .write(|s| {
                s.claim(mine, "alice", &mut String::new())?;
                s.claim(theirs, "bob", &mut String::new())?;
                s.done(theirs, "bob", Some("n"), Some("alice"), &mut String::new())?;
                s.claim(done, "alice", &mut String::new())?;
                s.done(done, "alice", Some("n"), Some("bob"), &mut String::new()).map(|_| ())
            })
            .unwrap();
        app.agents[0].status = Status::Working;
        compacted(&mut app, 0);
        let note = &app.agents[0].queue.last().expect("no note").1;
        assert_eq!(
            note,
            &format!(
                "[collab] Your context was compacted, and its summary may have dropped some of this; the board says:\
                 \n- task {mine} is yours: lexer\n  - accept: a test for tabs\
                 \n- task {theirs} by @bob waits on your review: parser\
                 \n- task {done} is yours, in review by @bob: planner\
                 \n\nCall `read` for the group's news, then go on."
            )
        );
        // a member that holds and owes nothing is told nothing, nor one with
        // only its own in review: it has nothing to do; nor one not running,
        // which this would start
        app.agents[2].status = Status::Working;
        compacted(&mut app, 2);
        assert!(app.agents[2].queue.is_empty());
        let docs = app.hub.add_task("docs", "carol", None, &[], i64::MAX, &mut String::new()).unwrap().unwrap();
        app.hub
            .write(|s| {
                s.claim(docs, "carol", &mut String::new())?;
                s.done(docs, "carol", Some("n"), Some("bob"), &mut String::new()).map(|_| ())
            })
            .unwrap();
        compacted(&mut app, 2);
        assert!(app.agents[2].queue.is_empty());
        app.agents[0].status = Status::Exited;
        app.agents[0].queue.clear();
        compacted(&mut app, 0);
        assert!(app.agents[0].queue.is_empty());
    }

    #[test]
    fn a_side_question_answers_as_the_member_marked_btw() {
        let mut app = app();
        let last = |app: &App| app.entries.last().unwrap().text.clone();
        app.submit("/btw @alice");
        assert!(last(&app).starts_with("/btw @name QUESTION"));
        // no conversation yet to fork
        app.submit("/btw @alice why so slow?");
        assert_eq!(last(&app), "@alice has no conversation yet to ask aside");
        // its answer: alice's, marked, then what it cost and that it is aside
        let r = serde_json::json!({"type": "result", "subtype": "success", "is_error": false, "result": "The planner reads each key twice.",
            "total_cost_usd": 0.031, "usage": {"cache_read_input_tokens": 120400}});
        app.btw_answer("alice", "why so slow?".into(), Ok(r));
        let n = app.entries.len();
        let answer = &app.entries[n - 2];
        assert!(answer.kind == Kind::Text && answer.agent == Some(0) && answer.text == "**btw** The planner reads each key twice.");
        assert_eq!(last(&app), "@alice's side answer: $0.03, 120k tokens read from its cache; not in its conversation");
        // it joins her side thread, which the next one carries
        assert_eq!(app.agents[0].side, [("why so slow?".to_owned(), "The planner reads each key twice.".to_owned())]);
        // it reached for a tool, so one turn ended it with no answer, which
        // the thread does not keep
        let r = serde_json::json!({"type": "result", "subtype": "error_max_turns", "is_error": true});
        app.btw_answer("alice", "and the lexer?".into(), Ok(r));
        assert_eq!(last(&app), "@alice gave no side answer (error_max_turns)");
        assert_eq!(app.agents[0].side.len(), 1);
        // /btw @alice alone forgets the thread
        app.submit("/btw @alice");
        assert_eq!(last(&app), "@alice's side questions are forgotten: the next /btw starts afresh");
        assert!(app.agents[0].side.is_empty());
    }

    #[test]
    fn ctrl_d_leaves_and_ctrl_c_does_not() {
        let mut app = app();
        app.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert!(!app.quit);
        // not over a message being written
        app.input.set("half a thought".into());
        app.key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
        assert!(!app.quit);
        app.input.set(String::new());
        app.key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
        assert!(app.quit);
    }

    /// What one keystroke costs: the key, then a whole frame, with a
    /// stream like a working group's. `cargo test --release keystroke -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn keystroke_cost() {
        let mut app = app();
        let post = "**Task 22** is ready for review. The commit is on master: `dbc8d22`.\n\n            - `done` moves the task to **review**; the reviewer is the member other than its owner with the least work.\n            - A new tool, `review(id, approve, note, findings)`: anyone but the owner can review.\n            - `/quit` and `/restart` keep the claims; on start, a member holding a task is woken.";
        for i in 0..400 {
            app.posted(Posted { id: i, author: "bob".into(), kind: "review".into(), body: post.into(), mentions: Vec::new(), about: Default::default() });
            tool(&mut app, &format!("t{i}"), "cargo test 2>&1 | grep -E 'test result' | head -3");
            app.agent_event(0, AgentEvent::Text(post.into()));
        }
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 45)).unwrap();
        let key = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        let n = 300;
        let t = Instant::now();
        for _ in 0..n {
            app.key(key('a'));
            term.draw(|f| app.draw(f)).unwrap();
        }
        let frame = t.elapsed() / n;
        let t = Instant::now();
        for _ in 0..n {
            std::hint::black_box(app.stream_lines(40, 160));
        }
        let stream = t.elapsed() / n;
        let t = Instant::now();
        for _ in 0..n {
            app.publish();
        }
        let publish = t.elapsed() / n;
        let t = Instant::now();
        let s = stale(&std::env::current_dir().unwrap());
        let stale_t = t.elapsed();
        eprintln!("key + frame {frame:?}, of it stream_lines {stream:?}, publish {publish:?}; stale() {stale_t:?} ({s:?})");
        // a member's long answers on screen: each is cut to a few lines
        let long = format!("{post}\n\n").repeat(100);
        for _ in 0..3 {
            app.agent_event(0, AgentEvent::Text(long.clone()));
        }
        let t = Instant::now();
        for _ in 0..n {
            app.key(key('a'));
            term.draw(|f| app.draw(f)).unwrap();
        }
        eprintln!("with three {} KB texts on screen: key + frame {:?}", long.len() >> 10, t.elapsed() / n);
    }

    #[test]
    fn a_text_cut_inside_a_code_block_is_marked() {
        let mut app = app();
        let text = "```\na\nb\nc\nd\ne\nf\ng\n```\nh\ni".to_owned();
        let ix = app.entry("alice", Some(0), Kind::Text, text, String::new());
        let (lines, rest) = app.render_entry(&app.entries[ix], false, false, 6, 80);
        let last: String = lines.last().unwrap().spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(last.ends_with("… 11 lines in all: a click opens them") && rest == Some(lines.len() - 1), "{last:?}");
        // a cut after a paragraph: no blank line before the mark
        let ix = app.entry("alice", Some(0), Kind::Text, "1\n2\n3\n4\n5\n6\n7\n\n9".into(), String::new());
        let (lines, _) = app.render_entry(&app.entries[ix], false, false, 6, 80);
        assert!(lines[lines.len() - 2].to_string().ends_with('7'), "{lines:?}");
    }

    #[test]
    fn enter_opens_an_edit_numbered_in_its_box() {
        let mut app = app();
        let text = |app: &App| -> String {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
            term.draw(|f| app.draw(f)).unwrap();
            buffer_text(term.backend().buffer(), false)
        };
        let content = (1..=15).map(|n| format!("let x{n} = {n};")).collect::<Vec<_>>().join("\n");
        let input = serde_json::json!({ "file_path": "/x/a.rs", "content": content });
        app.agent_event(0, AgentEvent::ToolUse { id: "1".into(), name: "Write".into(), input });
        let w = app.entries.len() - 1;
        assert!(!text(&app).contains("let x15"));
        // its box: the card's lines, whole, and the call in its title
        app.sel = Some(w);
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let s = text(&app);
        assert!(app.detail == Some((w, 0)) && s.contains(" 1 + let x1 = 1;") && s.contains("15 + let x15 = 15;"), "{s}");
        assert!(s.contains("· Write /x/a.rs · Esc closes") && !s.contains("@@"), "{s}");
        // the wheel is the box's, the selection behind stays; it all
        // fits, so it does not scroll
        app.handle(Ev::Scroll(1));
        assert_eq!((app.detail, app.sel), (Some((w, 0)), Some(w)));
    }

    #[test]
    fn box_shows_a_long_edit_line_whole_and_scrolls_to_its_end() {
        let mut app = app();
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
        // as typed, with a message sent: the arrows are the box's, not the composer's recall
        app.sent = vec!["@alice go".into()];
        let key = |app: &mut App, code| app.handle(Ev::Key(KeyEvent::new(code, KeyModifiers::NONE)));
        // a line wider than the box: the card cuts it, the box goes on
        // under its text, on its green ground
        let long = format!("let s = \"{}END\";", "word ".repeat(30));
        let input = serde_json::json!({ "file_path": "/x/a.rs", "old_string": "a", "new_string": long });
        app.agent_event(0, AgentEvent::ToolUse { id: "1".into(), name: "Edit".into(), input });
        let ix = app.entries.len() - 1;
        term.draw(|f| app.draw(f)).unwrap();
        assert!(!buffer_text(term.backend().buffer(), false).contains("END"));
        app.sel = Some(ix);
        key(&mut app, KeyCode::Enter);
        term.draw(|f| app.draw(f)).unwrap();
        let buf = term.backend().buffer();
        let s = buffer_text(buf, false);
        let (y, row) = s.lines().enumerate().find(|(_, l)| l.contains("END")).unwrap_or_else(|| panic!("{s}"));
        assert!(!row.contains('+') && row.contains("word"), "{s}");
        let x = row.chars().position(|c| c == 'E').unwrap() as u16;
        assert_eq!(buf[(x, y as u16)].bg, ADD_BG);
        key(&mut app, KeyCode::Esc);
        // a long box: PgDn and the wheel stop at its last line, one Up moves it
        let content = (1..=80).map(|n| format!("let x{n} = {n};")).collect::<Vec<_>>().join("\n");
        let input = serde_json::json!({ "file_path": "/x/b.rs", "content": content });
        app.agent_event(0, AgentEvent::ToolUse { id: "2".into(), name: "Write".into(), input });
        app.sel = Some(app.entries.len() - 1);
        key(&mut app, KeyCode::Enter);
        term.draw(|f| app.draw(f)).unwrap();
        let end = app.detail_end.get();
        assert!(end > 0 && end < 80, "{end}");
        for _ in 0..5 {
            key(&mut app, KeyCode::PageDown);
            app.handle(Ev::Scroll(1));
        }
        assert_eq!(app.detail.unwrap().1, end);
        term.draw(|f| app.draw(f)).unwrap();
        assert!(buffer_text(term.backend().buffer(), false).contains("80 + let x80 = 80;"));
        key(&mut app, KeyCode::Up);
        assert_eq!((app.detail.unwrap().1, app.input.text()), (end - 1, ""));
    }

    #[test]
    fn a_long_edit_line_goes_on_by_cells_in_its_colours() {
        // a wide character takes two cells: no row is wider than the box
        let diff = vec![(Mark::Add, "日本".repeat(20))];
        let (lines, _) = term::edit_lines(&diff, 30, None, usize::MAX, true);
        assert!(lines.len() == 4 && lines.iter().all(|l| l.width() == 30), "{lines:?}");
        // a string a row break cuts keeps its colour on the next row
        let diff = vec![(Mark::Add, format!("let s = \"{}\";", "word ".repeat(10)))];
        let lang = crate::syntax::lang("a.rs");
        let (lines, _) = term::edit_lines(&diff, 30, lang, usize::MAX, true);
        let fg = |l: &Line, word: &str| l.spans.iter().find(|s| s.content.contains(word)).and_then(|s| s.style.fg);
        assert!(fg(&lines[0], "word").is_some() && fg(&lines[1], "word") == fg(&lines[0], "word"), "{lines:?}");
        // the card cuts it at its first row
        assert_eq!(term::edit_lines(&diff, 30, lang, usize::MAX, false).0, lines[..1]);
    }

    #[test]
    fn a_text_cut_opens_whole_on_a_click_and_folds_again() {
        let mut app = app();
        let text = |app: &App| -> String {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
            term.draw(|f| app.draw(f)).unwrap();
            buffer_text(term.backend().buffer(), false)
        };
        let long = (1..=12).map(|n| format!("row {n}")).collect::<Vec<_>>().join("\n");
        let ix = app.entry("alice", Some(0), Kind::Text, long, String::new());
        let short = app.entry("alice", Some(0), Kind::Text, "short".into(), String::new());
        let s = text(&app);
        assert!(s.contains("row 8") && !s.contains("row 9") && s.contains("… 12 lines in all: a click opens them"), "{s}");
        // a click on that line shows the whole in place
        let row = s.lines().position(|l| l.contains("12 lines in all")).unwrap() as u16;
        app.handle(Ev::Click(40, row));
        let s = text(&app);
        assert!(app.opened.contains(&ix) && s.contains("row 12") && !s.contains("lines in all"), "{s}");
        // one on its head folds it again
        let row = s.lines().position(|l| l.contains("row 1")).unwrap() as u16;
        app.handle(Ev::Click(40, row));
        assert!(!app.opened.contains(&ix) && !text(&app).contains("row 12"));
        // a short one is whole already: nothing to click
        assert!(app.entry_lines(short, false, 6, 80).1.is_empty());
    }

    #[test]
    fn wheel_reads_a_tall_answer_from_its_head_and_holds_while_posts_come() {
        let mut app = app();
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        let mut text = |app: &App| -> String {
            term.draw(|f| app.draw(f)).unwrap();
            buffer_text(term.backend().buffer(), false)
        };
        let rows = |s: &str| s.lines().filter(|l| l.contains("row ")).map(str::to_owned).collect::<Vec<_>>();
        let long = (1..=60).map(|n| format!("row {n}")).collect::<Vec<_>>().join("\n");
        let ix = app.entry("alice", Some(0), Kind::Text, long, String::new());
        app.entry("alice", Some(0), Kind::Text, "short".into(), String::new());
        app.opened.push(ix);
        let s = text(&app);
        assert!(s.contains("row 60") && s.contains("short") && !s.contains("row 30"), "{s}");
        // a step up: three rows higher, not the entry before it
        app.handle(Ev::Scroll(-1));
        let s = text(&app);
        assert!(s.contains("row 58") && !s.contains("row 59") && !s.contains("short"), "{s}");
        assert!(s.contains("↓ more below: Esc returns to the end") && app.sel.is_none(), "{s}");
        // on up to its head, and no further: one step down moves at once
        for _ in 0..30 {
            app.handle(Ev::Scroll(-1));
        }
        let s = text(&app);
        assert!(s.lines().any(|l| l.contains("alice") && l.trim_end().ends_with("row 1")), "{s}");
        let top = app.lift.get();
        app.handle(Ev::Scroll(1));
        text(&app);
        assert_eq!(app.lift.get(), top - 3);
        // a post coming in does not move it; the last row counts it
        let before = text(&app);
        app.entry("bob", Some(1), Kind::Text, "new post".into(), String::new());
        let after = text(&app);
        assert_eq!(rows(&after), rows(&before));
        assert!(after.contains("↓ 1 newer below: Esc returns to the end"), "{after}");
        // Esc returns to the end and keeps what is written; a second clears it
        app.input.insert_str("draft");
        app.handle(Ev::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
        let s = text(&app);
        assert!(s.contains("new post") && !s.contains("below:") && app.input.text() == "draft", "{s}");
        app.handle(Ev::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
        assert_eq!(app.input.text(), "");
        // an entry picked, Esc drops the pick and keeps the draft too (Fable #2)
        app.input.insert_str("draft");
        app.handle(Ev::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT)));
        app.sel = app.sel.or(Some(ix));
        app.handle(Ev::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
        assert!(app.sel.is_none() && app.input.text() == "draft");
        // an entry's box open over a peek: one Esc closes the box (Fable #10)
        app.peek = Some("alice".into());
        app.detail = Some((ix, 0));
        app.handle(Ev::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
        assert!(app.detail.is_none() && app.peek.is_some());
        // in a draft of two lines ↑ moves the caret to the first, a second
        // ↑ picks in the stream; ↓ comes back down (Fable #6)
        app.input.set("one\ntwo".into());
        app.handle(Ev::Key(KeyEvent::from(KeyCode::Up)));
        assert!(app.sel.is_none() && app.input.cursor() == 3);
        app.handle(Ev::Key(KeyEvent::from(KeyCode::Up)));
        assert!(app.sel.is_some() && app.input.cursor() == 3);
        app.sel = None;
        app.handle(Ev::Key(KeyEvent::from(KeyCode::Down)));
        assert_eq!(app.input.cursor(), "one\ntwo".len());
    }

    #[test]
    fn head_lines_keeps_the_first_lines() {
        assert_eq!(head_lines("a\nb\nc", 2), "a\nb");
        assert_eq!(head_lines("a\nb", 5), "a\nb");
        assert_eq!(head_lines("", 3), "");
    }

    fn tool(app: &mut App, id: &str, cmd: &str) {
        let input = serde_json::json!({ "command": cmd });
        app.agent_event(0, AgentEvent::ToolUse { id: id.into(), name: "Bash".into(), input });
    }

    #[test]
    fn a_member_thinks_again_once_its_calls_are_answered() {
        let mut app = app();
        let result = |app: &mut App, id: &str| app.agent_event(0, AgentEvent::ToolResult { id: id.into(), is_error: false, text: "ok".into() });
        tool(&mut app, "1", "ls");
        tool(&mut app, "2", "pwd");
        result(&mut app, "1");
        assert_eq!(app.agents[0].doing.as_deref(), Some("Bash pwd"), "a call still runs");
        result(&mut app, "2");
        assert_eq!(app.agents[0].doing, None);
        // a call cut off with its turn does not hold the next turn's status
        tool(&mut app, "3", "sleep 9");
        app.agents[0].on_turn_end(0.0, 0);
        tool(&mut app, "4", "ls");
        result(&mut app, "4");
        assert_eq!(app.agents[0].doing, None);
        // a collab call made while one runs: the running one stays named
        tool(&mut app, "5", "cargo build");
        app.agent_event(0, AgentEvent::ToolUse { id: "6".into(), name: "mcp__collab__query".into(), input: serde_json::json!({}) });
        result(&mut app, "6");
        assert_eq!(app.agents[0].doing.as_deref(), Some("Bash cargo build"));
    }

    fn shown(app: &App) -> Vec<String> {
        app.entries.iter().filter(|e| app.visible(e)).map(|e| e.text.clone()).collect()
    }

    #[test]
    fn a_tool_call_is_terns_card_and_a_click_on_its_head_opens_it() {
        let mut app = app();
        let result = |id: &str, is_error: bool, text: String| AgentEvent::ToolResult { id: id.into(), is_error, text };
        let text = |app: &App| -> String {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
            term.draw(|f| app.draw(f)).unwrap();
            buffer_text(term.backend().buffer(), false)
        };
        // a member's plan: its items, the count in the head
        let todos = serde_json::json!({ "todos": [
            { "content": "read the code", "status": "completed" },
            { "content": "write the card", "status": "in_progress" },
            { "content": "test it", "status": "pending" },
        ] });
        app.agent_event(0, AgentEvent::ToolUse { id: "t".into(), name: "TodoWrite".into(), input: todos });
        app.agent_event(0, result("t", false, "ok".into()));
        let s = text(&app);
        assert!(s.contains("TodoWrite") && s.contains("1/3 done") && s.contains("✓ read the code") && s.contains("◐ write the card"), "{s}");
        // a failure: its exit as a chip, its last 3 lines under it, folded
        tool(&mut app, "b", "cargo test");
        let out: String = (1..=30).map(|n| format!("line {n}\n")).collect();
        app.agent_event(0, result("b", true, format!("Exit code 101\n{out}")));
        let s = text(&app);
        assert!(s.contains("Bash cargo test") && s.contains(" exit 101 ") && s.contains("▸"), "{s}");
        assert!(s.contains("line 28") && s.contains("line 30") && !s.contains("line 27"), "{s}");
        // a click on its head opens its output's last lines; again, closes it
        let row = s.lines().position(|l| l.contains("Bash cargo test")).unwrap() as u16;
        app.handle(Ev::Click(30, row));
        let s = text(&app);
        assert!(s.contains("▾") && s.contains("line 11") && !s.contains("line 10\n") && s.contains("10 earlier lines"), "{s}");
        app.handle(Ev::Click(30, row));
        assert!(!text(&app).contains("line 11"));
        // a long edit's lines numbered, folded past EDIT_LINES
        let old: String = (0..14).map(|n| format!("a{n}\n")).collect();
        let input = serde_json::json!({ "file_path": "/x/b.rs", "old_string": old, "new_string": "b\n" });
        app.agent_event(0, AgentEvent::ToolUse { id: "e".into(), name: "Edit".into(), input });
        let s = text(&app);
        assert!(s.contains("Edit /x/b.rs") && s.contains("5 more lines"), "{s}");
    }

    #[test]
    fn a_run_is_terns_trace_and_a_test_runs_failures_show_as_its_view() {
        let mut app = app();
        let text = |app: &App| -> String {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 40)).unwrap();
            term.draw(|f| app.draw(f)).unwrap();
            buffer_text(term.backend().buffer(), false)
        };
        let result = |id: &str, is_error: bool, text: &str| AgentEvent::ToolResult { id: id.into(), is_error, text: text.into() };
        tool(&mut app, "1", "ls");
        app.agent_event(0, result("1", false, "a.rs"));
        tool(&mut app, "2", "git status");
        app.agent_event(0, result("2", false, "clean"));
        tool(&mut app, "3", "cargo test");
        let out = "Exit code 101\nrunning 2 tests\ntest lex::a ... ok\ntest lex::b ... FAILED\n\nfailures:\n\n---- lex::b stdout ----\nboom\n\nfailures:\n    lex::b\n\ntest result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n";
        app.agent_event(0, result("3", true, out));
        let s = text(&app);
        // the run is one line, which a click opens to a line per call
        let (row, _) = s.lines().enumerate().find(|(_, l)| l.contains("3 tool calls · Bash")).unwrap_or_else(|| panic!("{s}"));
        assert!(!s.contains("✓ Bash ls"), "{s}");
        app.handle(Ev::Click(30, row as u16));
        let s = text(&app);
        assert!(s.contains("✓ Bash ls") && s.contains("✓ Bash git status") && s.contains("✗ Bash cargo test"), "{s}");
        assert!(s.contains("1 passed, 1 failed") || s.contains("1 failed"), "{s}");
        // under one member alone, the failed test run is a card that shows
        // its counts and the failed test, open
        app.filter = Filter::Agent(0);
        let s = text(&app);
        assert!(s.contains("1 passed") && s.contains("1 failed") && s.contains("lex::b"), "{s}");
    }

    #[test]
    fn terns_special_rows_are_drawn_as_its_cards_with_their_buttons() {
        let mut app = app();
        let text = |app: &App| -> String {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
            term.draw(|f| app.draw(f)).unwrap();
            buffer_text(term.backend().buffer(), false)
        };
        // a task sent back stays a card: its head, the task's title under
        // it, a long note folded past three lines, its facts dim on their own line
        let note = "one\n\ntwo\n\nthree\n\nfour\n\nfive\n· 14m · $1.20";
        app.posted(Posted {
            id: 5,
            author: SYSTEM.into(),
            kind: "review".into(),
            body: format!("@bob sent back task 3 by @alice (Lexer): {note}"),
            mentions: Vec::new(),
            about: Default::default(),
        });
        let back = app.entries.len() - 1;
        let s = text(&app);
        assert!(s.contains("@bob sent back task 3 by @alice") && s.contains("Lexer") && s.contains("14m · $1.20"), "{s}");
        assert!(s.contains("more lines: a click on the head opens them") && !s.contains("five"), "{s}");
        // in the stream, not the toast under the status line
        let row = s.lines().skip(2).position(|l| l.contains("@bob sent back task 3")).unwrap() as u16 + 2;
        app.handle(Ev::Click(40, row));
        assert!(app.opened.contains(&back) && text(&app).contains("five"));
        // the quiet ones in a row are one rail: a line each, joins on one
        // line, a done with its title and a dot; a click opens its note
        for (id, kind, body) in
            [(6, "join", "@carol joined"), (7, "join", "@dan joined"), (8, "done", "@alice finished task 4 (Parser): (tests pass); @bob reviews it")]
        {
            app.posted(Posted { id, author: SYSTEM.into(), kind: kind.into(), body: body.into(), mentions: Vec::new(), about: Default::default() });
        }
        let done = app.entries.len() - 1;
        let s = text(&app);
        assert!(s.contains("┊ · @carol, @dan joined") && s.contains("┊ ○ @alice finished task 4 · Parser ▸"), "{s}");
        let row = s.lines().position(|l| l.contains("finished task 4")).unwrap() as u16;
        app.handle(Ev::Click(40, row));
        assert!(app.opened.contains(&done) && text(&app).contains("tests pass; @bob reviews it"), "{}", text(&app));
        // a member's thoughts in a row: one rail, who once, a line each,
        // in full on a click
        let t = app.entry("alice", Some(0), Kind::Thinking, "the lexer first\nthen the parser".into(), String::new());
        app.entry("alice", Some(0), Kind::Thinking, "tests after".into(), String::new());
        let s = text(&app);
        let at = s.lines().position(|l| l.contains("alice  ∴ the lexer first ▸")).unwrap_or_else(|| panic!("{s}"));
        assert!(s.lines().nth(at + 1).is_some_and(|l| l.trim_start().starts_with("∴ tests after")), "{s}");
        app.handle(Ev::Click(40, at as u16));
        assert!(app.opened.contains(&t) && text(&app).contains("then the parser"));
        // a compaction is a rule across the stream
        let c = app.entry(SYSTEM, Some(0), Kind::Info, "@alice compacted".into(), String::new());
        app.entries[c].topic = "compacted".into();
        assert!(text(&app).lines().any(|l| l.contains("── @alice compacted · ")));
        // a failed turn: why, when collab tries again, and Retry, which tells it to go on
        let f = app.entry("alice", Some(0), Kind::Info, "@alice's turn failed; collab retries at 21:30".into(), "API Error: 529".into());
        app.entries[f].topic = "failed".into();
        let s = text(&app);
        let (row, line) = s.lines().enumerate().find(|(_, l)| l.contains("turn failed")).unwrap();
        assert!(line.contains("API Error: 529") && line.contains("retries at 21:30") && line.contains(" Retry"), "{s}");
        let x = line[..line.find(" Retry").unwrap()].chars().count() as u16 + 2;
        app.handle(Ev::Click(x, row as u16));
        assert_eq!(app.entries[f].topic, "retried");
        assert!(text(&app).contains("retried"));
        // a long why is cut, Retry stays on the line and clicks
        let f = app.entry("alice", Some(0), Kind::Info, "@alice's turn failed".into(), format!("API Error: 500 {}", "the server said more ".repeat(10)));
        app.entries[f].topic = "failed".into();
        let s = text(&app);
        let (row, line) = s.lines().enumerate().find(|(_, l)| l.contains("API Error: 500")).unwrap();
        assert!(line.contains("…") && line.trim_end().ends_with(" Retry"), "{s}");
        let x = line[..line.find(" Retry").unwrap()].chars().count() as u16 + 2;
        app.handle(Ev::Click(x, row as u16));
        assert_eq!(app.entries[f].topic, "retried");
    }

    #[test]
    fn a_member_s_text_grows_as_it_is_written_and_comes_once() {
        let mut app = app();
        let delta = |app: &mut App, d: &str| app.agent_event(0, AgentEvent::Delta(d.into()));
        delta(&mut app, "\n");
        assert!(app.entries.is_empty());
        delta(&mut app, "Rivers car");
        delta(&mut app, "ry water.");
        assert_eq!(shown(&app), ["Rivers carry water."]);
        // the whole text replaces what was written, in the same entry
        app.agent_event(0, AgentEvent::Text("Rivers carry water.".into()));
        assert_eq!(shown(&app), ["Rivers carry water."]);
        assert_eq!(app.turns[0].1, Some(0));
        // the next text is a new entry; one cut short ends with the turn
        delta(&mut app, "Next");
        app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: 0.0, window: 0, error: String::new() });
        delta(&mut app, "Later");
        assert_eq!(shown(&app), ["Rivers carry water.", "Next", "@alice's turn ended early (interrupted or failed)", "Later"]);
    }

    #[test]
    fn a_members_context_is_asked_on_its_own_once() {
        let mut app = app();
        app.tern = true;
        for _ in 0..2 {
            app.agents[0].status = Status::Working;
            app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: 0.0, window: 0, error: String::new() });
        }
        // asked after the first turn (here it cannot be reached), not again
        assert!(app.context_auto.contains("alice"));
        assert_eq!(shown(&app).iter().filter(|t| t.starts_with("could not reach @alice")).count(), 1);
    }

    #[test]
    fn a_context_reply_goes_to_its_sheet_not_the_stream() {
        // as Claude Code 2.1 wrote it, its later tables cut short
        let reply = "## Context Usage\n\n**Model:** claude-opus-5-5  \n**Tokens:** 14.6k / 1m (1%)\n\n### Estimated usage by category\n\n\
            | Category | Tokens | Percentage |\n|----------|--------|------------|\n| System prompt | 2.7k | 0.3% |\n| Custom agents | 85 | 0.0% |\n\
            | Messages | 10 | 0.0% |\n| Free space | 952.4k | 95.2% |\n| Autocompact buffer | 33k | 3.3% |\n\n### Custom Agents\n\n\
            | Agent Type | Source | Tokens |\n|------------|--------|--------|\n| codex:codex-rescue | Plugin | 85 |\n";
        let u = usage(reply).expect("read");
        assert_eq!((u.model.as_str(), u.used, u.window), ("claude-opus-5-5", 14_600, 1_000_000));
        let rows: Vec<_> = u.rows.iter().map(|(c, n, s)| (c.as_str(), *n, *s)).collect();
        assert_eq!(
            rows,
            [
                ("System prompt", 2700, 0.3),
                ("Custom agents", 85, 0.0),
                ("Messages", 10, 0.0),
                ("Free space", 952_400, 95.2),
                ("Autocompact buffer", 33_000, 3.3)
            ]
        );
        assert!(usage("## Context\nsomething else").is_none());
        // a member's own text that only looks like it stays in the stream
        let mut own = app();
        own.tern = true;
        own.agent_event(0, AgentEvent::Text(reply.into()));
        assert_eq!(own.entries.len(), 1);
        assert!(own.usages.is_empty());
        // asked mid-turn: the picker opens at once on it, asked once
        let dir = tempfile::tempdir().unwrap();
        let mut app = app();
        app.paths = Paths::new(dir.path().into(), dir.path().join("unused.sock"));
        app.tern = true;
        app.agents[0].status = Status::Working;
        app.submit("/context @alice");
        assert!(app.panel == Some((Panel::Context, 0)) && app.context_pick == "alice");
        assert!(app.agents[0].context_waits());
        app.panel = None;
        // its turn ends: the /context goes, and its reply fills the
        // picker without opening it, the stream has nothing
        app.agents[0].status = Status::Idle;
        app.agents[0].context_asked = true;
        app.agent_event(0, AgentEvent::Delta("## Context".into()));
        app.agent_event(0, AgentEvent::Text(reply.into()));
        assert!(app.entries.is_empty());
        assert!(app.panel.is_none());
        assert_eq!(app.usages.get("alice"), Some(&u));
        // kept in collab's data: a restart has it at once, bob has none
        let kept = kept_usages(&app.paths, &["alice".into(), "bob".into()]);
        assert!(kept.len() == 1 && kept.get("alice") == Some(&u), "{kept:?}");
        // its turn's end ends the asking
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: 0.0, window: 0, error: String::new() });
        assert!(!app.agents[0].context_asked);
        // no name, or one not in the group: how to use it
        app.submit("/context @nobody");
        assert!(shown(&app).last().is_some_and(|t| t.starts_with("/context @name")));
    }

    #[test]
    fn uses_lists_the_commands_used_most_first_then_those_never_used() {
        let mut app = app();
        app.submit("/context @nobody");
        app.submit("/context @nobody");
        // a message and an unknown word are not commands
        app.submit("hello all");
        app.submit("/nosuch");
        app.submit("/uses");
        let said = shown(&app).last().cloned().unwrap_or_default();
        let (used, never) = said.split_once("\nNever used: ").unwrap();
        assert_eq!(used, "Used: /context 2 · /uses 1");
        assert!(never.starts_with("/task, /assign, "), "{never}");
        assert!(!never.contains("/context") && !never.contains("/uses"), "{never}");
    }

    #[test]
    fn the_same_call_with_the_same_result_three_times_is_a_loop_its_hook_refuses() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app();
        app.paths = Paths::new(dir.path().into(), dir.path().join("unused.sock"));
        let call = |app: &mut App, id: &str, cmd: &str, out: &str| {
            tool(app, id, cmd);
            app.agent_event(0, AgentEvent::ToolResult { id: id.into(), is_error: true, text: out.into() });
        };
        let event = serde_json::json!({ "tool_name": "Bash", "tool_input": { "command": "cargo test" } }).to_string();
        let refused = |app: &App| crate::rules::hook(&app.paths.data, Some("alice"), &event).is_some();
        call(&mut app, "1", "cargo test", "FAILED");
        call(&mut app, "2", "cargo test", "FAILED");
        // collab's own tools neither count nor break the run
        app.agent_event(0, AgentEvent::ToolUse { id: "q".into(), name: "mcp__collab__read".into(), input: serde_json::json!({}) });
        app.agent_event(0, AgentEvent::ToolResult { id: "q".into(), is_error: false, text: "news".into() });
        assert!(!app.agents[0].looping() && !refused(&app));
        call(&mut app, "3", "cargo test", "FAILED");
        assert!(app.agents[0].looping() && refused(&app));
        assert!(shown(&app).iter().any(|s| s.starts_with("@alice made the same Bash call 3 times")));
        // the refusal is another result: the loop is forgotten
        call(&mut app, "4", "cargo test", "collab's rule: you made this Bash call 3 times");
        assert!(!app.agents[0].looping() && !refused(&app));
        // the same call with another result is no loop; other digits are no other result
        call(&mut app, "5", "cargo test", "FAILED");
        call(&mut app, "6", "cargo test", "FAILED");
        call(&mut app, "7", "cargo test", "ok");
        assert!(!app.agents[0].looping());
        call(&mut app, "8", "cargo test", "FAILED in 0.41s");
        call(&mut app, "9", "cargo test", "FAILED in 0.38s");
        call(&mut app, "10", "cargo test", "FAILED in 0.40s");
        assert!(app.agents[0].looping() && refused(&app));
        // a loop kept by an earlier run of collab: its refusal forgets it
        let mut app = super::tests::app();
        app.paths = Paths::new(dir.path().into(), dir.path().join("unused.sock"));
        assert!(refused(&app));
        call(&mut app, "1", "cargo test", "collab's rule: you made this Bash call 3 times");
        assert!(!refused(&app));
    }

    #[test]
    fn a_key_in_a_call_its_result_or_a_members_text_is_hidden_on_screen() {
        let key = "ghp_0123456789abcdefABCDEF0123456789abcd";
        let mut app = app();
        tool(&mut app, "1", &format!("GH_TOKEN={key} gh pr list"));
        // what it does, on its tray card and the bar
        assert_eq!(app.agents[0].doing.as_deref(), Some("Bash GH_TOKEN=ghp_…[secret] gh pr list"));
        app.agent_event(0, AgentEvent::ToolResult { id: "1".into(), is_error: false, text: format!("token: {key}") });
        let e = app.entries.last().unwrap();
        assert!(e.text.contains("GH_TOKEN=ghp_…[secret]") && !e.detail.contains(key), "{} {}", e.text, e.detail);
        assert!(e.detail.ends_with("token: ghp_…[secret]"), "{}", e.detail);
        // a member's text: its deltas, then the whole, which hides it
        app.agent_event(0, AgentEvent::Delta(format!("it is {key}")));
        app.agent_event(0, AgentEvent::Text(format!("it is {key}")));
        let e = app.entries.last().unwrap();
        assert_eq!((e.text.as_str(), e.detail.as_str()), ("it is ghp_…[secret]", "it is ghp_…[secret]"));
        // a key a member writes into a file: its diff's lines
        let dir = tempfile::tempdir().unwrap();
        let input = serde_json::json!({ "file_path": dir.path().join(".env").to_str().unwrap(), "content": format!("A=1\nGH_TOKEN={key}\n") });
        app.agent_event(0, AgentEvent::ToolUse { id: "2".into(), name: "Write".into(), input });
        let e = app.entries.last().unwrap();
        assert!(e.diff.iter().any(|(_, l)| l == "GH_TOKEN=ghp_…[secret]") && e.diff.iter().all(|(_, l)| !l.contains(key)), "{:?}", e.diff);
        // the person's own message keeps its detail, for taking it back
        let ix = app.entry("you", None, Kind::Mine, format!("@bob use {key}"), format!("@bob use {key}"));
        assert_eq!((app.entries[ix].text.as_str(), app.entries[ix].detail.contains(key)), ("@bob use ghp_…[secret]", true));
    }

    #[test]
    fn a_held_task_past_three_times_the_median_cost_tells_its_owner_once() {
        let mut app = app();
        for n in 1..=6 {
            app.hub.add_task(&format!("t{n}"), "bob", None, &[], i64::MAX, &mut String::new()).unwrap();
        }
        app.hub.write(|s| s.claim(6, "alice", &mut String::new())).unwrap();
        app.claims.insert(6, (Instant::now(), 0.5));
        let end = |app: &mut App, cost| app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost, window: 0, error: String::new() });
        let told = |app: &App| {
            let mut out = String::new();
            app.hub.read(|s| s.query("SELECT body FROM messages WHERE kind = 'budget'", 10_000, &mut out)).unwrap();
            out.lines().skip(1).map(str::to_owned).collect::<Vec<_>>()
        };
        // four finished tasks are too few to know a median
        for id in 1..=4 {
            app.hub.write(|s| s.add_metric(id, SYSTEM, "cost", 1.0, Some("$"), None, None)).unwrap();
        }
        end(&mut app, 9.0);
        assert!(told(&app).is_empty());
        app.hub.write(|s| s.add_metric(5, SYSTEM, "cost", 2.0, Some("$"), None, None)).unwrap();
        // $2.50 since the claim is under 3 × $1
        end(&mut app, 3.0);
        assert!(told(&app).is_empty() && app.agents[0].over.is_empty());
        end(&mut app, 4.0);
        end(&mut app, 5.0);
        let told = told(&app);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].starts_with("@alice: task 6 has cost $3.50, more than 3 times a finished task's median ($1.00)"), "{told:?}");
        // what the tray card says: its last cost
        assert_eq!(app.agents[0].over, [(6, 4.5)]);
    }

    #[test]
    fn a_run_of_tool_calls_shows_as_its_latest() {
        let mut app = app();
        tool(&mut app, "1", "ls");
        tool(&mut app, "2", "cargo build");
        app.agent_event(0, AgentEvent::ToolResult { id: "2".into(), is_error: true, text: "boom".into() });
        tool(&mut app, "3", "cargo test");
        // the failure stays, the call before it folds into the run
        assert_eq!(shown(&app), ["Bash cargo build → boom", "Bash cargo test"]);
        // a failure starts a new run
        assert_eq!(app.entries[2].run, 0);
        assert_eq!(app.entries[1].run, 1);
        // text ends the run
        app.agent_event(0, AgentEvent::Text("done".into()));
        tool(&mut app, "4", "git status");
        assert_eq!(shown(&app).len(), 4);
        // one member's stream shows every call
        app.filter = Filter::Agent(0);
        assert_eq!(shown(&app).len(), 5);
    }

    #[test]
    fn a_light_terminal_gets_light_diff_grounds() {
        // xterm's answers, BEL or ST ended, in 4, 2 and 1 hex digits
        assert!(is_light("\x1b]11;rgb:ffff/ffff/ffff\x07"));
        assert!(is_light("\x1b]11;rgb:fa/f8/f5\x1b\\"));
        assert!(!is_light("\x1b]11;rgb:1e1e/1e1e/2e2e\x07"));
        assert!(!is_light("\x1b]11;rgb:0/0/0\x07"));
        // no answer, or one collab cannot read: the dark grounds
        assert!(!is_light(""));
        assert!(!is_light("\x1b]11;rgb:zz/ff\x07"));
        assert_eq!((grounds_for(false), grounds_for(true)), ((ADD_BG, DEL_BG), (LIGHT_ADD_BG, LIGHT_DEL_BG)));
    }

    #[test]
    fn an_edit_shows_only_the_lines_it_changes() {
        use Mark::*;
        let input = serde_json::json!({ "old_string": "a\nb\nc\nd", "new_string": "a\nB\nB2\nd" });
        let d = edit_diff("Edit", &input);
        assert_eq!(d, [(Del, "b".into()), (Del, "c".into()), (Add, "B".into()), (Add, "B2".into())]);
        let input = serde_json::json!({ "edits": [{ "old_string": "x", "new_string": "y" }, { "old_string": "", "new_string": "z" }] });
        assert_eq!(edit_diff("MultiEdit", &input), [(Del, "x".into()), (Add, "y".into()), (Add, "z".into())]);
        assert_eq!(edit_diff("Write", &serde_json::json!({ "content": "1\n2" })).len(), 3);
        assert!(edit_diff("Bash", &serde_json::json!({ "command": "ls" })).is_empty());
        // as Claude Code draws it: a changed line on its ground across the width, the sign coloured
        let l = diff_line(Mark::of('-'), "x".into(), 20, None);
        assert_eq!((l.width(), l.spans[0].style.fg, l.spans[1].style.bg), (20, Some(Color::Red), Some(Color::Rgb(72, 24, 28))));
        let l = diff_line(Mark::of('+'), "x".into(), 20, None);
        assert_eq!((l.width(), l.spans[0].style.fg, l.spans[1].style.bg), (20, Some(Color::Green), Some(Color::Rgb(22, 62, 34))));
        let l = diff_line(Mark::of(' '), "x".into(), 20, None);
        assert_eq!((l.width(), l.spans[1].style.bg), (3, None));
        // a hunk's head as a dim gap, its function kept; a file's counts without a zero side
        assert_eq!(hunk_head("@@ -10,6 +10,7 @@ fn lex()").to_string(), "⋯ fn lex()");
        assert_eq!(hunk_head("@@ -1 +1 @@").to_string(), "⋯");
        let s = stat_spans("+3 −0");
        assert_eq!((s.len(), s[0].content.as_ref(), s[0].style.fg), (1, " +3", Some(Color::Green)));
        assert_eq!(stat_spans("+0 −2")[0].style.fg, Some(Color::Red));
        // a context line of known code in its colours too, on no ground
        let l = diff_line(Mark::of(' '), "let x".into(), 20, crate::syntax::lang("a.rs"));
        let word = l.spans.iter().find(|s| s.content == "let").unwrap_or_else(|| panic!("{l:?}"));
        assert_eq!((word.style.fg, word.style.bg), (Some(Color::LightMagenta), None));
        // a wide character takes two cells: the ground still ends at the width
        assert_eq!(diff_line(Mark::of('+'), "日本".into(), 20, None).width(), 20);
        // in a language collab knows, its colours on the same ground, as wide
        let l = diff_line(Mark::of('+'), "let x".into(), 20, crate::syntax::lang("a.rs"));
        let word = l.spans.iter().find(|s| s.content == "let").unwrap();
        assert_eq!((l.width(), word.style.fg, word.style.bg), (20, Some(Color::LightMagenta), Some(ADD_BG)));
    }

    #[test]
    fn an_edit_shows_where_it_is_with_the_lines_around_it() {
        use Mark::*;
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("a.rs");
        std::fs::write(&f, "1\n2\n3\nfn a() {\n    old();\n}\n7\n8\n9\n").unwrap();
        let input = serde_json::json!({ "file_path": f, "old_string": "fn a() {\n    old();\n}", "new_string": "fn a() {\n    new();\n}" });
        let want = [
            (At, "@@ line 5".into()),
            (Same, "3".into()),
            (Same, "fn a() {".into()),
            (Del, "    old();".into()),
            (Add, "    new();".into()),
            (Same, "}".into()),
            (Same, "7".into()),
        ];
        assert_eq!(edit_diff("Edit", &input), want);
        // the edit ran before its call reached the screen: the new text is found
        std::fs::write(&f, "1\n2\n3\nfn a() {\n    new();\n}\n7\n8\n9\n").unwrap();
        assert_eq!(edit_diff("Edit", &input), want);
        // neither is in the file: the change alone
        std::fs::write(&f, "other\n").unwrap();
        let d = edit_diff("Edit", &input);
        assert_eq!(d.iter().map(|(m, _)| *m).collect::<Vec<_>>(), [Del, Add]);
        // a Write is all new: the file from its line 1, no context
        std::fs::write(&f, "x\ny\n").unwrap();
        let d = edit_diff("Write", &serde_json::json!({ "file_path": f, "content": "x\ny" }));
        assert_eq!(d, [(At, "@@ line 1".into()), (Add, "x".into()), (Add, "y".into())]);
    }

    #[test]
    fn a_failed_bash_call_shows_its_exit_code_and_error() {
        assert_eq!(failure("Exit code 101\n   Compiling x\nerror[E0425]: cannot find value `y`\n"), "exit 101: error[E0425]: cannot find value `y`");
        assert_eq!(failure("Exit code 1\nfirst\nlast"), "exit 1: last");
        assert_eq!(failure("Exit code 2"), "exit 2");
        assert_eq!(failure("\nFile not found: /x\nmore"), "File not found: /x");
        assert_eq!(took(std::time::Duration::from_millis(300)), None);
        assert_eq!(took(std::time::Duration::from_millis(5120)).as_deref(), Some("5.1s"));
        assert_eq!(took(std::time::Duration::from_secs(125)).as_deref(), Some("2m05s"));
    }

    #[test]
    fn an_edit_stays_out_of_runs_and_shows_its_diff() {
        let mut app = app();
        tool(&mut app, "1", "ls");
        let input = serde_json::json!({ "file_path": "/x/a.rs", "old_string": "a", "new_string": "let b" });
        app.agent_event(0, AgentEvent::ToolUse { id: "2".into(), name: "Edit".into(), input });
        tool(&mut app, "3", "cargo test");
        assert_eq!(shown(&app), ["Bash ls", "Edit /x/a.rs  +1 −1", "Bash cargo test"]);
        let (lines, _) = app.render_entry(&app.entries[1], false, false, 6, 80);
        assert_eq!(lines.len(), 3, "the call, then - a and + let b");
        // a Rust file's code in its colours, on the added line's green ground
        let word = lines[2].spans.iter().find(|s| s.content == "let").unwrap_or_else(|| panic!("{:?}", lines[2]));
        assert_eq!((word.style.fg, word.style.bg), (Some(Color::LightMagenta), Some(ADD_BG)));
        // a Write: its count without "−0", its head without ":1", its numbers one digit wide
        let input = serde_json::json!({ "file_path": "/x/new.rs", "content": "a\nb" });
        app.agent_event(0, AgentEvent::ToolUse { id: "4".into(), name: "Write".into(), input });
        assert_eq!(shown(&app).last().map(String::as_str), Some("Write /x/new.rs  +2"));
        let ix = app.entries.len() - 1;
        let text: Vec<String> = app.tool_lines(ix, &app.entries[ix], ToolState::Ok, false, 6, 80).iter().map(|l| l.to_string()).collect();
        assert!(text[0].contains("Write /x/new.rs  +2") && !text[0].contains("rs:1"), "{text:?}");
        assert!(text[1].starts_with(&format!("{}1 + a", " ".repeat(15))), "{text:?}");
        // an edit that only removes: "−1", not "+0 −1", its target whole
        let input = serde_json::json!({ "file_path": "/x/b.rs", "old_string": "gone", "new_string": "" });
        app.agent_event(0, AgentEvent::ToolUse { id: "5".into(), name: "Edit".into(), input });
        assert_eq!(shown(&app).last().map(String::as_str), Some("Edit /x/b.rs  −1"));
        let ix = app.entries.len() - 1;
        let head = app.tool_lines(ix, &app.entries[ix], ToolState::Ok, false, 6, 80)[0].to_string();
        assert!(head.contains("Edit /x/b.rs  −1"), "{head}");
        // a git diff's lines numbered as an edit's, a ⋯ between two hunks
        let patch = "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -9,2 +9,2 @@\n-a\n+b\n c\n@@ -20 +20 @@\n-d\n+e\n";
        app.entries[0].diffs = gitdiff::read(patch);
        app.opened.push(0);
        let text: Vec<String> = app.tool_lines(0, &app.entries[0], ToolState::Ok, false, 6, 80).iter().map(|l| l.to_string()).collect();
        let body: Vec<&str> = text.iter().skip_while(|l| !l.contains("x.rs")).skip(1).map(|l| l.trim()).collect();
        assert_eq!(&body[..6], ["9 - a", "9 + b", "10   c", "⋯", "20 - d", "20 + e"], "{text:?}");
        // the column as wide as the largest number shown: 98 is two digits,
        // though the hunk at 95 has five lines
        let at = text.iter().find(|l| l.contains(" 9 - a")).map(|l| l.find(" 9 - a"));
        let patch = "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -95,3 +95,4 @@\n a\n-b\n+c\n+d\n e\n";
        app.entries[0].diffs = gitdiff::read(patch);
        let text: Vec<String> = app.tool_lines(0, &app.entries[0], ToolState::Ok, false, 6, 80).iter().map(|l| l.to_string()).collect();
        assert_eq!(text.iter().find(|l| l.contains("95   a")).map(|l| l.find("95   a")), at, "{text:?}");
    }

    #[test]
    fn a_plan_mode_exit_is_a_plan_post_and_the_persons_approval_ends_plan_mode() {
        let mut app = App::offline(&["alice", "bob"]);
        app.hub.set_person("semih");
        // no plan in it: refused, and no plan mode held for it
        let input = serde_json::json!({ "plan": " " });
        app.agent_event(0, AgentEvent::Ask { request_id: "r".into(), tool: "ExitPlanMode".into(), input, suggestions: serde_json::Value::Null });
        assert!(!app.agents[0].planning);
        let input = serde_json::json!({ "plan": "1. split the parser" });
        app.agent_event(0, AgentEvent::Ask { request_id: "r".into(), tool: "ExitPlanMode".into(), input, suggestions: serde_json::Value::Null });
        // no card: the plan went to the group, and alice waits in plan mode
        assert!(app.asks.is_empty());
        assert!(app.agents[0].planning);
        let last = app.hub.write(|s| s.last_ids()).unwrap().0;
        let id = (1..=last).rev().find(|&id| app.hub.write(|s| s.plan(id)).unwrap().is_some()).expect("no plan posted");
        // no group joined here, so no reviewer: it waits for the person;
        // collab notes it, and no member posts them a second message
        assert_eq!(app.hub.write(|s| s.plan(id)).unwrap(), Some(("alice".into(), "plan.user".into(), None)));
        let mut told = Vec::new();
        app.hub.write(|s| s.recent(1, &mut told)).unwrap();
        let body = format!("@alice's plan #{id} waits for the user's approval; its author stays in plan mode until then.");
        assert_eq!((told[0].author.as_str(), told[0].body.as_str(), told[0].about.step.as_deref()), (SYSTEM, &*body, Some("plan.user")));
        // that notice makes the plan itself the person's (semih #6513):
        // replayed, it is in My messages; posted, unread too
        let plan = app.entry("alice", None, Kind::Post { to_me: false }, "[plan] 1. split the parser".into(), "1. split the parser".into());
        app.entries[plan].post = id;
        let notice = told.pop().unwrap();
        let about = notice.about.clone();
        app.replayed(notice);
        assert!(app.entries[plan].kind == Kind::Post { to_me: true } && !app.unread.contains(&plan));
        assert!(app.inbox().iter().any(|r| r.0 == plan));
        app.entries[plan].kind = Kind::Post { to_me: false };
        let posted = crate::hub::Posted { id: id + 1, author: SYSTEM.into(), kind: "review".into(), body, mentions: Vec::new(), about };
        app.posted(posted);
        assert!(app.entries[plan].kind == Kind::Post { to_me: true } && app.unread.contains(&plan));
        // a reviewer's approval of it does the same; its send-back does not
        app.entries[plan].kind = Kind::Post { to_me: false };
        let waits = crate::store::About { step: Some("plan.user".into()), ..Default::default() };
        assert_eq!(app.plan_waits(&format!("@bob sent back plan #{id} by @alice: no"), &Default::default()), None);
        assert_eq!(app.plan_waits(&format!("@bob approved plan #{id} by @alice: sound"), &waits), Some(plan));
        // sent back she stays in it; approved she leaves it, once
        assert_eq!(app.plan_settled(id, false), Some(false));
        assert!(app.agents[0].planning && app.hub.write(|s| s.planning("alice")).unwrap());
        assert_eq!(app.plan_settled(id, true), Some(true));
        assert!(!app.agents[0].planning && !app.hub.write(|s| s.planning("alice")).unwrap());
        assert_eq!(app.plan_settled(id, true), None);
        assert_eq!(app.plan_settled(id - 1, true), None, "not a plan");
    }

    #[test]
    fn review_answers_a_plan_waiting_for_the_person_and_its_notice_opens_it() {
        let mut app = App::offline(&["alice", "bob"]);
        app.hub.set_person("semih");
        let input = serde_json::json!({ "plan": "1. split the parser" });
        app.agent_event(0, AgentEvent::Ask { request_id: "r".into(), tool: "ExitPlanMode".into(), input, suggestions: serde_json::Value::Null });
        let last = app.hub.write(|s| s.last_ids()).unwrap().0;
        let id = (1..=last).rev().find(|&id| app.hub.write(|s| s.plan(id)).unwrap().is_some()).expect("no plan posted");
        // the notice opens the plan, as its own card does
        let plan = app.entry("alice", None, Kind::Post { to_me: false }, "[plan] 1. split the parser".into(), "1. split the parser".into());
        app.entries[plan].post = id;
        let text = format!("[review] @semih re://{id} alice's plan #{id} waits for your approval: Approve on it, Review to note its rows");
        let notice = app.entry("alice", None, Kind::Post { to_me: true }, text.clone(), text);
        assert_eq!(app.approval_plan(&app.entries[notice]), Some(plan));
        // it answers the plan, so Ctrl+R on it in My messages opens it too
        app.entries[notice].post = id + 100;
        assert_eq!(app.plan_in(notice), Some(plan));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let s = buffer_text(term.backend().buffer(), false);
        assert_eq!(s.matches(" Review   its rows to note").count(), 2, "{s}");
        app.sel = Some(notice);
        app.key(KeyEvent::from(KeyCode::Enter));
        assert!(app.panel == Some((Panel::Plan, 0)) && app.plan.as_ref().is_some_and(|p| p.0 == plan));
        app.panel = None;
        // sent back by number, '#' or not, a note needed; then approved
        app.submit(&format!("/review #{id} back"));
        assert!(app.agents[0].planning);
        app.submit(&format!("/review #{id} back tests first"));
        let mut recent = Vec::new();
        app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
        assert!(recent[0].body.starts_with(&format!("@alice re://{id} sent back: tests first\n\nYou stay in plan mode")), "{}", recent[0].body);
        assert!(app.agents[0].planning);
        // one sent back no longer waits: its number is a task's again
        app.submit(&format!("/review {id} ok go"));
        assert!(app.agents[0].planning);
        // the plan changed is a new one, approved by its number
        let input = serde_json::json!({ "plan": "1. tests first\n2. split the parser" });
        app.agent_event(0, AgentEvent::Ask { request_id: "r2".into(), tool: "ExitPlanMode".into(), input, suggestions: serde_json::Value::Null });
        let last = app.hub.write(|s| s.last_ids()).unwrap().0;
        let id = (1..=last).rev().find(|&id| app.hub.write(|s| s.plan(id)).unwrap().is_some()).expect("no plan posted");
        app.submit(&format!("/review {id} ok go"));
        recent.clear();
        app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
        assert!(recent[0].body.starts_with(&format!("@alice re://{id} approved: go\n\ncollab took you out")), "{}", recent[0].body);
        assert!(!app.agents[0].planning);
    }

    #[test]
    fn a_permission_request_is_not_repeated_in_the_stream() {
        let mut app = app();
        tool(&mut app, "1", "rm x");
        let input = serde_json::json!({ "command": "rm x" });
        app.agent_event(0, AgentEvent::Ask { request_id: "r".into(), tool: "Bash".into(), input, suggestions: serde_json::Value::Null });
        assert_eq!(app.asks.len(), 1);
        assert_eq!(shown(&app), ["Bash rm x"]);
    }

    #[test]
    fn a_pending_ask_outlives_the_streams_cut() {
        let mut app = app();
        while app.entries.len() < 100 {
            app.info("x".into());
        }
        let input = serde_json::json!({ "command": "rm x" });
        app.agent_event(0, AgentEvent::Ask { request_id: "r".into(), tool: "Bash".into(), input, suggestions: serde_json::Value::Null });
        // the stream grows past its bound: it is cut up to the ask, not past it
        while app.entries.len() < MAX_ENTRIES {
            app.info("x".into());
        }
        app.info("x".into());
        assert_eq!(app.asks.iter().copied().collect::<Vec<_>>(), [0]);
        assert!(matches!(app.entries[0].kind, Kind::Ask(AskState::Pending)) && app.entries[0].ask.is_some());
        // and once answered, the next cut drops it with the oldest half
        app.asks.pop_front();
        app.settle(0, AskState::Allowed);
        while app.entries.len() < MAX_ENTRIES {
            app.info("x".into());
        }
        app.info("x".into());
        assert!(app.asks.is_empty() && app.entries.len() == MAX_ENTRIES / 2 + 1);
    }

    #[test]
    fn always_allowed_is_the_group_s_and_not_asked_again() {
        let mut app = App::offline(&["alice", "bob"]);
        let dir = tempfile::tempdir().unwrap();
        app.paths = Paths::new(dir.path().to_owned(), dir.path().join("unused.sock"));
        std::fs::create_dir_all(&app.paths.data).unwrap();
        let ask = |app: &mut App, i: usize| {
            let suggestions = serde_json::json!([{ "type": "addRules", "behavior": "allow", "destination": "session",
                "rules": [{ "toolName": "Bash", "ruleContent": "cargo test:*" }] }]);
            let input = serde_json::json!({ "command": "cargo test -q" });
            app.agent_event(i, AgentEvent::Ask { request_id: format!("r{i}"), tool: "Bash".into(), input, suggestions });
        };
        ask(&mut app, 0);
        assert_eq!(app.asks.len(), 1);
        // Ctrl+A: kept for the group, as --allowedTools takes it
        app.answer(true, true);
        assert_eq!(agents::allowed(&app.paths), ["Bash(cargo test:*)"]);
        // another member's same request is allowed unasked
        ask(&mut app, 1);
        assert!(app.asks.is_empty());
        // a plain allow keeps nothing
        assert_eq!(agents::allow_rules(&serde_json::Value::Null), Vec::<String>::new());
    }

    #[test]
    fn rename_names_the_session_and_keeps_it() {
        let mut app = app();
        let dir = tempfile::tempdir().unwrap();
        app.paths = Paths::new(dir.path().to_owned(), dir.path().join("unused.sock"));
        std::fs::create_dir_all(&app.paths.data).unwrap();
        app.submit("/rename lexer ideas");
        assert_eq!(app.opts.name.as_deref(), Some("lexer ideas"));
        assert_eq!(std::fs::read_to_string(app.paths.data.join(NAME_FILE)).unwrap(), "lexer ideas");
        let footer = app.composer_line(80).0.to_string();
        assert!(footer.starts_with("─ ✉ messages ─ lexer ideas ───"), "{footer}");
        // taken away, the members' name or Collab comes back
        app.submit("/rename -");
        assert!(app.opts.name.is_none() && !app.paths.data.join(NAME_FILE).exists());
    }

    #[test]
    fn a_plan_read_in_my_messages_is_reviewed_with_ctrl_r() {
        // semih #6282: no need to find it in the stream
        let mut app = app();
        for (id, kind) in [(1, "question"), (2, "plan")] {
            app.posted(Posted {
                id,
                author: "bob".into(),
                kind: kind.into(),
                body: format!("@semih the {kind}\n\n1. the lexer"),
                mentions: vec!["semih".into()],
                about: Default::default(),
            });
        }
        let at = |app: &App, id| app.entries.iter().position(|e| e.post == id).unwrap();
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 20)).unwrap();
        let mut draw = |app: &mut App| {
            term.draw(|f| app.draw(f)).unwrap();
            buffer_text(term.backend().buffer(), false)
        };
        let ctrl_r = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL);
        // a question: its hint has no review, Ctrl+R is the stream's search
        app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
        app.read(Some(at(&app, 1)));
        assert!(!draw(&mut app).contains("Ctrl+R review"));
        app.key(ctrl_r);
        assert!(matches!(app.panel, Some((Panel::Inbox, _))) && app.searching.is_some());
        app.searching = None;
        // a plan: its hint says Ctrl+R, which opens its Plan panel
        app.read(Some(at(&app, 2)));
        assert!(draw(&mut app).contains("Ctrl+R review the plan"));
        app.key(ctrl_r);
        assert!(app.panel == Some((Panel::Plan, 0)) && app.plan.as_ref().is_some_and(|p| p.0 == at(&app, 2)));
        assert!(draw(&mut app).contains("a Approve   b Send back"));
        // at 80 columns the hint drops whole parts, Ctrl+R kept
        app.panel = Some((Panel::Inbox, 0));
        app.read(Some(at(&app, 2)));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let s = buffer_text(term.backend().buffer(), false);
        assert!(s.contains("┌ My messages · Ctrl+R review the plan · Esc back · Ctrl+G show in stream ─"), "{s}");
    }

    #[test]
    fn the_wheel_scrolls_a_conversation_in_my_messages_as_pgup_and_pgdn_do() {
        // Fable #5: it counts up from the newest, so the wheel up goes up
        let mut app = app();
        let body: String = (1..=40).map(|n| format!("line {n}\n\n")).collect();
        app.posted(Posted {
            id: 1,
            author: "bob".into(),
            kind: "question".into(),
            body: format!("@semih {body}"),
            mentions: vec!["semih".into()],
            about: Default::default(),
        });
        app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
        // a click on its row opens it, as Enter (Fable #11)
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let s = buffer_text(term.backend().buffer(), false);
        app.click(Position::new(6, s.lines().position(|l| l.contains("line 1")).unwrap() as u16));
        assert!(app.reading.is_some());
        term.draw(|f| app.draw(f)).unwrap();
        assert!(app.panel_end.get() > 3 && app.panel == Some((Panel::Inbox, 0)));
        app.handle(Ev::Scroll(-1));
        assert!(app.panel == Some((Panel::Inbox, 3)));
        term.draw(|f| app.draw(f)).unwrap();
        app.key(KeyEvent::from(KeyCode::PageUp));
        assert!(app.panel == Some((Panel::Inbox, 13)));
        app.handle(Ev::Scroll(1));
        assert!(app.panel == Some((Panel::Inbox, 10)));
    }

    #[test]
    fn my_messages_opens_on_ctrl_p_and_a_conversation_is_read_and_answered_there() {
        let mut app = app();
        let post = |id: i64, body: &str| Posted {
            id,
            author: "bob".into(),
            kind: "question".into(),
            body: body.into(),
            mentions: vec!["semih".into()],
            about: Default::default(),
        };
        app.posted(post(1, "@semih first?"));
        app.posted(post(2, "@semih second?"));
        let key = |app: &mut App, code: KeyCode, m: KeyModifiers| app.key(KeyEvent::new(code, m));
        key(&mut app, KeyCode::Char('p'), KeyModifiers::CONTROL);
        assert!(matches!(app.panel, Some((Panel::Inbox, 0))));
        // PgDn and the wheel stop on the last of the two (Fable #8)
        app.panel_end.set(50);
        key(&mut app, KeyCode::PageDown, KeyModifiers::NONE);
        assert!(matches!(app.panel, Some((Panel::Inbox, 1))));
        app.handle(Ev::Scroll(1));
        assert!(matches!(app.panel, Some((Panel::Inbox, 1))));
        key(&mut app, KeyCode::PageUp, KeyModifiers::NONE);
        // newest first: ↓ picks the first post, Enter opens it and reads it;
        // a draft waits aside
        app.input.insert_str("draft");
        key(&mut app, KeyCode::Down, KeyModifiers::NONE);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!((app.reading, app.unread.clone(), app.input.text()), (Some(0), vec![1], ""));
        // what is written answers it, the composer's rule says to whom
        app.input.insert_str("yes");
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        let mut said = Vec::new();
        app.hub.read(|s| s.recent(1, &mut said)).unwrap();
        assert_eq!(said[0].body, "@bob re #1 (\"first?\"): yes");
        // Esc goes back to the list, Esc again closes it: the draft is back
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(matches!(app.panel, Some((Panel::Inbox, _))) && app.reading.is_none());
        assert_eq!(app.input.text(), "draft");
        // Ctrl+G in a conversation shows it in the stream
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        key(&mut app, KeyCode::Char('g'), KeyModifiers::CONTROL);
        assert_eq!((app.panel.is_none(), app.sel), (true, Some(1)));
        // Ctrl+P closes it
        key(&mut app, KeyCode::Char('p'), KeyModifiers::CONTROL);
        key(&mut app, KeyCode::Char('p'), KeyModifiers::CONTROL);
        assert!(app.panel.is_none());
        // an answer to the person's post is to them without their @name
        // (semih #5831); one to another's is not
        let mine = 10;
        app.posted(Posted { author: "semih".into(), kind: "say".into(), mentions: Vec::new(), ..post(mine, "how does it look?") });
        let answer = |id: i64, to: i64| Posted { mentions: Vec::new(), ..post(id, &format!("re://{to} it reads well")) };
        app.posted(answer(mine + 1, mine));
        app.posted(answer(mine + 2, 1));
        let inbox: Vec<String> = app.inbox().into_iter().map(|(_, _, first, _)| first).collect();
        assert_eq!(inbox.iter().filter(|f| f.contains("it reads well")).count(), 1, "{inbox:?}");
    }

    #[test]
    fn spend_draws_the_costs_the_limits_and_who_worked_when() {
        assert_eq!(meter(0.5, 4), "██░░");
        // a full block at the top given, or the highest; a bar two columns
        assert_eq!(spark(&[1.0, 2.0], 0.0, 80), "▅▅ ██ ");
        assert_eq!(spark(&[50.0], 100.0, 80), "▅▅ ");
        // the last that fit in the width
        assert_eq!(spark(&[1.0, 2.0, 2.0], 0.0, 2), "██");
        assert_eq!((shade(0, 8), shade(1, 8), shade(8, 8)), ("· ", "░░", "██"));
        let mut app = app();
        app.submit("/spend");
        assert!(matches!(app.panel, Some((Panel::Spend, 0))));
        let text = screen("spend", 100, 45, false).unwrap();
        for said in ["Spent $13.50   a merge $3.15 (mean of 4)", "5-hour limit  ████████████████░░░░ 80%", "@alice   ██", "@bob     190K of 200K tokens  $2.20"]
        {
            assert!(text.contains(said), "{said}\n{text}");
        }
    }

    #[test]
    fn the_tape_draws_each_lane_in_time_and_a_member_s_name_opens_its_stream() {
        let text = screen("tape", 100, 30, false).unwrap();
        let lane = |name: &str| text.lines().find(|l| l.contains(name)).unwrap_or_else(|| panic!("no {name}:\n{text}")).to_owned();
        assert!(text.contains("Work Tape") && text.contains("5m ago"), "{text}");
        // alice's cargo test failed, her next still runs; bob's edit went well
        assert!(lane("@alice").contains("█·") && lane("@alice").ends_with("██│") && text.contains("running · Bash cargo test --release"), "{text}");
        assert!(lane("@bob").starts_with("│@bob     ███") && text.contains("done · Edit src/tui.rs"), "{text}");
        assert!(lane("task 1").ends_with("█│") && text.contains("running · @bob · @bob works on it"), "{text}");
        let mut app = App::offline(&["alice", "bob"]);
        app.submit("/tape");
        assert!(app.tape);
        app.key(KeyEvent::from(KeyCode::Esc));
        assert!(!app.tape);
        app.submit("/tape");
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let text = buffer_text(term.backend().buffer(), false);
        let y = text.lines().position(|l| l.contains("│@bob")).unwrap() as u16;
        app.handle(Ev::Click(2, y));
        assert!(!app.tape && app.filter == Filter::Agent(1), "{text}");
        // more lanes than rows: ↑↓, PgUp/PgDn and the wheel scroll them,
        // a name's click staying on its lane (Fable #12)
        let text = screen("tape", 100, 8, false).unwrap();
        assert!(text.contains("lanes 1–2 of 4 ↑↓") && text.contains("│@claude") && !text.contains("│@bob"), "{text}");
        let mut app = App::offline(&["alice", "bob", "carol"]);
        app.submit("/tape");
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 8)).unwrap();
        let mut draw = |app: &mut App| {
            term.draw(|f| app.draw(f)).unwrap();
            buffer_text(term.backend().buffer(), false)
        };
        let text = draw(&mut app);
        assert!(text.contains("lanes 1–2 of 3") && text.contains("│@alice") && !text.contains("│@carol"), "{text}");
        app.key(KeyEvent::from(KeyCode::PageDown));
        let text = draw(&mut app);
        assert!(text.contains("lanes 2–3 of 3") && !text.contains("│@alice") && app.tape, "{text}");
        app.handle(Ev::Scroll(-1));
        assert!(draw(&mut app).contains("│@alice"));
        app.key(KeyEvent::from(KeyCode::Down));
        let text = draw(&mut app);
        let y = text.lines().position(|l| l.contains("│@carol")).unwrap() as u16;
        app.handle(Ev::Click(2, y));
        assert!(!app.tape && app.filter == Filter::Agent(2), "{text}");
    }

    #[test]
    fn the_queue_shows_over_the_composer_and_alt_up_takes_the_newest_back() {
        let mut app = App::offline(&["alice", "bob"]);
        app.agents[0].status = Status::Working;
        let id = app.hub.post("semih", "say", "@alice wait, not that").unwrap();
        let body = "@alice wait, not that";
        app.posted(Posted { id, author: "semih".into(), kind: "say".into(), body: body.into(), mentions: vec!["alice".into()], about: Default::default() });
        app.held.push(("bob".into(), id, format!("[collab] #{id} @semih wrote to you:\n{body}")));
        let text: Vec<String> = app.queue_lines(100).iter().map(|l| l.0.to_string()).collect();
        assert_eq!(text, [" ↳ @alice wait, not that  waits for @alice @bob   steer   Alt+↑ edit "]);
        // more than one suggestion: each, newest first, Tab takes them one by one
        app.ghosts = vec!["@alice go on".into(), "@bob merge it".into()];
        assert_eq!(app.queue_lines(100)[1].0.to_string(), " ⇥ @bob merge it  ·  @alice go on");
        // a click on a button does what tern's does
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
        let mut click = |app: &mut App, label: &str| {
            term.draw(|f| app.draw(f)).unwrap();
            let text = buffer_text(term.backend().buffer(), false);
            let (y, line) = text.lines().enumerate().find(|(_, l)| l.contains(label)).unwrap_or_else(|| panic!("no {label:?}:\n{text}"));
            let x = line[..line.find(label).unwrap()].chars().count() as u16;
            app.handle(Ev::Click(x + 1, y as u16));
        };
        click(&mut app, "@alice go on");
        assert_eq!(app.input.text(), "@alice go on");
        app.input.clear();
        click(&mut app, "Alt+↑ edit");
        assert!(app.queued().is_empty() && app.queue_lines(100).iter().all(|l| !l.0.to_string().contains('↳')));
        assert_eq!(app.input.text(), body);
    }

    #[test]
    fn the_dock_says_who_works_and_no_toast_says_again_what_came() {
        let text = screen("group", 120, 30, false).unwrap();
        // what each busy member does, after a spinner and the time since the first began
        let spun = |l: &str| l.chars().skip(1).take(2).filter(|c| ('\u{2800}'..='\u{28ff}').contains(c)).count() == 2;
        assert!(
            text.lines().any(|l| spun(l) && l.get(7..).is_some_and(|r| r.starts_with(" 2m | @claude asks you · @alice Bash cargo test --release"))),
            "{text}"
        );
        // a message for the person shows in the stream and the footer counts
        // it new; no toast under the status line says it again
        let rows: Vec<&str> = text.lines().collect();
        assert!(rows[1].trim().is_empty() && !text.contains("wrote to you"), "{text}");
        assert!(text.contains("task 31 is ready") && text.contains("messages · 1 new"), "{text}");
        let mut app = App::offline(&["alice"]);
        app.posted(Posted {
            id: 1,
            author: "alice".into(),
            kind: "say".into(),
            body: "@semih ok?".into(),
            mentions: vec!["semih".into()],
            about: About::default(),
        });
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).unwrap();
        let mut draw = |app: &App| {
            term.draw(|f| app.draw(f)).unwrap();
            buffer_text(term.backend().buffer(), false)
        };
        let text = draw(&app);
        assert!(text.contains("@semih ok?") && !text.contains("@alice wrote to you"), "{text}");
        // a permission ask as Claude Code's (semih #5872): its call, then
        // the answers numbered, ❯ on the first
        let ask = |app: &mut App, command: &str| {
            let input = serde_json::json!({ "command": command });
            app.agent_event(0, AgentEvent::Ask { request_id: command.into(), tool: "Bash".into(), input, suggestions: Value::Null });
        };
        ask(&mut app, "ls");
        ask(&mut app, "pwd");
        // with nothing written, a card in the composer's place (semih #5900)
        let text = draw(&app);
        assert!(
            text.contains("@alice asks (+1 more)\n Bash ls\n\n ❯ 1. Allow\n   2. Always allow, every member\n   3. Deny\n\n ↑↓ or 1–3 move · Enter or a click answers · Esc denies\n─"),
            "{text}"
        );
        assert!(!text.lines().any(|l| l.starts_with('>')), "{text}");
        // a click on an answer's row answers with it
        let y = text.lines().position(|l| l.contains("3. Deny")).unwrap_or_else(|| panic!("{text}"));
        app.handle(Ev::Click(40, y as u16));
        assert_eq!(app.asks.len(), 1);
        assert!(app.entries.iter().any(|e| e.text == "Bash ls" && e.kind == Kind::Ask(AskState::Denied)));
        // ↓ and a number move the ❯ and do not answer; Enter answers with it
        let press = |app: &mut App, code| app.key(KeyEvent::from(code));
        press(&mut app, KeyCode::Down);
        assert!(draw(&app).contains(" ❯ 2. Always allow"));
        press(&mut app, KeyCode::Char('3'));
        assert!(draw(&app).contains(" ❯ 3. Deny") && app.asks.len() == 1 && app.input.is_empty());
        press(&mut app, KeyCode::Up);
        press(&mut app, KeyCode::Up);
        press(&mut app, KeyCode::Enter);
        assert!(app.asks.is_empty() && app.entries.iter().any(|e| e.text == "Bash pwd" && e.kind == Kind::Ask(AskState::Allowed)));
        // Esc denies; but with the stream lifted or an entry picked it
        // returns the stream to its end first (Fable #1)
        ask(&mut app, "date");
        app.lift.set(3);
        press(&mut app, KeyCode::Esc);
        app.sel = Some(0);
        press(&mut app, KeyCode::Esc);
        assert!(app.asks.len() == 1 && app.lift.get() == 0 && app.sel.is_none());
        press(&mut app, KeyCode::Esc);
        assert!(app.asks.is_empty() && app.entries.iter().any(|e| e.text == "Bash date" && e.kind == Kind::Ask(AskState::Denied)));
        // with something written the keys are the message's, Ctrl's answer
        ask(&mut app, "id");
        press(&mut app, KeyCode::Char('h'));
        press(&mut app, KeyCode::Char('1'));
        press(&mut app, KeyCode::Down);
        // and the composer is back under the ask
        let text = draw(&app);
        assert!(app.input.text() == "h1" && app.asks.len() == 1 && text.contains(" Ctrl+Y allows · Ctrl+A always · Ctrl+N denies"), "{text}");
        assert!(text.lines().any(|l| l.starts_with("> h1")), "{text}");
        app.key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL));
        assert!(app.asks.is_empty() && app.input.text() == "h1");
        // under a panel, which has the keys till Esc, only a click is named,
        // and it answers
        app.input = Prompt::default();
        ask(&mut app, "whoami");
        app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
        let text = draw(&app);
        assert!(app.panel.is_some() && text.contains(" a click answers · the keys after Esc") && !text.contains("↑↓ or 1–3"), "{text}");
        let y = text.lines().position(|l| l.contains("3. Deny")).unwrap_or_else(|| panic!("{text}"));
        app.handle(Ev::Click(40, y as u16));
        assert!(app.asks.is_empty() && app.panel.is_some());
    }

    #[test]
    fn a_post_for_the_user_waits_until_seen() {
        let mut app = app();
        let post = |id: i64, to: &str| Posted {
            id,
            author: "bob".into(),
            kind: "question".into(),
            body: format!("@{to} ok?"),
            mentions: vec![to.into()],
            about: Default::default(),
        };
        // a full head: "for you" ends the post's last line, not cut at the edge
        {
            let mut a = App::offline(&["ann"]);
            let body = "@semih re #: No: with the last byte read, the end is the file's length already. The clamp goes, and its test turns into one for a file with no newline.";
            a.posted(Posted {
                id: 9,
                author: "ann".into(),
                kind: "answer".into(),
                body: body.into(),
                mentions: vec!["semih".into()],
                about: Default::default(),
            });
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 4)).unwrap();
            term.draw(|f| a.draw_stream(f, f.area())).unwrap();
            let text = buffer_text(term.backend().buffer(), false);
            let rows: Vec<&str> = text.lines().filter(|l| !l.is_empty()).collect();
            assert!(rows[0].ends_with("already. The") && rows[1].ends_with("newline.  for you"), "{text}");
        }
        app.posted(post(1, "semih"));
        app.posted(post(2, "carol"));
        app.posted(post(3, "semih"));
        assert_eq!(app.unread, [0, 2]);
        let (lines, _) = app.render_entry(&app.entries[0], false, false, 6, 80);
        let mark = lines[0].spans[2].style;
        assert!(mark.fg == Some(Color::Yellow) && mark.add_modifier.contains(Modifier::BOLD) && mark.bg.is_none());
        // Ctrl+G goes to the oldest, then the next
        app.filter = Filter::Agent(0);
        app.key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
        assert_eq!((app.sel, app.filter == Filter::All, app.unread.clone()), (Some(0), true, vec![2]));
        // selecting it with the arrows reads it too
        app.select(1);
        app.select(1);
        assert!(app.unread.is_empty());
        app.posted(post(4, "semih"));
        // answering reads everything
        app.input.insert_str("@bob yes");
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.unread.is_empty());
    }

    #[test]
    fn each_ones_turn_reads_apart_and_the_selected_entry_stands_out() {
        let mut app = app();
        app.entry("bob", Some(1), Kind::Text, "one".into(), String::new());
        app.entry("bob", Some(1), Kind::Text, "two".into(), String::new());
        app.entry("alice", Some(0), Kind::Text, "three".into(), String::new());
        let text: Vec<String> = app.stream_lines(10, 40).iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect()).collect();
        let at = text.iter().position(|l| l.ends_with("two")).unwrap_or_else(|| panic!("{text:?}"));
        // none between bob's two, one before alice's
        assert!(text[at - 1].ends_with("one") && text[at + 1].is_empty() && text[at + 2].ends_with("three"), "{text:?}");
        app.sel = Some(1);
        let lines = app.stream_lines(10, 40);
        let two = lines.iter().find(|l| l.spans.iter().any(|s| s.content == "two")).unwrap();
        assert_eq!((two.width(), two.style.bg), (40, Some(SELECTED)));
        // a click on an entry selects it; Enter opens it, the box as tall as it
        let draw = |app: &App| -> String {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 20)).unwrap();
            term.draw(|f| app.draw(f)).unwrap();
            buffer_text(term.backend().buffer(), false)
        };
        let s = draw(&app);
        let row = s.lines().position(|l| l.ends_with("one")).unwrap_or_else(|| panic!("{s}"));
        app.handle(Ev::Click(30, row as u16));
        assert_eq!(app.sel, Some(0));
        app.key(KeyEvent::from(KeyCode::Enter));
        let s = draw(&app);
        // a blank row between the status line and its top border
        assert!(s.lines().nth(1).is_some_and(|l| l.trim().is_empty()) && s.lines().nth(4).is_some_and(|l| l.contains('└')), "{s}");
        // in a full stream a click selects in place: nothing moves
        app.key(KeyEvent::from(KeyCode::Esc));
        app.key(KeyEvent::from(KeyCode::Esc));
        for n in 0..30 {
            app.entry(["bob", "alice"][n % 2], Some(n % 2), Kind::Text, format!("line {n}"), String::new());
        }
        let before = draw(&app);
        let row = before.lines().position(|l| l.ends_with("line 25")).unwrap_or_else(|| panic!("{before}"));
        app.handle(Ev::Click(30, row as u16));
        assert_eq!(app.entries[app.sel.unwrap()].text, "line 25");
        assert_eq!(draw(&app), before);
    }

    #[test]
    fn a_selected_post_stays_in_view_above_the_newer_line() {
        let mut app = app();
        for n in 0..10 {
            app.info(format!("line {n}"));
        }
        app.sel = Some(4);
        let text: Vec<String> = app.stream_lines(5, 80).iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect()).collect();
        assert_eq!(text.len(), 5);
        // padded to the width, so its background spans it
        assert!(text[3].trim_end().ends_with("line 4"), "{text:?}");
        assert!(text[4].contains("↓ 5 newer"), "{text:?}");
        // at the end there is no newer line
        app.sel = None;
        let text: Vec<String> = app.stream_lines(5, 80).iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect()).collect();
        assert!(text[4].ends_with("line 9"), "{text:?}");
    }

    #[test]
    fn the_composer_and_status_bars_are_terns_and_their_segs_click() {
        let mut app = App::offline(&["alice", "bob"]);
        app.info("first".into());
        app.input.insert_str("@bob see task://3");
        let (bar, _) = app.composer_line(80);
        let text = bar.to_string();
        assert!(text.starts_with("─ ✉ messages ─ → @bob ─ task 3 ───") && text.ends_with("─ Help ─ ⏎ Send") && text.chars().count() == 80, "{bar}");
        // My Messages first, its ✉ in color (semih #5976)
        assert!(bar.spans.iter().any(|s| s.content == "✉ messages" && s.style.fg == Some(Color::Cyan)), "{bar:?}");
        // a narrow bar drops its last left segs, not Send
        let narrow = app.composer_line(32).0.to_string();
        assert!(narrow.starts_with("─ ✉ messages ─") && !narrow.contains("@bob") && narrow.ends_with("─ ⏎ Send") && narrow.chars().count() == 32, "{narrow}");
        // the reference picked in a task's yellow, in the bar and in the message line
        assert!(bar.spans.iter().any(|s| s.content.contains('3') && s.style.fg == Some(Color::Yellow)), "{bar:?}");
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let buf = term.backend().buffer().clone();
        let y = (0..20).find(|&y| buf[(0, y)].symbol() == ">").unwrap();
        assert!((0..80).any(|x| buf[(x, y)].symbol() == "3" && buf[(x, y)].fg == Color::Yellow));
        let mut click = |app: &mut App, label: &str| {
            term.draw(|f| app.draw(f)).unwrap();
            let text = buffer_text(term.backend().buffer(), false);
            let (y, line) = text.lines().enumerate().find(|(_, l)| l.contains(label)).unwrap_or_else(|| panic!("no {label:?}:\n{text}"));
            let x = line[..line.find(label).unwrap()].chars().count() as u16;
            app.handle(Ev::Click(x + 1, y as u16));
        };
        // the members and the spend are the status line's, at the top
        click(&mut app, "Ctrl+O members");
        assert!(matches!(app.panel, Some((Panel::Members, _))));
        app.panel = None;
        click(&mut app, "$0.00");
        assert!(matches!(app.panel, Some((Panel::Spend, _))));
        app.panel = None;
        click(&mut app, "✉ messages");
        assert!(matches!(app.panel, Some((Panel::Inbox, _))));
        app.panel = None;
        click(&mut app, "Help");
        assert!(matches!(app.panel, Some((Panel::Keys, _))));
        app.panel = None;
        // a narrowed stream says so; a click shows everything again
        app.filter = Filter::Agent(1);
        click(&mut app, "@bob only · click for all");
        assert!(app.filter == Filter::All);
    }

    #[test]
    fn blank_rows_and_rules_part_the_screen() {
        let mut app = app();
        app.info("first".into());
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 12)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let buf = term.backend().buffer();
        let row = |y: u16| (0..60).map(|x| buf[(x, y)].symbol()).collect::<String>();
        assert!(row(0).contains("alice"), "{}", row(0));
        assert_eq!(row(1).trim(), "");
        assert!(row(2).contains("first"), "{}", row(2));
        // at the bottom: a blank row, no board with nothing on it, the
        // rule, the message line, tern's composer bar with its status bar
        // on it, the screen's last line
        assert_eq!(row(8).trim(), "", "{}", row(8));
        assert!(row(9).starts_with('─'), "{}", row(9));
        assert!(row(10).starts_with('>'), "{}", row(10));
        assert!(row(11).starts_with("─ ✉ messages ─") && row(11).ends_with("─ Help ─ ⏎ Send"), "{}", row(11));
    }

    #[test]
    fn at_lists_the_members_and_tab_completes() {
        let mut app = app();
        app.agents.push(Agent::new("bob", std::env::temp_dir(), None, None));
        let tab = KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE);
        app.input.insert_str("look @");
        let names: Vec<String> = app.mentions().into_iter().map(|(m, _)| m).collect();
        assert_eq!(names, ["@alice", "@bob", "@all"]);
        app.input.insert_str("b");
        assert_eq!(app.mentions()[0], ("@bob".into(), "not started".into()));
        app.key(tab);
        assert_eq!(app.input.text(), "look @bob ");
        // an urgent mention keeps its !
        app.input.set("!@al".into());
        app.key(tab);
        assert_eq!(app.input.text(), "!@alice ");
        // @all, and nothing for an address or an unknown name
        app.input.set("cc @a".into());
        assert_eq!(app.mentions().len(), 2);
        app.input.set("cc @all".into());
        app.key(tab);
        assert_eq!(app.input.text(), "cc @all ");
        app.input.set("mail a@b".into());
        assert!(app.mentions().is_empty());
        app.input.set("@zed".into());
        assert!(app.mentions().is_empty());
        // a command still comes first
        app.input.set("/me".into());
        assert!(app.mentions().is_empty() && !app.commands().is_empty());
    }

    #[test]
    fn hash_lists_tasks_and_pull_requests_and_tab_writes_them() {
        let mut app = app();
        let tab = KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE);
        app.hub.add_task("Release notes", "semih", None, &[], i64::MAX, &mut String::new()).unwrap();
        app.gh_refs.borrow_mut().refs =
            vec![refs::GhRef { kind: "PR", number: 1364, state: "merged".into(), title: "Read a key row".into(), author: "ann".into(), updated: 0 }];
        app.input.insert_str("see #");
        let listed: Vec<String> = app.list().into_iter().map(|(i, _)| i).collect();
        assert_eq!(listed, ["task://1", "pr://1364"]);
        // a pull request shows with its glyph, and is sent as members' brief
        // reads it, not as a message's #N
        app.input.insert_str("key");
        app.key(tab);
        assert_eq!(app.input.text(), "see ⇄\u{a0}1364 ");
        assert_eq!(refs::written(app.input.text()), "see pr://1364 ");
        app.input.set("#rel".into());
        app.key(tab);
        assert_eq!(app.input.text(), "☑\u{a0}1 ");
        // after "re ", a message first, and re://2841 takes the "re " in
        let ix = app.entry("bob", None, Kind::Post { to_me: false }, "[finding] the index plan".into(), String::new());
        app.entries[ix].post = 2841;
        app.input.set("ok, re #".into());
        assert_eq!(app.list()[0], ("re://2841".into(), "@bob · the index plan".into()));
        app.key(tab);
        assert_eq!(app.input.text(), "ok, ↩\u{a0}2841 ");
        app.input.set("more #".into());
        assert_eq!(app.list()[0].0, "task://1");
        // a message number written whole that the list has not: Enter sends
        // it, not the PR its digits start
        app.input.set("re #136".into());
        assert_eq!(app.list()[0].0, "pr://1364");
        assert!(!app.complete(true));
        assert_eq!(app.input.text(), "re #136");
        // offline, no gh read was started; nothing for a word without #
        assert!(!app.gh_refs.borrow().reading);
        app.input.set("issue".into());
        assert!(app.list().is_empty());
        // one Backspace takes a reference whole, here as in tern
        app.input.set("ğ see pr://1364".into());
        app.key(KeyEvent::from(KeyCode::Backspace));
        assert_eq!(app.input.text(), "ğ see ");
        app.key(KeyEvent::from(KeyCode::Backspace));
        assert_eq!(app.input.text(), "ğ see");
        app.input.set("ğ see ⇄\u{a0}1364".into());
        app.key(KeyEvent::from(KeyCode::Backspace));
        assert_eq!(app.input.text(), "ğ see ");
    }

    #[test]
    fn arrows_pick_in_the_lists_and_enter_completes() {
        let mut app = app();
        app.agents.push(Agent::new("bob", std::env::temp_dir(), None, None));
        let key = |c| KeyEvent::new(c, KeyModifiers::NONE);
        // @: ↓ picks bob, ↑ wraps to @all, Enter completes without sending
        app.input.insert_str("look @");
        app.key(key(KeyCode::Down));
        assert_eq!(app.pick, 1);
        app.key(key(KeyCode::Up));
        app.key(key(KeyCode::Up));
        assert_eq!(app.pick, 2);
        app.key(key(KeyCode::Down));
        app.key(key(KeyCode::Down));
        app.key(key(KeyCode::Enter));
        assert_eq!(app.input.text(), "look @bob ");
        // typing starts the pick over
        app.input.set("@".into());
        app.key(key(KeyCode::Down));
        app.key(key(KeyCode::Char('b')));
        assert_eq!(app.pick, 0);
        // a name written whole is sent by Enter
        app.input.set("hi @bob".into());
        app.key(key(KeyCode::Enter));
        assert!(app.input.is_empty());
        // /: Enter on a command that takes an argument completes it
        app.input.set("/".into());
        let i = app.commands().iter().position(|(c, _)| c.starts_with("/merge")).unwrap();
        for _ in 0..i {
            app.key(key(KeyCode::Down));
        }
        app.key(key(KeyCode::Enter));
        assert_eq!(app.input.text(), "/merge ");
        // one that takes nothing runs
        app.input.set("/hel".into());
        app.key(key(KeyCode::Enter));
        assert!(app.input.is_empty());
    }

    #[test]
    fn a_click_on_the_terminal_screen_does_what_terns_does() {
        let mut app = app();
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        app.input.set("/re".into());
        term.draw(|f| app.draw(f)).unwrap();
        let text = buffer_text(term.backend().buffer(), false);
        // the / list's second item, clicked: taken as Tab takes it
        let (row, line) = text.lines().enumerate().filter(|(_, l)| l.contains("/re")).nth(1).unwrap();
        let name = line.split_whitespace().find(|w| w.starts_with("/re")).unwrap().to_owned();
        app.handle(Ev::Click(10, row as u16));
        assert_eq!(app.input.text().trim_end(), name, "{text}");
        // where nothing was drawn to click, nothing happens
        app.handle(Ev::Click(0, 0));
        assert_eq!(app.input.text().trim_end(), name);
    }

    #[test]
    fn help_is_terns_keys_panel_in_the_terminal_too() {
        assert_eq!((keycap("ctrl+r"), keycap("alt+up"), keycap("enter")), ("Ctrl+R".into(), "Alt+↑".into(), "Enter".into()));
        let mut app = app();
        app.submit("/help");
        assert!(app.panel == Some((Panel::Keys, 0)));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(150, 80)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let s = buffer_text(term.backend().buffer(), false);
        // tern's groups, the terminal's own, the rules, and the commands two a row
        for want in ["Writing", "Ctrl+R ", "A member asks", "In a terminal", "Shift+↑ ↓", "Rules", "Bash | git stash pop"] {
            assert!(s.contains(want), "{want}: {s}");
        }
        assert!(s.lines().any(|l| l.contains("/task title") && l.contains("/btw @name Q")), "{s}");
        // a long one wraps under its words, not under its key
        assert!(s.lines().any(|l| l.contains(&format!("│{}all members voted", " ".repeat(23)))), "{s}");
        // longer than the screen, it ends over the composer, never on it
        term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let s = buffer_text(term.backend().buffer(), false);
        let rows: Vec<&str> = s.lines().collect();
        let prompt = rows.iter().rposition(|l| l.starts_with('>')).unwrap();
        assert!(rows[prompt - 2].contains('┘') && !rows[prompt].contains('│') && !rows[prompt - 1].contains('│'), "{s}");
        app.key(KeyEvent::from(KeyCode::Esc));
        assert!(app.panel.is_none());
    }

    #[test]
    fn up_walks_what_was_sent_and_shift_up_picks_an_entry() {
        let mut app = app();
        app.entry("bob", None, Kind::Info, "a line".into(), String::new());
        app.sent = vec!["run the tests".into()];
        app.handle(Ev::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE)));
        assert_eq!(app.input.text(), "run the tests");
        assert!(app.sel.is_none());
        app.handle(Ev::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT)));
        assert!(app.sel.is_some());
    }

    #[test]
    fn a_done_waiting_on_review_opens_its_diff_to_note_and_answer() {
        let mut app = app();
        app.submit("/task Lexer");
        let mut t = String::new();
        app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
        app.hub.write(|s| s.done(1, "alice", Some("x"), Some("bob"), &mut t)).unwrap();
        app.posted(Posted {
            id: 9,
            author: SYSTEM.into(),
            kind: "done".into(),
            body: "@alice finished task 1 (x); @bob reviews it".into(),
            mentions: Vec::new(),
            about: Default::default(),
        });
        let ix = app.entries.len() - 1;
        app.reviews = vec![(1, "c1".into(), "lex.rs +2 −1".into())];
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
        let mut draw = |app: &mut App| {
            term.draw(|f| app.draw(f)).unwrap();
            buffer_text(term.backend().buffer(), false)
        };
        let s = draw(&mut app);
        assert!(s.contains("lex.rs +2 −1 ·   Diff    Approve    Send back"), "{s}");
        // Enter on the notice opens the Diff panel, not its detail
        app.sel = Some(ix);
        app.key(KeyEvent::from(KeyCode::Enter));
        assert!(app.panel == Some((Panel::Diff, 0)) && app.detail.is_none());
        let patch = "diff --git a/src/lex.rs b/src/lex.rs\n@@ -10,2 +10,3 @@\n-let a = 1;\n+let a = 2;\n+let b = 3;\n";
        let files = vec![("src/lex.rs".to_owned(), patch.to_owned(), "+2 −1".to_owned()), ("README.md".to_owned(), String::new(), "+1 −0".to_owned())];
        app.diff = Some((Some(1), "task 1".into(), files, 0));
        let s = draw(&mut app);
        assert!(
            s.contains("task 1 · 2 files") && s.contains("src/lex.rs +2 −1") && s.contains("10 + let a = 2;") && s.contains("a Approve   b Send back"),
            "{s}"
        );
        // the wheel moves the line as ↓↑ do, to the change's last line, not
        // where another panel's end was left (Fable #8, semih #6133)
        app.panel_end.set(0);
        app.handle(Ev::Scroll(1));
        assert!(app.panel == Some((Panel::Diff, 3)));
        app.handle(Ev::Scroll(1));
        assert!(app.panel == Some((Panel::Diff, 3)));
        app.handle(Ev::Scroll(-1));
        assert!(app.panel == Some((Panel::Diff, 0)));
        // ↓ to a line, Enter writes a note on it, Enter adds it
        app.input.set("my draft".into());
        app.key(KeyEvent::from(KeyCode::Down));
        app.key(KeyEvent::from(KeyCode::Down));
        app.key(KeyEvent::from(KeyCode::Enter));
        assert!(app.noting.as_ref().is_some_and(|n| n.0 == 2) && app.input.is_empty());
        for c in "why 2?".chars() {
            app.key(KeyEvent::from(KeyCode::Char(c)));
        }
        assert!(draw(&mut app).contains("✎ src/lex.rs:10: why 2?"));
        app.key(KeyEvent::from(KeyCode::Enter));
        assert_eq!((app.notes.len(), app.input.text()), (1, "my draft"));
        let s = draw(&mut app);
        assert!(s.contains("✎ why 2?") && s.contains("a Approve · 1 note   b Send back · 1 note"), "{s}");
        // a click on a file shows it from its first line (Fable #11), as → does
        app.key(KeyEvent::from(KeyCode::Down));
        app.click(Position::new(3, s.lines().position(|l| l.contains("README.md +1")).unwrap() as u16));
        assert!(app.panel == Some((Panel::Diff, 0)) && app.diff.as_ref().is_some_and(|d| d.3 == 1));
        app.key(KeyEvent::from(KeyCode::Left));
        // → the next file, from its first line; b writes the verdict
        app.key(KeyEvent::from(KeyCode::Right));
        assert!(app.panel == Some((Panel::Diff, 0)) && app.diff.as_ref().is_some_and(|d| d.3 == 1));
        app.key(KeyEvent::from(KeyCode::Char('b')));
        assert_eq!((app.input.text(), app.panel.is_none()), ("/review 1 back ", true));
    }

    #[test]
    fn widths_count_cells_and_a_long_path_keeps_its_file_name() {
        // Fable #12: a wide character takes two cells
        assert_eq!((cut("abcdef", 3), cut("abc", 3), cut("長い題名です", 5)), ("abc…".to_owned(), "abc".to_owned(), "長い…".to_owned()));
        let mut app = app();
        let patch = "diff --git a/x b/x\n@@ -1 +1 @@\n-a\n+b\n";
        let path = "src/a/very/long/directory/for/the/test/lexer_tokens.rs";
        app.diff = Some((None, "h1".into(), vec![(path.into(), patch.into(), "+1 −1".into())], 0));
        app.panel = Some((Panel::Diff, 0));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let s = buffer_text(term.backend().buffer(), false);
        assert!(s.lines().any(|l| l.contains("│…") && l.contains("lexer_tokens.rs +1 −1│")), "{s}");
    }

    #[test]
    fn a_plan_post_opens_to_note_its_rows_and_answer_in_one_post() {
        let mut app = app();
        let body = "Two parts:\n\n1. the lexer\n2. the parser";
        let plan = app.entry("bob", None, Kind::Post { to_me: false }, format!("[plan] {body}"), body.into());
        app.entries[plan].post = 7;
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
        let mut draw = |app: &mut App| {
            term.draw(|f| app.draw(f)).unwrap();
            buffer_text(term.backend().buffer(), false)
        };
        assert!(draw(&mut app).contains(" Review   its rows to note, then approve or send back"));
        app.sel = Some(plan);
        app.key(KeyEvent::from(KeyCode::Enter));
        assert!(app.panel == Some((Panel::Plan, 0)) && app.detail.is_none());
        // a draft written meanwhile comes back after the note
        app.input.set("my draft".into());
        let s = draw(&mut app);
        assert!(s.contains("Plan · @bob · #7") && s.contains("1. the lexer") && s.contains("a Approve   b Send back"), "{s}");
        // with no note, b sends nothing back
        app.key(KeyEvent::from(KeyCode::Char('b')));
        assert!(app.panel.is_some() && app.plan.is_some());
        // ↓ to a row, Enter writes a note on it, Enter adds it
        app.key(KeyEvent::from(KeyCode::Down));
        app.key(KeyEvent::from(KeyCode::Down));
        app.key(KeyEvent::from(KeyCode::Enter));
        for c in "tests first".chars() {
            app.key(KeyEvent::from(KeyCode::Char(c)));
        }
        assert!(draw(&mut app).contains("✎ line 3: tests first"));
        app.key(KeyEvent::from(KeyCode::Enter));
        let s = draw(&mut app);
        assert!(s.contains("✎ tests first") && s.contains("b Send back · 1 note"), "{s}");
        app.key(KeyEvent::from(KeyCode::Char('b')));
        let mut recent = Vec::new();
        app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
        assert_eq!(recent[0].body, "@bob re://7\n\n> 2. the parser\ntests first");
        assert!(app.panel.is_none() && app.input.text() == "my draft");
        // rows that wrap: the picked one is still on screen, whole (Fable #7)
        let long = (1..=12).map(|n| format!("{n}. {}", "word ".repeat(40))).collect::<Vec<_>>().join("\n");
        let plan = app.entry("bob", None, Kind::Post { to_me: false }, format!("[plan] {long}"), long.clone());
        app.entries[plan].post = 8;
        app.open_plan(plan);
        for _ in 0..10 {
            app.key(KeyEvent::from(KeyCode::Down));
        }
        let s = draw(&mut app);
        assert!(s.contains("11. word") && !s.contains(" 1. word"), "{s}");
    }

    #[test]
    fn a_poll_not_voted_on_stands_in_the_composers_place_and_votes_at_once() {
        let mut app = app();
        app.submit("/poll Sub-agents? | yes | no");
        app.submit("/poll Tabs? | two | four");
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        let mut draw = |app: &mut App| {
            term.draw(|f| app.draw(f)).unwrap();
            buffer_text(term.backend().buffer(), false)
        };
        let open = |app: &App, id| {
            let mut options = Vec::new();
            app.hub.ballot(id, &app.opts.human, &mut options).unwrap()
        };
        // as Claude Code's question, in the composer's place: the polls as
        // tabs, the question, the options and the keys
        let s = draw(&mut app);
        assert!(
            s.contains(
                "  ☐ poll 1  0/0 voted   ☐ poll 2\n Sub-agents?\n\n ❯ 1. yes\n   2. no\n   3. None of these\n\n Enter or 1–3 votes · ↑↓ move · ←→ polls · Esc to write"
            ),
            "{s}"
        );
        assert!(!s.contains("\n> "), "{s}");
        // under a panel, which has the keys, only a click is named
        app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
        let s = draw(&mut app);
        assert!(app.panel.is_some() && s.contains(" a click on an option votes · the keys after Esc") && !s.contains("Enter or 1–3"), "{s}");
        app.key(KeyEvent::from(KeyCode::Esc));
        assert!(app.panel.is_none());
        // ↓ moves the ❯; a letter goes nowhere; ↑ moves it back, not
        // recalling what was sent, as the terminal's keys go recall first
        app.sent.push("sent before".into());
        let press = |app: &mut App, code| {
            let k = KeyEvent::from(code);
            if !app.recall(&k) {
                app.key(k)
            }
        };
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Char('x'));
        assert!(app.input.is_empty() && draw(&mut app).contains(" ❯ 2. no"));
        press(&mut app, KeyCode::Up);
        assert!(app.input.is_empty() && draw(&mut app).contains(" ❯ 1. yes"));
        press(&mut app, KeyCode::Down);
        // → the next poll, ← back
        press(&mut app, KeyCode::Right);
        assert!(draw(&mut app).contains(" Tabs?\n\n ❯ 1. two"));
        press(&mut app, KeyCode::Left);
        assert!(draw(&mut app).contains(" Sub-agents?"));
        // a member's ask does not hide it: the poll is under the ask
        app.agent_event(
            0,
            AgentEvent::Ask { request_id: "r1".into(), tool: "Bash".into(), input: serde_json::json!({ "command": "ls" }), suggestions: Value::Null },
        );
        let s = draw(&mut app);
        assert!(s.contains("3. Deny") && s.contains(" Sub-agents?"), "{s}");
        // the ask takes the keys first: ↓ moves its ❯, not the poll's, and
        // Esc denies it; answered, the poll's are the poll's again
        press(&mut app, KeyCode::Down);
        assert!(draw(&mut app).contains(" ❯ 2. Always allow") && app.input.is_empty());
        press(&mut app, KeyCode::Up);
        assert!(draw(&mut app).contains(" ❯ 1. Allow") && app.input.is_empty());
        // a letter the ask leaves starts a message, the poll under it not
        // swallowing it
        press(&mut app, KeyCode::Char('h'));
        assert_eq!(app.input.text(), "h");
        press(&mut app, KeyCode::Backspace);
        press(&mut app, KeyCode::Esc);
        assert!(app.asks.is_empty() && draw(&mut app).contains(" Sub-agents?"));
        // None of these takes its why in its row, and votes only with one
        press(&mut app, KeyCode::Char('3'));
        let s = draw(&mut app);
        assert!(s.contains(" ❯ 3. None of these · why?\n\n write why · Enter votes · Esc back"), "{s}");
        press(&mut app, KeyCode::Enter);
        assert!(open(&app, 1));
        for c in "later?".chars() {
            press(&mut app, KeyCode::Char(c));
        }
        press(&mut app, KeyCode::Backspace);
        assert!(draw(&mut app).contains("None of these · why? later\n") && app.input.is_empty());
        // Esc, the options again
        press(&mut app, KeyCode::Esc);
        assert!(draw(&mut app).contains(" ❯ 3. None of these\n\n Enter or 1–3"));
        // Enter votes the one the ❯ is on, at once, no why asked
        press(&mut app, KeyCode::Up);
        press(&mut app, KeyCode::Enter);
        assert!(!open(&app, 1) && app.input.is_empty());
        // voted, the other shows, alone
        let s = draw(&mut app);
        assert!(s.contains("  ☐ poll 2  0/0 voted\n Tabs?") && !s.contains("←→"), "{s}");
        // Esc puts it off; /vote alone, or with its id, brings it back from
        // the keyboard (semih #5949)
        press(&mut app, KeyCode::Esc);
        assert!(!draw(&mut app).contains("0/0 voted"));
        app.submit("/vote");
        assert!(draw(&mut app).contains("☐ poll 2  0/0 voted\n Tabs?"));
        press(&mut app, KeyCode::Esc);
        app.submit("/vote 2");
        assert!(draw(&mut app).contains("☐ poll 2  0/0 voted\n Tabs?"));
        // and a message sent, what Esc was for, brings it back too (bob #5956)
        press(&mut app, KeyCode::Esc);
        app.submit("@claude hi");
        assert!(draw(&mut app).contains("☐ poll 2  0/0 voted\n Tabs?"));
        // Esc again, and the composer is the person's; its seg on the dock
        // brings it back
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Char('h'));
        assert_eq!(app.input.text(), "h");
        let s = draw(&mut app);
        assert!(!s.contains("0/0 voted"), "{s}");
        let (y, line) = s.lines().enumerate().find(|(_, l)| l.contains(" poll 2 ")).unwrap_or_else(|| panic!("{s}"));
        app.click(Position::new(line[..line.find(" poll 2 ").unwrap()].chars().count() as u16 + 2, y as u16));
        // with something written the card is over the composer, a click
        // on an option votes it
        let s = draw(&mut app);
        assert!(s.contains("☐ poll 2  0/0 voted\n Tabs?") && s.contains(" a click on an option votes") && s.contains("\n> h"), "{s}");
        let y = s.lines().position(|l| l.contains("2. four")).unwrap_or_else(|| panic!("{s}"));
        app.click(Position::new(40, y as u16));
        assert!(!open(&app, 2) && app.input.text() == "h");
    }

    #[test]
    fn a_poll_with_long_options_has_each_written_whole() {
        let mut app = app();
        let long = "the top line counts only the members, ".repeat(4);
        app.submit(&format!("/poll {long}? | {long}end | short"));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 30)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let s = buffer_text(term.backend().buffer(), false);
        // the option wrapped under its label, not cut
        assert!(s.contains(" ❯ 1. the top line") && s.contains("\n      members, the top") && s.contains("\n      the members, end\n   2. short"), "{s}");
        // on a short terminal its keys stay, the options cut around the ❯
        // (semih #5997)
        let mut short = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 15)).unwrap();
        short.draw(|f| app.draw(f)).unwrap();
        let cut = buffer_text(short.backend().buffer(), false);
        assert!(cut.contains(" ❯ 1. the top line") && cut.contains("more rows below, ↑↓ to see them") && cut.contains("Enter or 1–3 votes"), "{cut}");
        app.key(KeyEvent::from(KeyCode::Down));
        short.draw(|f| app.draw(f)).unwrap();
        let cut = buffer_text(short.backend().buffer(), false);
        assert!(cut.contains(" ❯ 2. short") && !cut.contains("1. the top line") && cut.contains("Enter or 1–3 votes"), "{cut}");
        assert!(cut.contains("3 more rows above, 1 below"), "{cut}");
        // on the last, the cut rows are all above the ❯, and the row says so
        // over it
        app.key(KeyEvent::from(KeyCode::Down));
        short.draw(|f| app.draw(f)).unwrap();
        let cut = buffer_text(short.backend().buffer(), false);
        let above = cut.find("4 more rows above").unwrap_or_else(|| panic!("{cut}"));
        assert!(above < cut.find(" ❯ 3. None of these").unwrap(), "{cut}");
        app.key(KeyEvent::from(KeyCode::Up));
        // at 10 rows the blank rows, the question's later row and the rule
        // go; its head, ❯, "… more" and keys stay (Fable #3)
        let mut tiny = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 10)).unwrap();
        tiny.draw(|f| app.draw(f)).unwrap();
        let cut = buffer_text(tiny.backend().buffer(), false);
        assert!(cut.contains("☐ poll 1") && cut.contains(" ❯ 2. short\n") && cut.contains("more rows") && cut.contains("Enter or 1–3 votes"), "{cut}");
        // its tab's hit is on the head's row, the first now
        let y = cut.lines().position(|l| l.contains("☐ poll 1")).unwrap() as u16;
        assert!(app.hits.borrow().iter().any(|(r, m)| r.y == y && matches!(m, tsp::Msg::Ballot(1))));
        term.draw(|f| app.draw(f)).unwrap();
        let y = s.lines().position(|l| l.contains("2. short")).unwrap_or_else(|| panic!("{s}"));
        app.click(Position::new(3, y as u16));
        let mut options = Vec::new();
        assert!(!app.hub.ballot(1, &app.opts.human, &mut options).unwrap());
    }

    #[test]
    fn the_branch_panel_lists_branches_commits_and_prs_and_shows_the_picked_change() {
        let mut app = app();
        let now = chrono::Utc::now().timestamp();
        let commits: Vec<Commit> =
            (1..=6).rev().map(|n| [format!("h{n}"), "@bob".into(), (now - 300).to_string(), format!("Cards (bob #9, task 5{n}): change {n}")]).collect();
        app.log = Some((commits, HashMap::from([("alice".to_owned(), 2)]), "main · even with origin/main".into()));
        app.branches.insert("alice".into(), (1, 0));
        app.prs = vec![["12".into(), "alice".into(), "https://github.com/o/r/pull/12".into(), now.to_string()]];
        app.pr_seen.insert("https://github.com/o/r/pull/12".into(), ("Lexer (alice)".into(), "OPEN".into()));
        app.panel = Some((Panel::Branch, 0));
        app.branch_pick = "m:alice".into();
        let patch = "diff --git a/src/lex.rs b/src/lex.rs\n@@ -1 +1 @@\n-let a = 1;\n+let a = 2;\n";
        app.diff = Some((None, "m:alice".into(), vec![("src/lex.rs".into(), patch.into(), "+1 −1".into())], 0));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 30)).unwrap();
        let mut draw = |app: &mut App| {
            term.draw(|f| app.draw(f)).unwrap();
            buffer_text(term.backend().buffer(), false)
        };
        let s = draw(&mut app);
        for want in [
            "main · even with origin/main",
            "Members (1)",
            "@alice  no task  ↑1  2 edited",
            "Recent commits (6)",
            "Cards: change 6  @bob · task 56  5m",
            "1 more",
            "Pull requests (1)",
            "#12 Lexer  open  @alice  now",
            "src/lex.rs  +1 −1",
            // each line its number, as the Diff panel's
            "1 - let a = 1;",
            "1 + let a = 2;",
        ] {
            assert!(s.contains(want), "{want:?} missing:\n{s}");
        }
        // a click picks a row, the change from its top (Fable #11)
        app.panel = Some((Panel::Branch, 5));
        let y = s.lines().position(|l| l.contains("Cards: change 4")).unwrap();
        app.click(Position::new(4, y as u16));
        assert!(app.branch_pick == "c:h4" && app.panel == Some((Panel::Branch, 0)), "{}", app.branch_pick);
        app.click(Position::new(4, s.lines().position(|l| l.contains("@alice  no task")).unwrap() as u16));
        assert_eq!(app.branch_pick, "m:alice");
        draw(&mut app);
        // ↓ the first commit; down to "N more", Enter lists the rest and
        // picks the first of them
        app.key(KeyEvent::from(KeyCode::Down));
        assert_eq!(app.branch_pick, "c:h6");
        for _ in 0..5 {
            app.key(KeyEvent::from(KeyCode::Down));
        }
        assert_eq!(app.branch_pick, "c:more");
        app.key(KeyEvent::from(KeyCode::Enter));
        assert!(app.branch_all && app.branch_pick == "c:h1");
        assert!(draw(&mut app).contains("Cards: change 1"));
        // a title too long for the column ends in "…": who and when stay
        app.log.as_mut().unwrap().0[0][3] = format!("Cards (bob #9, task 56): {}", "a long title ".repeat(8));
        let s = draw(&mut app);
        let row = s.lines().find(|l| l.contains("a long title")).unwrap();
        assert!(row.contains("…  @bob · task 56  5m"), "{s}");
        // wide characters too: the row keeps to its column
        app.log.as_mut().unwrap().0[0][3] = format!("Cards (bob #9, task 56): {}", "長い題名".repeat(12));
        let s = draw(&mut app);
        let row = s.lines().find(|l| l.contains('長')).unwrap();
        assert!(row.contains("…  @bob · task 56  5m"), "{s}");
        // the pull request's summary
        app.key(KeyEvent::from(KeyCode::Down));
        assert_eq!(app.branch_pick, "p:12");
        assert!(draw(&mut app).contains("https://github.com/o/r/pull/12"));
        // m merges only a branch that waits; Ctrl+B closes it, as Esc does
        app.key(KeyEvent::from(KeyCode::Char('m')));
        assert!(app.panel.is_some());
        app.key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL));
        assert!(app.panel.is_none());
    }

    #[test]
    fn the_branch_panels_change_scrolls_by_the_wheel_to_its_last_line() {
        // semih #6027: the wheel did nothing, as it stopped at the end
        // another panel had left
        let mut app = app();
        app.branches.insert("alice".into(), (1, 0));
        app.panel = Some((Panel::Branch, 0));
        app.branch_pick = "m:alice".into();
        let patch: String = (1..=60).map(|n| format!("+let a{n} = {n};\n")).collect();
        let patch = format!("diff --git a/src/lex.rs b/src/lex.rs\n@@ -0,0 +1,60 @@\n{patch}");
        app.diff = Some((None, "m:alice".into(), vec![("src/lex.rs".into(), patch, "+60".into())], 0));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 30)).unwrap();
        let mut draw = |app: &mut App| {
            term.draw(|f| app.draw(f)).unwrap();
            buffer_text(term.backend().buffer(), false)
        };
        assert!(!draw(&mut app).contains("let a40 "));
        for _ in 0..10 {
            app.handle(Ev::Scroll(1));
        }
        let s = draw(&mut app);
        assert!(s.contains("let a40 ") && !s.contains("let a1 "), "{s}");
        // PgDn past the end stops at the last line, and the wheel back up
        // moves at once
        for _ in 0..5 {
            app.key(KeyEvent::from(KeyCode::PageDown));
        }
        let end = app.panel_end.get();
        assert!(end > 0 && app.panel == Some((Panel::Branch, end)), "{end}");
        assert!(draw(&mut app).contains("let a60 "));
        app.handle(Ev::Scroll(-1));
        assert!(app.panel == Some((Panel::Branch, end - 3)));
    }

    #[test]
    fn copy_lists_the_latest_messages_and_their_pieces_and_enter_copies_one() {
        let mut app = app();
        let text = "Merged at 22786fe, see https://github.com/stoolap/collab/pull/12.\n```\ncargo test\n```";
        app.entry("bob", Some(0), Kind::Post { to_me: false }, format!("[finding] {text}"), String::new());
        let input = serde_json::to_string_pretty(&serde_json::json!({ "command": "cd x &&\ncargo test" })).unwrap();
        app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Bash cd x &&".into(), format!("{input}\n\n── result ──\nok"));
        app.submit("/copy");
        assert!(app.panel == Some((Panel::Copy, 0)));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
        let mut draw = |app: &mut App| {
            term.draw(|f| app.draw(f)).unwrap();
            buffer_text(term.backend().buffer(), false)
        };
        // newest first: the command whole in the preview; the post, then
        // what is in it under it
        let s = draw(&mut app);
        assert!(
            s.contains("  $ cd x &&") && !s.contains("$ $") && s.contains("◆ @bob: Merged at 22786fe") && s.contains("  · 22786fe") && s.contains("cargo test"),
            "{s}"
        );
        // a click picks a row (Fable #11)
        app.click(Position::new(4, s.lines().position(|l| l.contains("◆ @bob")).unwrap() as u16));
        assert_eq!(app.copy_pick, "0");
        // a short preview: PgDn does not scroll it past its last line (Fable #9)
        app.key(KeyEvent::from(KeyCode::PageDown));
        assert!(app.panel == Some((Panel::Copy, 0)));
        app.key(KeyEvent::from(KeyCode::Down));
        assert_eq!(app.copy_pick, "0.0");
        app.key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.copied.as_ref().map(|c| c.1.as_str()), Some("22786fe"));
        assert!(app.panel.is_none());
    }

    #[test]
    fn model_effort_and_rewind_with_no_choice_are_pickers() {
        let mut app = app();
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
        let mut draw = |app: &mut App| {
            term.draw(|f| app.draw(f)).unwrap();
            buffer_text(term.backend().buffer(), false)
        };
        // the models, on the one it runs on; ↑ and Enter switch it
        app.submit("/model @alice");
        assert!(app.panel == Some((Panel::Model(0), 4)));
        let s = draw(&mut app);
        assert!(s.contains("Model · @alice") && s.contains("✓ default   Claude Code's own · now") && s.contains("  haiku"), "{s}");
        app.key(KeyEvent::from(KeyCode::Up));
        app.key(KeyEvent::from(KeyCode::Up));
        app.key(KeyEvent::from(KeyCode::Enter));
        assert!(app.agents[0].model.as_deref() == Some("haiku") && app.panel.is_none());
        // the levels with a bar of their depth
        app.submit("/effort @alice");
        assert!(app.panel == Some((Panel::Effort(0), 5)));
        let s = draw(&mut app);
        assert!(s.contains("Effort · @alice") && s.contains("  max       ▮▮▮▮▮▮▮▮") && s.contains("  low       ▮ "), "{s}");
        app.key(KeyEvent::from(KeyCode::Up));
        app.key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.agents[0].effort.as_deref(), Some("max"));
        // the messages it was sent, newest first, the picked one whole
        for t in ["first ask", "second ask\nin two lines"] {
            app.agents[0].turns.push(agents::Turn { at: "12:00".into(), text: t.into(), seen: 0, uuid: String::new() });
        }
        app.submit("/rewind @alice");
        assert!(app.panel == Some((Panel::Rewind(0), 0)));
        let s = draw(&mut app);
        assert!(s.contains("Rewind @alice") && s.contains("12:00 second ask") && s.contains("in two lines"), "{s}");
        app.key(KeyEvent::from(KeyCode::Down));
        assert_eq!(app.rewind_pick, "0");
        assert!(draw(&mut app).contains("first ask"));
        app.key(KeyEvent::from(KeyCode::Esc));
        assert!(app.panel.is_none());
    }

    #[test]
    fn the_members_window_switches_a_members_model_and_effort() {
        let mut app = App::offline(&["alice", "bob"]);
        for n in 0..30 {
            app.entry("bob", Some(1), Kind::Text, format!("bob says {n}"), String::new());
        }
        app.key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
        // on the model it runs on
        assert!(app.panel == Some((Panel::Members, 4)));
        // as high as its lines, on a screen of its own: nothing of the
        // stream beside or under it, nor a click on it
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let s = buffer_text(term.backend().buffer(), false);
        let rows: Vec<&str> = s.lines().collect();
        let bottom = rows.iter().position(|l| l.contains("Esc closes")).unwrap();
        assert!(bottom == 12 && !s.contains("bob says"), "{s}");
        assert!(rows[bottom + 1..].iter().take(10).all(|l| l.trim().is_empty()), "{s}");
        assert!(
            app.hits.borrow().iter().all(|(r, m)| r.y < 2 || r.y > 20 || matches!(m, tsp::Msg::SetEffort(..) | tsp::Msg::Crew(_) | tsp::Msg::SetModel(..)))
        );
        // Tab the next member; ↑ and Enter switch its model, → its effort
        app.key(KeyEvent::from(KeyCode::Tab));
        assert_eq!(app.crew.as_deref(), Some("bob"));
        app.key(KeyEvent::from(KeyCode::Up));
        app.key(KeyEvent::from(KeyCode::Enter));
        assert_eq!((app.agents[1].model.as_deref(), app.agents[0].model.as_deref()), (Some("fable"), None));
        // effort runs low .. max, default: ← from default is max
        app.key(KeyEvent::from(KeyCode::Left));
        assert_eq!(app.agents[1].effort.as_deref(), Some("max"));
        // its bar full; a click on high's name sets high, its bar three fifths
        term.draw(|f| app.draw(f)).unwrap();
        let s = buffer_text(term.backend().buffer(), false);
        assert!(s.contains("Effort  max") && s.contains(&format!("│ {} ", "━".repeat(40))), "{s}");
        let high = app.hits.borrow().iter().find(|(_, m)| matches!(m, tsp::Msg::SetEffort(1, e) if e == "high")).map(|(r, _)| *r).unwrap();
        app.click(Position { x: high.x + 1, y: high.y + 1 });
        assert_eq!(app.agents[1].effort.as_deref(), Some("high"));
        term.draw(|f| app.draw(f)).unwrap();
        let s = buffer_text(term.backend().buffer(), false);
        assert!(s.contains(&format!("│ {}{} ", "━".repeat(24), "─".repeat(16))), "{s}");
        // back on alice, on her own model
        app.key(KeyEvent::from(KeyCode::BackTab));
        assert!(app.crew.as_deref() == Some("alice") && app.panel == Some((Panel::Members, 4)));
        // a click on bob in the rail picks him, on his model (Fable #11);
        // one on a model row switches him to it
        let at = |app: &mut App, term: &mut ratatui::Terminal<ratatui::backend::TestBackend>, text: &str| {
            term.draw(|f| app.draw(f)).unwrap();
            let s = buffer_text(term.backend().buffer(), false);
            let y = s.lines().position(|l| l.contains(text)).unwrap_or_else(|| panic!("{text:?}:\n{s}"));
            let x = s.lines().nth(y).unwrap().split(text).next().unwrap().chars().count();
            Position::new(x as u16, y as u16)
        };
        let bob = at(&mut app, &mut term, "@bob");
        app.click(bob);
        assert!(app.crew.as_deref() == Some("bob") && app.panel == Some((Panel::Members, 3)), "{:?}", app.crew);
        let opus = at(&mut app, &mut term, "opus ");
        app.click(opus);
        assert!(
            app.agents[1].model.as_deref() == Some("opus") && app.panel == Some((Panel::Members, MODELS.iter().position(|m| *m == "opus").unwrap() as u16))
        );
        app.key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
        assert!(app.panel.is_none());
        // the status line's Members click opens it on the model too: alice's
        // default, not the first row
        app.crew = Some("alice".into());
        app.on_msg(tsp::Msg::Members);
        assert!(app.panel == Some((Panel::Members, 4)));
    }

    #[test]
    fn a_click_on_a_member_in_the_status_line_peeks_and_open_opens_its_sheet() {
        let mut app = App::offline(&["alice", "bob"]);
        app.agents[1].status = Status::Working;
        app.agents[1].since = Some(Instant::now());
        app.agents[1].init = Some(agents::Init {
            model: "claude-opus-5-5".into(),
            version: "2.1".into(),
            mode: "auto".into(),
            servers: vec![("collab".into(), "connected".into()), ("docs".into(), "failed".into())],
        });
        for n in 0..30 {
            app.entry("bob", Some(1), Kind::Text, format!("bob says {n}"), String::new());
        }
        let call = app.entry("bob", Some(1), Kind::Tool(ToolState::Ok), "Bash cargo test".into(), String::new());
        app.entries[call].took = Some(Duration::from_secs(5));
        app.entry("alice", Some(0), Kind::Text, "alice says hi".into(), String::new());
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
        let mut draw = |app: &mut App| {
            term.draw(|f| app.draw(f)).unwrap();
            buffer_text(term.backend().buffer(), false)
        };
        // a click on what `label` says, on the first line that says it
        let click = |app: &mut App, s: &str, label: &str| {
            let (y, line) = s.lines().enumerate().find(|(_, l)| l.contains(label)).unwrap_or_else(|| panic!("no {label:?}:\n{s}"));
            let x = line[..line.find(label).unwrap()].chars().count() as u16;
            app.handle(Ev::Click(x + 1, y as u16));
        };
        let s = draw(&mut app);
        click(&mut app, &s, "bob");
        assert_eq!(app.peek.as_deref(), Some("bob"));
        // the peek: its state, buttons, facts and last calls timed
        let s = draw(&mut app);
        for said in ["@bob", " Open    Steer    Stop turn    × ", "1 tool call", "✓ Bash cargo test  5s"] {
            assert!(s.contains(said), "{said}\n{s}");
        }
        // Esc closes it, as a second click on the member does
        app.key(KeyEvent::from(KeyCode::Esc));
        assert!(app.peek.is_none());
        let s = draw(&mut app);
        click(&mut app, &s, "bob");
        let s = draw(&mut app);
        click(&mut app, &s, "bob");
        assert!(app.peek.is_none());
        let s = draw(&mut app);
        click(&mut app, &s, "bob");
        let s = draw(&mut app);
        click(&mut app, &s, " Open ");
        assert!(app.panel == Some((Panel::Member(1), 0)));
        // its row, its session, then its newest entries, none of alice's
        let s = draw(&mut app);
        for said in ["@bob", "spent $0.00", "claude-opus-5-5 · v2.1 · auto  collab  docs failed", "bob says 29"] {
            assert!(s.contains(said), "{said}\n{s}");
        }
        assert!(!s.contains("alice says hi") && !s.contains("bob says 0 "), "{s}");
        // ↑ goes back from the newest, ↓ forth again
        app.key(KeyEvent::from(KeyCode::PageUp));
        let s = draw(&mut app);
        assert!(s.contains("bob says 0") && !s.contains("bob says 29"), "{s}");
        app.key(KeyEvent::from(KeyCode::PageDown));
        assert!(draw(&mut app).contains("bob says 29"));
        // its thoughts in a row are one rail, as in the stream
        app.entry("bob", Some(1), Kind::Thinking, "the lexer first\nthen the parser".into(), String::new());
        app.entry("bob", Some(1), Kind::Thinking, "tests after".into(), String::new());
        let s = draw(&mut app);
        let at = s.lines().position(|l| l.contains("bob ∴ the lexer first ▸")).unwrap_or_else(|| panic!("{s}"));
        assert!(s.lines().nth(at + 1).is_some_and(|l| l.contains("   ∴ tests after") && !l.contains("bob")), "{s}");
        // a card's head opens it, as in the stream
        click(&mut app, &s, "Bash cargo test");
        assert!(app.opened.contains(&call), "{s}");
        app.key(KeyEvent::from(KeyCode::Esc));
        assert!(app.panel.is_none());
    }

    #[test]
    fn a_background_shell_and_subagent_are_in_the_status_line_to_peek_and_open() {
        let mut app = App::offline(&["alice", "bob"]);
        let out = std::env::temp_dir().join(format!("collab-shell-{}.out", std::process::id()));
        std::fs::write(&out, "building\nstep 2 of 3\n").unwrap();
        app.agents[0].jobs.push(agents::Job { id: "b1".into(), what: "cargo build".into(), since: Instant::now(), out: Some(out.clone()) });
        // a subagent sent to the background, with a step under it
        let sub = app.entry("bob", Some(1), Kind::Tool(ToolState::Running), "Agent Find the parser".into(), String::new());
        app.entries[sub].call = "t1".into();
        app.entries[sub].bg = Some("task1".into());
        app.tools.insert("t1".into(), sub);
        let step = app.entry("bob", Some(1), Kind::Text, "It is in tui.rs.".into(), String::new());
        app.entries[step].under = "t1".into();
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 24)).unwrap();
        let mut draw = |app: &mut App| {
            term.draw(|f| app.draw(f)).unwrap();
            buffer_text(term.backend().buffer(), false)
        };
        let click = |app: &mut App, s: &str, label: &str| {
            let (y, line) = s.lines().enumerate().find(|(_, l)| l.contains(label)).unwrap_or_else(|| panic!("no {label:?}:\n{s}"));
            let x = line[..line.find(label).unwrap()].chars().count() as u16;
            app.handle(Ev::Click(x + 1, y as u16));
        };
        let s = draw(&mut app);
        let status = s.lines().next().unwrap();
        assert!(status.contains("⚙ cargo build @alice 0s") && status.contains("⚙ Find the parser @bob 0s"), "{s}");
        // the shell's peek: its head, Stop, its last lines
        click(&mut app, &s, "cargo build");
        let s = draw(&mut app);
        assert!(s.contains("cargo build  @alice · b1") && s.contains(" Stop ") && s.contains("step 2 of 3"), "{s}");
        // the subagent's opens its steps
        click(&mut app, &s, "Find the parser");
        assert!(app.panel == Some((Panel::Steps, 0)));
        let s = draw(&mut app);
        assert!(s.contains("@bob · Find the parser") && s.contains("It is in tui.rs."), "{s}");
        let _ = std::fs::remove_file(out);
    }

    #[test]
    fn context_with_no_one_named_is_a_picker_with_the_picked_ones_table() {
        let mut app = App::offline(&["alice", "bob"]);
        app.submit("/context");
        assert!(app.panel == Some((Panel::Context, 0)) && app.context_pick == "alice");
        let rows = vec![("Messages".to_owned(), 30_000, 15.0), ("Free space".to_owned(), 150_000, 75.0)];
        app.usages.insert("bob".into(), Usage { model: "opus".into(), used: 50_000, window: 200_000, rows });
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
        let mut draw = |app: &mut App| {
            term.draw(|f| app.draw(f)).unwrap();
            buffer_text(term.backend().buffer(), false)
        };
        assert!(draw(&mut app).contains("@alice is not running: it has no context"));
        // ↓ the next member: one with a table kept is not asked again
        app.key(KeyEvent::from(KeyCode::Down));
        assert_eq!(app.context_pick, "bob");
        let s = draw(&mut app);
        assert!(s.contains("opus  50k of 200k tokens") && s.contains("Messages                  30k  15.0%  █") && s.contains("Free space"), "{s}");
        app.key(KeyEvent::from(KeyCode::Esc));
        assert!(app.panel.is_none());
    }

    #[test]
    fn a_panel_scrolls_no_further_than_its_last_line() {
        let mut app = app();
        // twelve tasks whose titles wrap: more than the screen holds
        for n in 1..=12 {
            app.hub.add_task(&format!("number {n} {}", "word ".repeat(40)), "semih", None, &[], i64::MAX, &mut String::new()).unwrap();
        }
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        let mut draw = |app: &mut App| {
            term.draw(|f| app.draw(f)).unwrap();
            buffer_text(term.backend().buffer(), false)
        };
        app.key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
        draw(&mut app);
        for _ in 0..100 {
            app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        }
        let end = app.panel.unwrap().1;
        assert!(end > 0 && end == app.panel_end.get(), "{end}");
        // the last task (the oldest: newest first) at the bottom, above its
        // blank line and the border, over the composer
        let text = draw(&mut app);
        let lines: Vec<&str> = text.lines().collect();
        let prompt = lines.iter().rposition(|l| l.starts_with('>')).unwrap();
        assert!(text.contains("○ 1 · number 1 ") && lines[prompt - 4].contains("word") && lines[prompt - 2].contains("└"), "{text}");
        app.key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
        assert_eq!(app.panel.unwrap().1, end);
        app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.panel.is_none());
    }

    #[test]
    fn a_pasted_path_is_sent_and_a_wrong_command_is_not() {
        let mut app = app();
        app.submit("/hlep");
        assert!(app.entries.last().is_some_and(|e| e.text.starts_with("unknown command /hlep")));
        let (tx, rx) = std::sync::mpsc::channel();
        app.hub.set_listener(tx);
        app.submit("/tmp/shots/Screenshot\\ 1.png bu ne?");
        assert!(rx.try_recv().is_ok_and(|p| p.body.starts_with("/tmp/shots/Screenshot")));
    }

    #[test]
    fn a_merge_compacts_a_context_past_100k_or_half_a_small_window() {
        // a 1M window: 100k, not 500k
        assert!(!compacts_after_merge(99_999, 1_000_000));
        assert!(compacts_after_merge(100_000, 1_000_000));
        assert!(compacts_after_merge(220_000, 1_000_000));
        // a window under 200k: its half
        assert!(!compacts_after_merge(59_999, 120_000) && compacts_after_merge(60_000, 120_000));
        // no window known yet: not
        assert!(!compacts_after_merge(300_000, 0));
    }

    #[test]
    fn a_dollar_line_runs_in_the_project_as_the_persons_own_card() {
        let mut app = app();
        let (posts, posted) = std::sync::mpsc::channel();
        app.hub.set_listener(posts);
        let (tx, rx) = std::sync::mpsc::channel();
        app.tx = Some(tx);
        app.submit("$ echo hi; echo oops >&2; exit 3");
        let ix = app.entries.len() - 1;
        let e = &app.entries[ix];
        assert!(e.kind == Kind::Tool(ToolState::Running));
        assert_eq!((e.who.as_str(), e.agent, e.text.as_str()), (app.opts.human.as_str(), None, "Bash echo hi; echo oops >&2; exit 3"));
        // no member is told
        assert!(posted.try_recv().is_err());
        // it ran in the project: its output in order, its exit code read
        let ev = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(
            matches!(&ev, Ev::Shell(_, false, t) if t == "Exit code 3\nhi\noops\n"),
            "{}",
            match &ev {
                Ev::Shell(_, _, t) => t.as_str(),
                _ => "",
            }
        );
        app.handle(ev);
        let e = &app.entries[ix];
        assert!(e.kind == Kind::Tool(ToolState::Failed) && e.text.ends_with("→ exit 3: oops"), "{}", e.text);
        // a test run is read as a member's is
        app.submit("$ printf 'test result: ok. 3 passed; 0 failed; 0 ignored'");
        let ev = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        app.handle(ev);
        assert!(app.entries.last().unwrap().tests.is_some());
        // the stream grown past its bound while one runs: its card moved
        // down with the rest, and one dropped is let go, nothing else touched
        while app.entries.len() < MAX_ENTRIES / 2 + 10 {
            app.info("x".into());
        }
        app.submit("$ echo late");
        let late = app.entries.len() - 1;
        let ev = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        while app.entries.len() < MAX_ENTRIES {
            app.info("x".into());
        }
        app.info("x".into());
        let moved = late - MAX_ENTRIES / 2;
        app.handle(ev);
        assert!(app.entries[moved].kind == Kind::Tool(ToolState::Ok) && app.entries[moved].text.starts_with("Bash echo late"));
        app.submit("$ echo gone");
        let ev = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        while !app.tools.is_empty() {
            app.info("x".into());
        }
        app.handle(ev);
        assert!(!app.entries.iter().any(|e| e.text.starts_with("Bash echo gone")));
        // /stop $ ends one that runs on, with what it started
        app.submit("$ sleep 30 & sleep 30");
        let ix = app.entries.len() - 1;
        app.submit("/stop $");
        let ev = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        app.handle(ev);
        let e = &app.entries[ix];
        assert!(e.kind == Kind::Tool(ToolState::Failed) && e.text.ends_with("→ stopped"), "{}", e.text);
        // and one whose card the stream dropped while it ran
        app.submit("$ sleep 30");
        while !app.tools.is_empty() {
            app.info("x".into());
        }
        app.submit("/stop $");
        let ev = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(&ev, Ev::Shell(_, false, _)));
        app.handle(ev);
        assert!(app.stopped.is_empty());
        app.submit("/stop $");
        assert!(app.entries.last().unwrap().text.starts_with("no command of yours runs"));
        // "$" alone is a message
        app.submit("$");
        assert!(posted.try_recv().is_ok_and(|p| p.body == "$"));
    }

    #[test]
    fn export_writes_the_stream_or_a_tasks_thread_as_markdown() {
        assert!(names_task("see Task 12, then", 12) && names_task("task://12", 12) && !names_task("task 123", 12) && !names_task("task 1", 12));
        assert!(!names_task("subtask 12", 12) && names_task("(task 12)", 12));
        let dir = tempfile::tempdir().unwrap();
        let mut app = app();
        app.paths = Paths::new(dir.path().into(), dir.path().join("unused.sock"));
        app.submit("/task Lexer");
        app.submit("/task Parser");
        app.submit("@alice task 1 needs numbers too, with npm_0123456789abcdefghij");
        app.submit("@bob how is task 2?");
        // the thread: task 1's notice by its column, the post by its words
        app.submit("/export 1");
        let said = app.entries.last().unwrap().text.clone();
        let path = said.strip_prefix("wrote 2 messages to ").unwrap_or_else(|| panic!("{said}"));
        let md = std::fs::read_to_string(path).unwrap();
        assert!(md.starts_with("# Task 1: Lexer\n") && md.contains("added task 1: Lexer") && md.contains("task 1 needs numbers"), "{md}");
        // no key in it
        assert!(md.contains("with npm_…[secret]") && !md.contains("0123456789abcdefghij"), "{md}");
        assert!(!md.contains("Parser") && !md.contains("task 2?"), "{md}");
        // alone, every message
        app.submit("/export");
        let said = app.entries.last().unwrap().text.clone();
        assert!(said.starts_with("wrote 4 messages to ") && said.contains(&format!("exports{}stream-", std::path::MAIN_SEPARATOR)), "{said}");
        app.submit("/export 9");
        assert_eq!(app.entries.last().unwrap().text, "there is no task 9");
    }

    #[test]
    fn a_wake_held_over_a_restart_goes_if_its_member_read_past_it() {
        let app = App::offline(&["alice", "bob"]);
        // bob read to message 10 while the restart waited; alice never joined
        app.hub.write(|s| s.join("bob").and_then(|(id, _)| s.set_seen(id, 10))).unwrap();
        let wake = |name: &str, about: i64| (name.to_owned(), about, format!("{name} {about}"));
        let mut told = vec![wake("bob", 7), wake("bob", 12), wake("bob", 0), wake("alice", 7)];
        app.unread_wakes(&mut told);
        let kept: Vec<&str> = told.iter().map(|t| t.2.as_str()).collect();
        assert_eq!(kept, ["bob 12", "bob 0", "alice 7"]);
    }

    #[test]
    fn after_a_restart_every_member_goes_on() {
        let mut app = App::offline(&["alice", "bob"]);
        let mut t = String::new();
        app.hub.add_task("parser", "semih", None, &[], i64::MAX, &mut t).unwrap();
        app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
        // what they are told is kept, as while a restart waits
        app.waiting = true;
        // a first start wakes only who holds something
        app.resume_held(None, &[]);
        let told: Vec<&str> = app.held.iter().map(|(n, ..)| n.as_str()).collect();
        assert_eq!(told, ["alice"]);
        // after a restart the rest go on too, when something was said
        app.hub.post("semih", "say", "hello").unwrap();
        app.held.clear();
        app.resume_held(Some("bob"), &[]);
        assert!(app.held[0].2.contains("task 1 is yours"), "{}", app.held[0].2);
        assert_eq!(app.held[1].0, "bob");
        assert!(app.held[1].2.starts_with("[collab] collab restarted (@bob asked for it)"), "{}", app.held[1].2);
        // each goes with its read, not a word asking for one
        assert!(app.agents.iter().all(|a| a.read_due) && !app.held.iter().any(|h| h.2.contains("Call `read`")));
        // one woken anyway for what it was told while the restart waited is not woken twice
        app.held.clear();
        app.resume_held(Some("bob"), &["bob"]);
        let told: Vec<&str> = app.held.iter().map(|(n, ..)| n.as_str()).collect();
        assert_eq!(told, ["alice"]);
    }

    #[test]
    fn after_a_restart_one_with_nothing_goes_toward_what_the_person_keeps() {
        let mut app = App::offline(&["alice"]);
        app.waiting = true;
        let said = |app: &App| app.held.iter().map(|(.., t)| t.clone()).collect::<String>();
        app.hub.post("semih", "say", "hello").unwrap();
        app.resume_held(Some(""), &[]);
        assert!(said(&app).contains("start what moves the project"), "{}", said(&app));
        // the person keeps a goal: the wake names it, and no work of its own
        let id = app.hub.post("semih", "say", "Goal: collab on Windows\nfirst the paths").unwrap();
        app.submit(&format!("/keep {id}"));
        app.held.clear();
        app.resume_held(Some(""), &[]);
        let s = said(&app);
        // a kept rule is no goal: the member then goes on as before
        assert!(s.contains(&format!("is a goal, open a task for its next step and invent no other work:\n- #{id}: Goal: collab on Windows\n\nWith no goal among them (a rule is not one), start what moves the project.")), "{s}");
        assert!(!s.contains("first the paths"), "{s}");
    }

    #[test]
    fn after_a_restart_as_many_go_on_as_there_is_work_for() {
        let mut app = App::offline(&["alice", "bob", "carol"]);
        app.waiting = true;
        let told = |app: &App| app.held.iter().map(|(n, ..)| n.clone()).collect::<Vec<_>>();
        // nothing open and nothing said: no one is woken for nothing
        app.resume_held(Some(""), &[]);
        assert!(told(&app).is_empty());
        // nothing open but something said: one goes on, to find the next work
        app.hub.post("semih", "say", "feedback").unwrap();
        app.resume_held(Some(""), &[]);
        assert_eq!(told(&app), ["alice"]);
        // two open tasks to take; the larger one is done through its part
        let mut t = String::new();
        app.hub.add_task("tern", "semih", None, &[], i64::MAX, &mut t).unwrap();
        app.hub.add_task("logo", "semih", Some(1), &[], i64::MAX, &mut t).unwrap();
        app.hub.add_task("fmt", "semih", None, &[], i64::MAX, &mut t).unwrap();
        app.held.clear();
        app.resume_held(Some(""), &[]);
        assert_eq!(told(&app), ["alice", "bob"]);
    }

    #[test]
    fn a_review_whose_check_runs_again_wakes_its_reviewer_by_the_pass() {
        let mut app = App::offline(&["alice", "bob"]);
        app.waiting = true;
        let mut t = String::new();
        app.hub.add_task("parser", "semih", None, &[], i64::MAX, &mut t).unwrap();
        app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
        app.hub.write(|s| s.done(1, "alice", Some("x"), Some("bob"), &mut t)).unwrap();
        app.resume_held(Some(""), &[]);
        assert!(app.held.iter().any(|(n, _, m)| n == "bob" && m.contains("you review task 1")), "{:?}", app.held);
        // its check cut short runs again: the pass wakes bob, not this too
        app.hub.check_start(1, "c0ffee");
        app.held.clear();
        app.resume_held(Some(""), &[]);
        assert!(!app.held.iter().any(|(n, ..)| n == "bob"), "{:?}", app.held);
    }

    #[test]
    fn the_person_opens_votes_on_and_closes_a_poll() {
        let mut app = app();
        app.hub.set_roster(vec!["alice".into()]);
        app.submit("/poll Sub-agents? | yes | no");
        let row: String = app.tasks_line().spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(row.contains(" poll 1 0/1  Sub-agents?"), "{row}");
        // the Ctrl+T panel lists it under the tasks
        app.key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
        let Ok(mut term) = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30));
        let Ok(_) = term.draw(|f| app.draw(f));
        let shown = buffer_text(term.backend().buffer(), false);
        assert!(shown.contains("poll 1  0/1 voted") && shown.contains("  Sub-agents?"), "{shown}");
        app.panel = None;
        app.submit("/vote 1 yes");
        assert!(app.entries.last().is_some_and(|e| e.text.contains("the why too")));
        app.submit("/vote 1 yes big searches");
        assert!(app.entries.last().is_some_and(|e| e.text.starts_with("voted on poll 1 (0 of 1 voters)")), "{}", app.entries.last().unwrap().text);
        app.submit("/poll close 1");
        let mut board = String::new();
        app.hub.board(&mut board).unwrap();
        assert!(!board.contains("poll 1"), "{board}");
        assert_eq!(app.entries.last().map(|e| e.text.as_str()), Some("closed poll 1"));
    }

    #[test]
    fn a_start_shows_the_posts_from_before_then_a_rule() {
        let mut app = App::offline(&["alice"]);
        let first = app.entries.len();
        // a first start: nothing before, no rule, so the intro is said
        assert!(!app.replay());
        assert_eq!(app.entries.len(), first);
        app.hub.post("semih", "say", "hello").unwrap();
        app.hub.post("alice", "question", "@semih tabs?").unwrap();
        app.hub.notice_to("ready", "@alice marked collab/alice ready to merge into master", None, About::default()).unwrap();
        app.hub.notice_to("leave", "@alice left", None, About::default()).unwrap();
        assert!(app.replay());
        let shown: Vec<(&str, &str)> = app.entries[first..].iter().map(|e| (e.text.as_str(), e.topic.as_str())).collect();
        assert_eq!(
            shown,
            [
                ("hello", ""),
                ("[question] @semih tabs?", ""),
                ("@alice marked collab/alice ready to merge into master", "ready"),
                ("collab started again", "restarted")
            ]
        );
        // as posted, a post to the person stands out; nothing is done again
        assert!(app.entries[first].kind == Kind::Mine && app.entries[first + 1].kind == (Kind::Post { to_me: true }));
        assert!(app.unread.is_empty());
        assert_eq!(app.entries[first].at.len(), 5);
    }

    #[test]
    fn a_restart_shows_the_stream_as_it_was_the_members_work_too() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::offline(&["alice"]);
        app.paths.data = dir.path().to_path_buf();
        app.info("collab for /r. Members: @alice.".into());
        let t = app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Edit a.rs".into(), "the call".into());
        app.entries[t].diff = vec![(Mark::Del, "old".into()), (Mark::Add, "new".into())];
        app.entries[t].took = Some(Duration::from_millis(1500));
        app.entry("alice", Some(0), Kind::Text, "done".into(), String::new());
        app.entry("alice", Some(0), Kind::Tool(ToolState::Running), "Bash cargo test".into(), String::new());
        app.entry("alice", Some(0), Kind::Ask(AskState::Pending), "Bash git push".into(), String::new());
        let n = app.entry(SYSTEM, None, Kind::Notice, "@alice claimed task 7: the lexer".into(), String::new());
        app.entries[n].topic = "claim".into();
        app.sent = vec!["hi\nall".into(), "/help".into()];
        app.keep().unwrap();
        // the next start: the stream as it was, nothing live, then the rule
        let mut next = App::offline(&["alice"]);
        next.paths.data = dir.path().to_path_buf();
        let first = next.entries.len();
        next.replay();
        // ↑ has what was sent before
        assert_eq!(next.sent, ["hi\nall", "/help"]);
        let shown: Vec<(&str, Option<usize>)> = next.entries[first..].iter().map(|e| (e.text.as_str(), e.agent)).collect();
        assert_eq!(
            shown,
            [
                ("Edit a.rs", Some(0)),
                ("done", Some(0)),
                ("Bash cargo test", Some(0)),
                ("Bash git push", Some(0)),
                ("@alice claimed task 7: the lexer", None),
                ("collab started again", None)
            ]
        );
        let kinds: Vec<Kind> = next.entries[first..].iter().map(|e| e.kind).collect();
        assert!(kinds == [Kind::Tool(ToolState::Ok), Kind::Text, Kind::Tool(ToolState::Failed), Kind::Ask(AskState::Withdrawn), Kind::Notice, Kind::Info]);
        let edit = &next.entries[first];
        assert_eq!((edit.diff.len(), edit.took, edit.detail.as_str()), (2, Some(Duration::from_millis(1500)), "the call"));
        assert_eq!(next.titles.get(&7).map(String::as_str), Some("the lexer"));
        // read once: a second start finds none and replays the posts
        assert!(!dir.path().join(STREAM_FILE).exists());
    }

    #[test]
    fn which_failures_collab_retries_and_when() {
        let min = |m: u64| Some(Duration::from_secs(m * 60));
        // a passing fault: 1, 5, 15 minutes, then the person's
        for e in ["API Error: 529 Overloaded", "API Error: 500 Internal server error", "API Error: Connection lost mid-response."] {
            assert_eq!([0, 1, 2, 3].map(|n| retry_after(e, n)), [min(1), min(5), min(15), None], "{e}");
        }
        assert_eq!(retry_after("API Error: The response stopped arriving.", 0), min(1));
        assert_eq!(retry_after("API Error: Can't reach the API server — check your internet or DNS (ENOTFOUND)", 0), min(1));
        // a usage limit: every 30 minutes for 6 hours
        for e in ["Claude AI usage limit reached|1733400000", "You've hit your limit · resets 3pm (Europe/Istanbul)", "API Error: 429 rate_limit_error"] {
            assert_eq!((retry_after(e, 0), retry_after(e, 11), retry_after(e, 12)), (min(30), min(30), None), "{e}");
        }
        // one a retry repeats
        for e in [
            "API Error: 400 Prompt is too long",
            "API Error: 401 authentication_error",
            "Invalid API key · Please run /login",
            "API Error: 400 Connection field is invalid",
        ] {
            assert_eq!(retry_after(e, 0), None, "{e}");
        }
    }

    #[test]
    fn a_restart_keeps_a_subagents_type() {
        use crate::agents::AgentEvent;
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::offline(&["alice"]);
        app.paths.data = dir.path().to_path_buf();
        let input = serde_json::json!({ "description": "Read a file", "subagent_type": "Explore", "prompt": "Read a.txt" });
        app.agent_event(0, AgentEvent::ToolUse { id: "t1".into(), name: "Agent".into(), input });
        app.agent_event(0, AgentEvent::ToolResult { id: "t1".into(), is_error: false, text: "It holds hello.".into() });
        app.agent_event(0, AgentEvent::ToolUse { id: "t2".into(), name: "Bash".into(), input: serde_json::json!({ "command": "ls" }) });
        app.keep().unwrap();
        let mut next = App::offline(&["alice"]);
        next.paths.data = dir.path().to_path_buf();
        next.replay();
        let sub = |text: &str| next.entries.iter().find(|e| e.text.starts_with(text)).unwrap().sub.clone();
        assert_eq!(sub("Agent Read a file"), Some(("Explore".to_owned(), String::new())));
        assert_eq!(sub("Bash ls"), None);
    }

    #[test]
    fn a_subagents_long_report_gives_way_to_what_it_was_sent_for() {
        use crate::agents::AgentEvent;
        let mut app = App::offline(&["alice"]);
        let input = serde_json::json!({ "description": "Find where the plan reads a key row", "subagent_type": "general-purpose", "prompt": "Look" });
        app.agent_event(0, AgentEvent::ToolUse { id: "t1".into(), name: "Agent".into(), input });
        let report = format!("The change is right: {}", "the key row is read once per output row ".repeat(4));
        app.agent_event(0, AgentEvent::ToolResult { id: "t1".into(), is_error: false, text: report });
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let s = buffer_text(term.backend().buffer(), false);
        let head = s.lines().find(|l| l.contains("Agent ")).unwrap();
        // the description whole, the report cut to the line with its …
        assert!(head.contains("Find where the plan reads a key row  general-purpose ·") && head.contains("…  ▸"), "{s}");
    }

    #[test]
    fn a_cleared_stream_stays_cleared_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::offline(&["alice"]);
        app.paths.data = dir.path().to_path_buf();
        app.info("hello".into());
        app.submit("/clear");
        app.keep().unwrap();
        // the next start: the welcome, not the posts from before the clear
        let mut next = App::offline(&["alice"]);
        next.paths.data = dir.path().to_path_buf();
        next.hub.post("semih", "say", "hello").unwrap();
        let first = next.entries.len();
        assert!(!next.replay());
        assert_eq!(next.entries.len(), first);
    }

    #[test]
    fn a_kept_post_loses_the_old_line_of_whom_it_reached() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::offline(&["alice"]);
        app.paths.data = dir.path().to_path_buf();
        let ix = app.entry("semih", None, Kind::Mine, "look\n→ next: this\n→ after their turn: @alice".into(), String::new());
        app.entries[ix].post = 1;
        app.keep().unwrap();
        // the next start shows it as written: the post's own "→" line stays
        let mut next = App::offline(&["alice"]);
        next.paths.data = dir.path().to_path_buf();
        assert!(next.restore());
        assert_eq!(next.entries.last().unwrap().text, "look\n→ next: this");
    }

    #[test]
    fn a_post_has_no_line_of_whom_it_reached_and_a_done_task_says_what_it_took() {
        let mut app = App::offline(&["alice", "bob"]);
        for a in &mut app.agents {
            a.status = Status::Working;
        }
        let post = |id, author: &str, kind: &str, body: &str, mentions: &[&str]| Posted {
            id,
            author: author.into(),
            kind: kind.into(),
            body: body.into(),
            mentions: mentions.iter().map(|m| m.to_string()).collect(),
            about: Default::default(),
        };
        // to a member at work it waits, as the dock's queue row says: no
        // line under it says so again
        app.posted(post(1, "semih", "say", "@alice look", &["alice"]));
        assert!(!app.entries.last().unwrap().text.contains('→') && !app.reached.contains(&1), "{}", app.entries.last().unwrap().text);
        // a member's post without a mention wakes no one, and says nothing
        app.posted(post(2, "bob", "finding", "noted", &[]));
        assert!(!app.entries.last().unwrap().text.contains('→'));
        app.posted(post(3, SYSTEM, "claim", "@alice claimed task 7: parser", &[]));
        app.agents[0].on_turn_end(1.25, 0);
        app.posted(post(4, SYSTEM, "done", "@alice finished task 7 (x); @bob reviews it", &[]));
        assert!(app.entries.last().unwrap().text.ends_with("\n· 0s · $1.25"), "{}", app.entries.last().unwrap().text);
        // the size of a change, from git's shortstat
        assert_eq!(shortstat(" 3 files changed, 184 insertions(+), 41 deletions(-)").as_deref(), Some("+184 −41"));
        assert_eq!(shortstat(" 1 file changed, 1 insertion(+)").as_deref(), Some("+1 −0"));
        assert_eq!(shortstat(""), None);
        // and the task keeps it, as its cost metric
        let mut kept = Vec::new();
        app.hub.metrics(&mut kept).unwrap();
        assert!(kept.iter().any(|m| m.task == 7 && m.name == "cost" && m.last == 1.25 && m.unit == "$"), "{}", kept.len());
        // claimed and done in one turn: its cost comes when the turn ends,
        // as Claude Code counts the turn's spend only then
        app.agents[0].status = Status::Working;
        app.posted(post(5, SYSTEM, "claim", "@alice claimed task 8: lexer", &[]));
        app.posted(post(6, SYSTEM, "done", "@alice finished task 8 (y); @bob reviews it", &[]));
        let ix = app.entries.len() - 1;
        assert!(app.entries[ix].text.ends_with("\n· 0s"), "{}", app.entries[ix].text);
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: 2.0, window: 0, error: String::new() });
        assert!(app.entries[ix].text.ends_with("\n· 0s · $0.75"), "{}", app.entries[ix].text);
        let mut kept = Vec::new();
        app.hub.metrics(&mut kept).unwrap();
        assert!(kept.iter().any(|m| m.task == 8 && m.name == "cost" && m.last == 0.75), "{}", kept.len());
        // the notice's member and task are its fields, where it has them
        let about = About::of("alice", Some(9), None);
        app.posted(Posted { about: about.clone(), ..post(7, SYSTEM, "claim", "a claim", &[]) });
        app.posted(Posted { about, ..post(8, SYSTEM, "done", "a done", &[]) });
        assert!(app.entries.last().unwrap().text.ends_with("\n· 0s · $0.00"), "{}", app.entries.last().unwrap().text);
    }

    #[test]
    fn a_branch_is_counted_ahead_and_behind() {
        let dir = tempfile::tempdir().unwrap();
        let git =
            |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(dir.path()).args(args).output().unwrap().status.success(), "{args:?}");
        let commit = |m: &str| git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", m]);
        git(&["init", "-q", "-b", "main"]);
        commit("base");
        git(&["branch", "collab/alice"]);
        commit("main moves on");
        git(&["checkout", "-q", "collab/alice"]);
        commit("one");
        commit("two");
        git(&["checkout", "-q", "main"]);
        let agents = vec![Agent::new("alice", dir.path().into(), None, None), Agent::new("bob", dir.path().into(), None, None)];
        let b = branches(dir.path(), &agents);
        assert_eq!(b.get("alice"), Some(&(2, 1)));
        assert!(!b.contains_key("bob"));
        assert_eq!(ahead_behind(2, 1), "2 ahead, 1 behind");
        assert_eq!(ahead_behind(0, 0), "even with the main checkout");
    }

    #[test]
    fn a_pasted_image_path_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let shot = dir.path().join("Screenshot at 20.35.png");
        std::fs::write(&shot, b"png").unwrap();
        let p = shot.display().to_string();
        assert_eq!(image_path(&format!("'{p}'")), Some(p.clone()));
        assert_eq!(image_path(&format!("{p}\n")), Some(p.clone()));
        assert_eq!(image_path(&p.replace(".png", ".txt")), None);
        assert_eq!(image_path("/no/such.png"), None);
        assert_eq!(image_path("look at this"), None);
        assert_eq!(attachments("a/b and /no/such.png"), "a/b and /no/such.png");
        let mut app = app();
        let (tx, rx) = std::sync::mpsc::channel();
        app.hub.set_listener(tx);
        // tern's attachment (a Mac terminal, a Unix path): the path in the
        // text, its spaces escaped; as tern sends it: the composer's whole
        // text, then Enter
        #[cfg(unix)]
        {
            let escaped = p.replace(' ', "\\ ");
            assert_eq!(attachments(&format!("{escaped} bu ne?")), format!("[image: {p} (open it with Read)] bu ne?"));
            app.input.set(format!("{escaped} bu ne?"));
            app.key(KeyEvent::from(KeyCode::Enter));
            assert!(rx.try_recv().is_ok_and(|m| m.body.starts_with(&format!("[image: {p} (open it with Read)]"))));
        }
        // pasted on the ratatui screen: wrapped once
        let plain = dir.path().join("a.png");
        std::fs::write(&plain, b"png").unwrap();
        app.handle(Ev::Paste(plain.display().to_string()));
        app.key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(rx.try_recv().map(|m| m.body).ok(), Some(format!("[image: {} (open it with Read)]", plain.display())));
        // a long text shows as a mark, the message has it whole
        let long = (1..=17).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
        app.input.insert_str("see ");
        app.handle(Ev::Paste(long.replace('\n', "\r\n")));
        app.handle(Ev::Paste("short".into()));
        assert_eq!(app.input.text(), "see [Pasted text #1 +17 lines]short");
        app.key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(rx.try_recv().map(|m| m.body).ok(), Some(format!("see {long}short")));
    }

    #[test]
    fn wraps_at_spaces_and_splits_long_words() {
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(wrap("a\n\nb", 10), ["a", "", "b"]);
        assert_eq!(wrap("çok güzel", 4), ["çok", "güze", "l"]);
    }

    #[test]
    fn context_share() {
        assert!(context_span(0, 200_000).is_none());
        assert_eq!(context_span(141_000, 0).unwrap().0, "141K");
        let (t, st) = context_span(82_000, 200_000).unwrap();
        assert_eq!((t.as_str(), st.fg), ("41%", Some(Color::DarkGray)));
        assert_eq!(context_span(150_000, 200_000).unwrap().1.fg, Some(Color::Yellow));
        assert_eq!(context_span(190_000, 200_000).unwrap().1.fg, Some(Color::Red));
    }

    #[test]
    fn the_status_line_has_each_member_short_and_the_panel_the_rest() {
        let mut app = app();
        for name in ["bob", "carol"] {
            app.agents.push(Agent::new(name, std::env::temp_dir(), None, None));
        }
        for (a, ctx) in app.agents.iter_mut().zip([82_000, 150_000, 0]) {
            a.status = Status::Working;
            a.since = Some(std::time::Instant::now() - Duration::from_secs(130));
            a.doing = Some("Bash cargo test --release --all-targets 2>&1 | tail".into());
            (a.context, a.window) = (ctx, 200_000);
        }
        let text: String = app.status_line(Rect::default()).spans.iter().map(|s| s.content.as_ref()).collect();
        // the dot and the name, the context only once it fills up: what
        // each does and for how long is the dock's spinner row (poll 21)
        assert_eq!(text, "⠋ alice   ⠋ bob context 75%   ⠋ carol   $0.00 · Ctrl+O members".replace('⠋', &text[..3]), "{text}");
        // too narrow: the context goes first, then the members are cut; the
        // spend and the key stay whole at the right
        let narrow = |w| -> String { app.status_line(Rect::new(0, 0, w, 1)).spans.iter().map(|s| s.content.as_ref()).collect() };
        assert_eq!(narrow(55), "⠋ alice   ⠋ bob   ⠋ carol   $0.00 · Ctrl+O members".replace('⠋', &text[..3]));
        app.hits.borrow_mut().clear();
        assert_eq!(narrow(39), "⠋ alice   ⠋ b…   $0.00 · Ctrl+O members".replace('⠋', &text[..3]));
        // a click on bob's "b…" peeks at him; carol, cut away, has none
        let peeks: Vec<String> =
            app.hits.borrow().iter().filter(|(_, m)| matches!(m, tsp::Msg::Peek(_))).map(|(r, m)| format!("{}+{} {m:?}", r.x, r.width)).collect();
        assert!(peeks.len() == 2 && peeks[1].starts_with("10+4 ") && peeks[1].contains("bob"), "{peeks:?}");
        // one stopped says so: no other row does
        app.agents[2].status = Status::Exited;
        let text: String = app.status_line(Rect::default()).spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.contains("○ carol stopped   $"), "{text}");
        // Ctrl+O shows the one picked in full, beside its models and
        // efforts; Ctrl+T switches to the tasks, Esc closes
        app.key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
        let Ok(mut term) = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 30));
        let Ok(_) = term.draw(|f| app.draw(f));
        let shown = buffer_text(term.backend().buffer(), false);
        for want in [
            "Members · @alice runs on Claude Code's default at default effort",
            "alice  Bash cargo test --release --all-targets 2>&1 | tail  for 2m",
            "context 41% (82K of 200K tokens) · spent $0.00",
            "✓ default  Claude Code's own",
            "Effort  default · Claude Code's own",
            "│ ──────────────────────────────────────── ",
            "│ low     medium  high    xhigh   max     default │",
        ] {
            assert!(shown.contains(want), "{want:?} missing:\n{shown}");
        }
        // narrower, a fact a line, each under the name, not wrapped to the edge
        let Ok(mut term) = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30));
        let Ok(_) = term.draw(|f| app.draw(f));
        let shown = buffer_text(term.backend().buffer(), false);
        for want in ["│   context 41% ", "│     (82K of 200K tokens) ", "│   spent $0.00 "] {
            assert!(shown.contains(want), "{want:?} missing:\n{shown}");
        }
        app.key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
        assert!(app.panel == Some((Panel::Tasks, 0)));
        app.key(KeyEvent::from(KeyCode::Esc));
        assert!(app.panel.is_none());
    }

    #[test]
    fn the_rule_above_the_message_says_who_it_goes_to() {
        let mut app = app();
        app.agents.push(Agent::new("bob", std::env::temp_dir(), None, None));
        let to = |app: &mut App, t: &str| {
            app.input = Prompt::default();
            app.input.insert_str(t);
            app.recipients()
        };
        assert_eq!(to(&mut app, "hello").as_deref(), Some("→ everyone"));
        assert_eq!(to(&mut app, "@bob look, cc @alice").as_deref(), Some("→ @bob @alice"));
        assert_eq!(to(&mut app, "@all hi").as_deref(), Some("→ everyone"));
        assert_eq!(to(&mut app, "!@bob stop").as_deref(), Some("interrupts @bob"));
        assert_eq!(to(&mut app, "!no names").as_deref(), Some("→ everyone"));
        assert_eq!(to(&mut app, "@zed hi").as_deref(), Some("→ no one: no member is named @zed"));
        assert_eq!(to(&mut app, "/merge @bob"), None);
    }

    #[test]
    fn tern_hears_what_collab_waits_on() {
        let mut b = String::new();
        for (s, want) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("@semih ü", "QHNlbWloIMO8")] {
            b.clear();
            base64(s, &mut b);
            assert_eq!(b, want);
        }
        let mut app = app();
        let (mut out, mut msg) = (String::new(), String::new());
        app.program_status(&mut out, &mut msg);
        assert_eq!(out, "\x1b]7501;state=idle:app=collab\x1b\\");
        app.agents[0].since = Some(std::time::Instant::now());
        app.program_status(&mut out, &mut msg);
        assert_eq!(msg, "@alice working");
        assert!(out.starts_with("\x1b]7501;state=working:app=collab:msg="), "{out:?}");
        app.unread.push(0);
        app.program_status(&mut out, &mut msg);
        assert_eq!(msg, "1 message for you");
        assert!(out.starts_with("\x1b]7501;state=blocked:kind=question:"), "{out:?}");
    }

    #[test]
    fn a_branch_marked_ready_is_merged_at_once() {
        let dir = std::env::temp_dir().join(format!("collab-automerge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let git = |args: &[&str]| {
            let o = std::process::Command::new("git").arg("-C").arg(&dir).args(args).output().unwrap();
            assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
            String::from_utf8_lossy(&o.stdout).trim().to_owned()
        };
        let commit = |msg: &str| git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", msg]);
        git(&["init", "-q", "-b", "main"]);
        commit("base");
        git(&["checkout", "-q", "-b", "collab/alice"]);
        commit("alice's work");
        let marked = git(&["rev-parse", "HEAD"]);
        commit("after the mark");
        git(&["checkout", "-q", "main"]);
        // main as pushed: its origin is at base
        git(&["remote", "add", "origin", "."]);
        git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        git(&["branch", "-q", "--set-upstream-to=origin/main"]);
        let mut app = app();
        app.paths = Paths::new(dir.clone(), dir.join("unused.sock"));
        // alice's finished task, and what the group spent on the way
        // two: the later one is the last done, though its commit sorts first
        app.hub.add_task("parser", "alice", None, &[], i64::MAX, &mut String::new()).unwrap();
        app.hub.add_task("lexer", "alice", None, &[], i64::MAX, &mut String::new()).unwrap();
        app.hub
            .write(|s| {
                for (id, commit) in [(1, "fffffff"), (2, "aaaaaaa")] {
                    s.claim(id, "alice", &mut String::new())?;
                    s.done(id, "alice", None, None, &mut String::new())?;
                    s.set_done_at(id, commit)?;
                }
                stoolap::Result::Ok(())
            })
            .unwrap();
        app.agents[0].on_turn_end(0.75, 0);
        app.hub.set_ready("alice", &marked);
        let body = "@alice marked collab/alice ready to merge into main: 1 commit(s), at x".to_owned();
        app.posted(Posted { id: 1, author: SYSTEM.into(), kind: "ready".into(), body, mentions: Vec::new(), about: Default::default() });
        // the commit marked, not the one after it
        assert_eq!(git(&["rev-parse", "HEAD"]), marked);
        assert!(app.hub.ready().is_empty());
        // the merged task keeps the group's spend since the last merge
        let mut kept = Vec::new();
        app.hub.metrics(&mut kept).unwrap();
        assert!(kept.iter().any(|m| m.task == 2 && m.name == "group cost" && m.last == 0.75), "{}", kept.len());
        // the merge notice says whose branch, which task and at what commit
        let mut rows = Vec::new();
        app.hub.read(|s| s.recent(1, &mut rows)).unwrap();
        assert_eq!(rows[0].about, About { sha: Some(marked.clone()), ..About::of("alice", Some(2), Some("merge.ok")) });
        // and how far main is ahead of its origin, for the push (semih #5169)
        assert!(rows[0].body.ends_with("; main is 1 commit ahead of origin/main"), "{}", rows[0].body);
        // a merge git refuses (a file of the main checkout's in the way):
        // the mark is cleared and alice hears why
        git(&["checkout", "-q", "collab/alice"]);
        std::fs::write(dir.join("f"), "alice's").unwrap();
        git(&["add", "f"]);
        commit("alice's file");
        let marked = git(&["rev-parse", "HEAD"]);
        git(&["checkout", "-q", "main"]);
        std::fs::write(dir.join("f"), "the person's").unwrap();
        app.hub.set_ready("alice", &marked);
        // its member from the notice's actor, not its text
        let (body, about) = ("a branch marked ready".to_owned(), About::of("alice", None, None));
        app.posted(Posted { id: 2, author: SYSTEM.into(), kind: "ready".into(), body, mentions: Vec::new(), about });
        assert_ne!(git(&["rev-parse", "HEAD"]), marked);
        assert!(app.hub.ready().is_empty());
        let mut last = Vec::new();
        app.hub.read(|s| s.messages_before(i64::MAX, 1, &mut last)).unwrap();
        let m = last.pop().unwrap();
        assert!(m.kind == "merge" && m.body.starts_with("@alice collab/alice was not merged") && m.body.contains("git merge"), "{}", m.body);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn restart_waits_for_a_good_build() {
        // no build to make (tests have no sender): restarts at once
        let mut first = app();
        first.submit("/restart");
        assert!(first.restart && first.quit);
        // a failed build leaves collab running and shows why
        let mut app = app();
        app.building = true;
        app.handle(Ev::Built(Err("error[E0425]: cannot find value `x`".into())));
        assert!(!app.building && !app.quit && !app.restart);
        let e = app.entries.last().unwrap();
        assert!(e.kind == Kind::Error && e.detail.contains("E0425"), "{}", e.text);
        // a good one restarts
        app.building = true;
        app.handle(Ev::Built(Ok(())));
        assert!(app.restart && app.quit);
    }

    #[test]
    fn a_hint_drops_its_last_parts_whole_on_a_narrow_window() {
        // Fable #12: not cut mid-word, nor run into its border's corner
        assert_eq!(hint(" a · bb · cc ", 20), " a · bb · cc ");
        assert_eq!(hint(" a · bb · cc ", 12), " a · bb ");
        assert_eq!(hint(" one ", 3), " one ");
        let text = screen("members", 60, 24, false).unwrap();
        let rows: Vec<&str> = text.lines().filter(|l| l.contains('┐') || l.contains('┘')).collect();
        assert!(rows.len() == 2 && rows.iter().all(|l| l.trim_end().ends_with("─┐") || l.trim_end().ends_with("─┘")), "{text}");
        assert!(text.contains("└ Tab member · ↑↓ model · Enter switches it ─"), "{text}");
        let text = screen("tape", 60, 24, false).unwrap();
        assert!(text.contains("┌ Work Tape · a member's name opens its stream ─"), "{text}");
    }

    #[test]
    fn a_scene_draws_the_screen_without_running_anyone() {
        // tall enough for the stream's cards over the ask's
        let text = screen("group", 110, 36, false).unwrap();
        for want in [
            "@claude asks you · @alice Bash cargo test --release",
            "Ctrl+O members",
            // tern's tool cards: the edit's line in its head, its lines
            // numbered; the failure's exit a chip, its last lines under it
            "Edit src/tui.rs:3  +1 −1",
            "    3 -     let h = rows.len().clamp(3, 10);",
            " exit 101 ",
            "error[E0425]: cannot find value `rows` in this scope",
            "@claude asks",
            "messages · 1 new",
            "─ ✉ messages · 1 new ─ → @bob ─",
            "■ Stop all",
        ] {
            assert!(text.contains(want), "{want:?} missing:\n{text}");
        }
        assert!(!text.contains("could not reach"), "a member was started:\n{text}");
        assert_eq!(text.lines().count(), 36);
        assert!(text.lines().all(|l| !l.ends_with(' ')));
        // the queue's row over the list: the person's post waits for the busy members
        // the / list: LIST_ROWS of it and how many more, the stream keeping its room
        let text = screen("commands", 110, 34, false).unwrap();
        assert!(text.contains("› /task title") && !text.contains("/restart") && text.contains("of 2") && text.contains("↑↓ for the rest"), "{text}");
        // 10 rows leave the composer none under its rule: no panic (task 644)
        for w in [40, 80, 120] {
            screen("commands", w, 10, false).unwrap();
        }
        // on a short terminal the ask keeps its keys and the list its
        // "N of M" (Fable #3)
        let text = screen("commands", 60, 16, false).unwrap();
        assert!(text.contains("3. Deny") && text.contains("Ctrl+N denies") && text.contains("› /task title") && text.contains("1 of "), "{text}");
        let text = screen("group", 80, 11, false).unwrap();
        assert!(text.contains("@claude asks") && text.contains("❯ 1. Allow") && text.contains("Ctrl+N denies"), "{text}");
        // scrolled with the pick; a click takes the row it is on
        let mut app = App::offline(&["alice"]);
        app.input.insert_str("/");
        app.pick = 10;
        let fourth = app.list()[3].0.split(' ').next().unwrap().to_owned();
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 34)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let text = buffer_text(term.backend().buffer(), false);
        let (top, _) = text.lines().enumerate().find(|(_, l)| l.starts_with("  /") || l.starts_with("› /")).unwrap_or_else(|| panic!("{text}"));
        assert!(text.lines().nth(top + LIST_ROWS - 1).is_some_and(|l| l.starts_with("› /")), "{text}");
        // ↑ moves the pick up in the window, which stays
        app.pick = 9;
        term.draw(|f| app.draw(f)).unwrap();
        let text = buffer_text(term.backend().buffer(), false);
        assert!(text.lines().nth(top).is_some_and(|l| l.starts_with(&format!("  {fourth}"))), "{text}");
        assert!(text.lines().nth(top + LIST_ROWS - 2).is_some_and(|l| l.starts_with("› /")), "{text}");
        // the longest name keeps two spaces before its description; a long one ends in … on its row
        let mut narrow = ratatui::Terminal::new(ratatui::backend::TestBackend::new(70, 34)).unwrap();
        app.pick = 5;
        narrow.draw(|f| app.draw(f)).unwrap();
        let text = buffer_text(narrow.backend().buffer(), false);
        let row = text.lines().find(|l| l.contains("/review 3 ok note")).unwrap_or_else(|| panic!("{text}"));
        assert!(row.contains("/review 3 ok note  approve") && row.ends_with('…') && row.chars().count() <= 70, "{text}");
        app.pick = 9;
        app.handle(Ev::Click(4, top as u16));
        assert!(app.input.text().starts_with(&fourth), "{} {fourth}", app.input.text());
        // on a short terminal no row's Pick hit is over the message line
        app.input.set("/".into());
        let mut short = ratatui::Terminal::new(ratatui::backend::TestBackend::new(70, 9)).unwrap();
        short.draw(|f| app.draw(f)).unwrap();
        let text = buffer_text(short.backend().buffer(), false);
        let input = text.lines().position(|l| l.starts_with("> /")).unwrap_or_else(|| panic!("{text}")) as u16;
        assert!(app.hits.borrow().iter().all(|(r, m)| !matches!(m, tsp::Msg::Pick(_)) || r.y < input), "{text}");
        assert!(screen("nope", 110, 26, false).is_err());
        // in color, styles become ANSI escapes
        assert_eq!(sgr(Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)), "\x1b[1;33m");
        assert_eq!(sgr(Style::default().fg(Color::Black).bg(Color::Gray)), "\x1b[30;47m");
        assert!(screen("group", 110, 26, true).unwrap().contains("\x1b[1;33m"));
        // the tasks members hold are not on the dock; Ctrl+T shows them
        let text = screen("group", 110, 26, false).unwrap();
        assert!(!text.contains("Composer: a rule") && !text.contains(" Tasks "), "{text}");
        let text = screen("tasks", 100, 30, false).unwrap();
        // tern's checklist: a task with parts a phase, its parts counted
        assert!(text.contains("task 2 · @claude→@alice · Task panel: the board row is a short summary;"), "{text}");
        assert!(text.contains("0/1 done") && text.contains("  ○ 3 · Docs: the panel"), "{text}");
        // the rest under "other tasks", who holds each under it
        assert!(
            text.contains("other tasks  0/1 done") && text.contains("  ◐ 1 · Composer: a rule above the message line") && text.contains("      @bob"),
            "{text}"
        );
        // open tasks alone make no row
        let app = App::offline(&["claude"]);
        let mut title = String::new();
        for (t, parent) in [("Task panel", None), ("Docs: the panel", Some(1))] {
            app.hub.add_task(t, "claude", parent, &[], i64::MAX, &mut title).unwrap();
        }
        assert!(app.tasks_line().spans.is_empty());
    }

    #[test]
    fn a_pull_request_a_member_opens_is_said_to_be_its() {
        // on GitHub each is the person's: collab says whose
        let mut app = App::offline(&["alice"]);
        let bash = |id: &str, cmd: &str| AgentEvent::ToolUse { id: id.into(), name: "Bash".into(), input: serde_json::json!({ "command": cmd }) };
        let out = |id: &str, is_error: bool, text: &str| AgentEvent::ToolResult { id: id.into(), is_error, text: text.into() };
        app.agent_event(0, bash("1", "git push -u origin ne-ranges && gh pr create --title \"Read two ranges\" --body \"…\""));
        app.agent_event(0, out("1", false, "Creating pull request for ne-ranges into main\n\nhttps://github.com/stoolap/stoolap/pull/1356\n"));
        // nor a failed one, a listing or an address in another command's output
        app.agent_event(0, bash("2", "gh pr create --title x"));
        app.agent_event(0, out("2", true, "https://github.com/stoolap/stoolap/pull/1357"));
        app.agent_event(0, bash("3", "gh pr list"));
        app.agent_event(0, out("3", false, "https://github.com/stoolap/stoolap/pull/1300"));
        let mut said = Vec::new();
        app.hub.write(|s| s.recent(10, &mut said)).unwrap();
        let prs: Vec<(&str, &str)> = said.iter().filter(|p| p.kind == "pr").map(|p| (p.author.as_str(), p.body.as_str())).collect();
        assert_eq!(prs, [(SYSTEM, "@alice opened PR #1356: https://github.com/stoolap/stoolap/pull/1356")]);
        assert_eq!(pr_url("see https://github.com/o/r/pull/12/files"), None);
    }

    #[test]
    fn the_empty_composer_offers_what_a_member_thinks_comes_next() {
        let mut app = App::offline(&["alice", "bob"]);
        let tab = KeyEvent::from(KeyCode::Tab);
        // collab's own word to a member is not the person's
        app.agent_event(0, AgentEvent::Suggestion("[collab] #9 @bob wrote to you".into()));
        assert!(app.ghosts.is_empty());
        app.agent_event(1, AgentEvent::Suggestion("check the plan".into()));
        app.agent_event(1, AgentEvent::Suggestion("run the tests again".into()));
        // a member's latest only
        assert_eq!(app.ghosts, ["@bob run the tests again"]);
        // shown dim on the empty message line
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        assert!(buffer_text(term.backend().buffer(), false).contains("> @bob run the tests again  ⇥"));
        // Tab takes it; written over, it is not taken
        app.key(tab);
        assert_eq!(app.input.text(), "@bob run the tests again");
        assert!(app.ghosts.is_empty());
        app.input.clear();
        app.agent_event(0, AgentEvent::Suggestion("look at the lexer".into()));
        app.input.set("@bob x".into());
        app.key(tab);
        assert_eq!(app.input.text(), "@bob x");
        // a message to another member leaves alice's
        app.key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.ghosts, ["@alice look at the lexer"]);
        // its member's next turn makes it past, not another's
        app.agent_event(1, AgentEvent::Suggestion("merge it".into()));
        app.agents[0].status = Status::Working;
        app.agents[1].status = Status::Working;
        app.tell(1, 0, "[collab] go on".into());
        assert_eq!(app.ghosts, ["@alice look at the lexer"]);
        app.tell(0, 0, "[collab] go on".into());
        assert!(app.ghosts.is_empty());
    }

    #[test]
    fn a_wake_to_a_member_started_for_it_waits_for_its_server() {
        let mut app = App::offline(&["alice"]);
        // started for a wake, its server not yet joined: the next waits too
        app.agents[0].status = Status::Idle;
        app.agents[0].joining = true;
        app.tell(0, 7, "[collab] #7 @bob wrote to you:\nlook\n\nCall `read` first".into());
        assert_eq!(app.agents[0].queue.len(), 1);
        // joined: they go, and a second word of it changes nothing
        app.joined(0);
        assert!(!app.agents[0].joining && app.agents[0].queue.is_empty());
        app.joined(0);
        assert!(app.agents[0].queue.is_empty());
    }

    #[test]
    fn keep_marks_a_message_a_standing_decision_and_again_takes_it_back() {
        let mut app = App::offline(&["alice"]);
        let id = app.hub.post("semih", "say", "no sed").unwrap();
        app.submit("/keep x");
        assert!(app.entries.last().is_some_and(|e| e.text.contains("the message's number")));
        app.submit(&format!("/keep #{id}"));
        app.submit(&format!("/keep {id}"));
        app.submit("/keep 999");
        assert!(app.entries.last().is_some_and(|e| e.text == "no message #999"));
        let mut said = Vec::new();
        app.hub.write(|s| s.recent(10, &mut said)).unwrap();
        let keeps: Vec<&str> = said.iter().filter(|p| p.kind == "keep").map(|p| p.body.as_str()).collect();
        assert_eq!(
            keeps,
            [
                format!("@semih keeps #{id} as a standing decision: every member's brief carries it from its next start"),
                format!("@semih no longer keeps #{id} as a standing decision")
            ]
        );
    }

    #[test]
    fn the_first_screen_is_a_welcome_in_the_middle_until_something_is_said() {
        // as tern's: collab in big letters, the version, the members, a tip, not the intro
        let word: Vec<String> = big_name().iter().map(|l| l.to_string()).collect();
        assert_eq!(word.len(), 4);
        assert!(word.iter().all(|r| r.chars().count() == 23 && r.chars().all(|c| " █▀▄".contains(c))), "{word:#?}");
        let text = screen("welcome", 100, 24, false).unwrap();
        assert!(!text.contains("collab for /r"), "{text}");
        let row = |want: &str| text.lines().position(|l| l.trim() == want).unwrap_or_else(|| panic!("{want:?} missing:\n{text}"));
        let (name, members) = (row(word[0].trim()), row("@claude  @alice  @bob"));
        assert!((1..4).all(|n| text.lines().nth(name + n).map(str::trim) == Some(word[n].trim())), "{text}");
        assert_eq!(row(&format!("v{}", env!("CARGO_PKG_VERSION"))), name + 4);
        assert_eq!(row("a message wakes everyone, @name only that member · /help"), members + 1);
        // in the middle: down from the top, in from the left
        let line = text.lines().nth(name).unwrap();
        assert!(name > 4 && line.len() - line.trim_start().len() > 40, "{text}");
        // the bloom above it, its dots discs in half blocks, with room for it; none without
        let mark: Vec<String> = logo(usize::MAX).iter().map(|l| l.to_string()).collect();
        assert!(mark.len() == 13 && mark.iter().all(|r| r.chars().count() == 25), "{mark:#?}");
        assert!(mark.concat().chars().all(|c| " █▀▄".contains(c)), "{mark:#?}");
        let tall = screen("welcome", 100, 36, false).unwrap();
        let at = tall.lines().position(|l| l.trim() == mark[0].trim()).unwrap_or_else(|| panic!("no logo:\n{tall}"));
        assert_eq!(tall.lines().nth(at + mark.len() + 1).map(str::trim), Some(word[0].trim()));
        let short = screen("welcome", 100, 20, false).unwrap();
        assert!(!short.contains(mark[0].trim()) && short.contains(word[3].trim()), "{short}");
        // any other line ends it, as /help's answer
        let mut app = App::offline(&["alice"]);
        app.info("collab for /r. Members: @alice.".into());
        assert!(app.stream_lines(20, 100).iter().any(|l| l.to_string() == word[3]));
        app.info("/help: the commands".into());
        let lines: Vec<String> = app.stream_lines(20, 100).iter().map(|l| l.to_string()).collect();
        assert!(!lines.contains(&word[3]) && lines.iter().any(|l| l.contains("/help: the commands")), "{lines:?}");
    }

    #[test]
    fn the_logo_blooms_from_the_centre_out_and_the_spinner_goes_round() {
        // a dot's colour its own: as many colours as dots shown
        let dots = |n| {
            let spans = logo(n).into_iter().flat_map(|l| l.spans);
            spans.flat_map(|s| [s.style.fg, s.style.bg]).flatten().collect::<std::collections::HashSet<_>>().len()
        };
        // one dot at first, all 29 by about a second, the same rows all along
        assert_eq!((dots(logo_shown(0)), dots(logo_shown(500)), dots(logo_shown(1000))), (1, 15, 29));
        assert_eq!(logo(1).len(), logo(29).len());
        // the centre's pale, the edge's deeper
        let fg = |n: usize| logo(n).into_iter().flat_map(|l| l.spans).find(|s| s.content != " ").and_then(|s| s.style.fg);
        assert_eq!(fg(1), Some(Color::Rgb(0x9d, 0xe4, 0xff)));
        let mut app = App::offline(&["alice"]);
        app.info("collab for /r. Members: @alice.".into());
        assert_eq!(app.blooming(), Some(1));
        app.entries[0].since -= Duration::from_secs(2);
        assert_eq!(app.blooming(), None);
        // the spinner: the bloom on a disc of dots, lit from the centre out
        // and out again in that order, round in 1.6s and never empty; two
        // cells wide in the dock (12 dots), one beside a member (8)
        let lit = |s: &String| s.chars().map(|c| (c as u32 - 0x2800).count_ones()).sum::<u32>();
        for (wide, all) in [(true, 12), (false, 8)] {
            let frames: Vec<String> = (0..16).map(|n| spin(n * 100, wide)).collect();
            let counts: Vec<u32> = frames.iter().map(lit).collect();
            assert!(frames.iter().all(|f| f.chars().count() == if wide { 2 } else { 1 }), "{frames:?}");
            // one dot first, all of them at the full bloom, then fewer, never none
            assert_eq!(lit(&spin(40, wide)), 1, "{frames:?}");
            assert_eq!(counts.iter().max(), Some(&all), "{frames:?}");
            assert!(counts.iter().all(|&n| n > 0) && counts[1] < counts[5] && counts[12] < all, "{counts:?}");
            assert_eq!(spin(0, wide), spin(1600, wide));
        }
        // the first dot is at the disc's centre, not its edge
        assert!(["⠐⠀", "⠠⠀", "⠀⠂", "⠀⠄"].contains(&spin(40, true).as_str()), "{}", spin(40, true));
    }

    #[test]
    fn a_members_restart_waits_for_every_turn_to_end() {
        let mut app = App::offline(&["alice", "bob"]);
        let ask = |id| Posted {
            id,
            author: SYSTEM.into(),
            kind: "restart".into(),
            body: "@bob asks collab to restart: 41 is in".into(),
            mentions: Vec::new(),
            about: Default::default(),
        };
        app.agents[0].status = Status::Working;
        app.agents[1].status = Status::Working;
        // nothing to build here (no sender): it waits at once
        app.posted(ask(1));
        assert!(app.waiting && app.asked.as_deref() == Some("bob"));
        app.restart_if_idle();
        assert!(!app.quit);
        // bob's turn ends; alice still works
        app.agents[1].status = Status::Idle;
        app.restart_if_idle();
        assert!(!app.quit);
        app.agents[0].status = Status::Asking;
        app.restart_if_idle();
        assert!(!app.quit);
        app.agents[0].status = Status::Idle;
        app.restart_if_idle();
        assert!(app.restart && app.quit);

        // a build: a good one waits for the turns, a failed one goes back
        let mut app = App::offline(&["alice", "bob"]);
        app.asked = Some("bob".into());
        app.building = true;
        app.agents[1].status = Status::Working;
        app.handle(Ev::Built(Ok(())));
        assert!(app.waiting && !app.quit);
        let mut app = App::offline(&["alice", "bob"]);
        app.asked = Some("bob".into());
        app.building = true;
        app.handle(Ev::Built(Err("error[E0425]".into())));
        assert!(app.asked.is_none() && !app.waiting && !app.quit);
        assert!(app.entries.last().is_some_and(|e| e.kind == Kind::Error));
        // the person's /restart over bob's waiting one, failing: nothing waits on, what was held goes
        let mut fails = App::offline(&["alice", "bob"]);
        fails.agents[0].status = Status::Working;
        fails.posted(ask(1));
        fails.posted(Posted { id: 2, author: "semih".into(), kind: "say".into(), body: "hello".into(), mentions: Vec::new(), about: Default::default() });
        assert!(fails.waiting && fails.held.len() == 1);
        fails.asked = None;
        fails.building = true;
        fails.handle(Ev::Built(Err("error[E0425]".into())));
        assert!(!fails.waiting && fails.waited.is_none() && fails.held.is_empty() && !fails.hub.restarting());
        // its notice to bob, coming back, is no new ask: no build again
        let mut last = Vec::new();
        app.hub.read(|s| s.messages_before(i64::MAX, 1, &mut last)).unwrap();
        let crate::store::Msg { id, body, .. } = last.pop().expect("the failure's notice");
        assert!(body.starts_with("@bob the build for your restart failed"), "{body}");
        app.posted(Posted { id, author: SYSTEM.into(), kind: "restart".into(), body, mentions: vec!["bob".into()], about: Default::default() });
        assert!(app.asked.is_none() && !app.building && !app.waiting);
        // a second ask while one is under way changes nothing
        let mut app = App::offline(&["alice", "bob"]);
        app.agents[0].status = Status::Working;
        app.posted(ask(1));
        app.posted(Posted { body: "@alice asks collab to restart: again".into(), ..ask(2) });
        assert_eq!(app.asked.as_deref(), Some("bob"));
        // with its fields, the step says an ask, not the text
        let mut app = App::offline(&["alice", "bob"]);
        app.agents[0].status = Status::Working;
        app.posted(Posted { about: About::of("bob", None, Some("restart.failed")), ..ask(1) });
        assert!(app.asked.is_none());
        app.posted(Posted { body: "a restart".into(), about: About::of("alice", None, Some("restart.ask")), ..ask(2) });
        assert_eq!(app.asked.as_deref(), Some("alice"));
    }

    #[test]
    fn a_wake_reads_for_the_member_idle_now_busy_at_its_turn_end() {
        let mut app = App::offline(&["alice", "bob"]);
        app.hub.join("alice");
        app.hub.join("bob");
        let say = |app: &mut App, body: &str, to: &str| {
            let id = app.hub.post("semih", "say", body).unwrap();
            app.posted(Posted { id, author: "semih".into(), kind: "say".into(), body: body.into(), mentions: vec![to.into()], about: Default::default() });
            id
        };
        // idle alice: her wake goes now, with her read, which marks it read
        app.agents[0].status = Status::Idle;
        let id = say(&mut app, "@alice look", "alice");
        assert_eq!(app.hub.seen("alice"), id);
        // working bob: queued, and read for him when his turn ends
        app.agents[1].status = Status::Working;
        let id = say(&mut app, "@bob look", "bob");
        assert!(app.hub.seen("bob") < id && app.agents[1].queue.len() == 1);
        app.agent_event(1, AgentEvent::TurnEnd { is_error: false, cost: 0.0, window: 0, error: String::new() });
        assert_eq!(app.hub.seen("bob"), id);
    }

    #[test]
    fn a_waiting_restart_holds_new_turns_and_says_what_it_waits_for() {
        let mut app = App::offline(&["alice", "bob"]);
        app.agents[0].status = Status::Working;
        app.agents[1].status = Status::Idle;
        app.waiting = true;
        // the person writes to everyone: idle bob is not woken, it is held
        app.posted(Posted { id: 7, author: "semih".into(), kind: "say".into(), body: "hello".into(), mentions: Vec::new(), about: Default::default() });
        assert_eq!(app.held.iter().map(|(n, id, _)| (n.as_str(), *id)).collect::<Vec<_>>(), [("bob", 7)]);
        assert!(app.agents[1].status == Status::Idle);
        assert!(!app.entries.iter().any(|e| e.text.contains("could not reach")));
        // alice, working, queues it; when her turn ends it is held too, not sent
        assert_eq!(app.agents[0].queue.len(), 1);
        // the composer's rule says it, at its right, before Stop all; and
        // whom a message goes to at its left
        let row = |app: &App| {
            let Ok(mut term) = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20));
            let Ok(_) = term.draw(|f| app.draw(f));
            buffer_text(term.backend().buffer(), false).lines().last().unwrap_or_default().to_owned()
        };
        assert!(row(&app).ends_with(" ⟳ Restart waits for @alice ─ ■ Stop all"), "{}", row(&app));
        app.input.insert_str("@bob hi");
        assert!(row(&app).starts_with("─ ✉ messages ─ → @bob ─"), "{}", row(&app));
        app.input = Prompt::default();
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: 0.0, window: 0, error: String::new() });
        assert!(app.agents[0].queue.is_empty());
        assert_eq!(app.held.len(), 2);
        app.restart_if_idle();
        assert!(app.restart && app.quit);
    }

    #[test]
    fn a_restart_held_too_long_by_a_turn_gives_up() {
        let mut app = App::offline(&["alice", "bob"]);
        app.agents[0].status = Status::Asking;
        app.agents[1].status = Status::Idle;
        app.waiting = true;
        app.asked = Some("bob".into());
        app.posted(Posted { id: 7, author: "semih".into(), kind: "say".into(), body: "hello".into(), mentions: Vec::new(), about: Default::default() });
        assert_eq!(app.held.len(), 1);
        // alice asks the person, who is away: the restart waits on
        app.restart_if_idle();
        assert!(app.waiting && app.waited.is_some() && !app.quit);
        // past RESTART_WAIT it gives up: no restart, what it held goes, and
        // bob, who asked, is told
        app.waited = Some(Instant::now() - RESTART_WAIT - Duration::from_secs(1));
        app.restart_if_idle();
        assert!(!app.waiting && app.waited.is_none() && app.asked.is_none() && !app.restart && !app.quit);
        assert!(app.held.is_empty());
        let mut last = Vec::new();
        app.hub.read(|s| s.messages_before(i64::MAX, 1, &mut last)).unwrap();
        assert!(last[0].kind == "restart" && last[0].body.starts_with("@bob your restart waited 10m"), "{}", last[0].body);
    }
}
