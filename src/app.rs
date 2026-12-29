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

//! The shared application session and screen tree.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, Write as _};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::agents::{self, Agent, Options, Status};
use crate::harness;
use crate::platform::paths::Paths;
use crate::platform::proc::exit_without_waiting;
use crate::runtime::hub::{self, About, Hub, Posted, Role, SYSTEM, cut, elapsed, for_each_mention, valid_name};
use crate::runtime::member::{self as member_types, AgentEvent, RecordedPatch, permissions, sign_in::Provider};
use crate::runtime::{server, wake, worktree};
use crate::store::{self, HeldKind, Paid, Refusal};
use crate::text::{md, secrets};
pub(crate) use auto_effort::{AUTO_HINT, effort_on, effort_said};
use help::COMMANDS;
pub(crate) use key::{KeyCode, KeyEvent, KeyModifiers};
use prompt::Prompt;

pub(crate) mod activity;
pub(crate) mod askpass;
mod asks;
mod auto_effort;
pub(crate) mod browser_link;
pub(crate) mod ci;
pub(crate) mod claude_sessions;
pub(crate) mod close_screen;
pub(crate) mod commands;
pub(crate) mod context;
mod context_usage;
pub(crate) mod decision;
mod delivery;
pub(crate) mod diags;
mod entry;
pub(crate) mod events;
pub(crate) mod gitdiff;
pub(crate) mod help;
pub(crate) mod history;
mod idle;
pub(crate) mod job_output;
pub(crate) mod key;
mod keys;
pub(crate) mod live_runs;
pub(crate) mod matches;
pub(crate) mod member_command;
mod members;
pub(crate) mod model_picker;
mod models;
mod news;
pub mod nocommit;
pub(crate) mod other_endpoints;
pub(crate) mod preview;
mod program_resume;
pub(crate) mod project_check;
pub mod prompt;
pub(crate) mod question;
mod quick;
mod recap;
pub(crate) mod refs;
pub(crate) mod screen_data;
pub(crate) mod session;
pub(crate) mod setup;
mod shell_result;
pub(crate) mod signin;
mod skill_commands;
pub(crate) mod spend;
pub(crate) mod startup;
mod stopped_jobs;
mod suggestions;
mod task_context;
mod task_parts;
pub(crate) mod testrun;
mod tool_moves;
pub(crate) mod trust;
pub(crate) mod tsp;
mod undo;
#[cfg(all(any(target_os = "linux", target_os = "macos"), not(feature = "embedded-web")))]
mod web_package;

pub(crate) use crate::platform::paths::{NAME_FILE, TITLE_FILE};
pub(crate) use crate::text::base64;
use context::*;
pub(crate) use context_usage::*;
pub use context_usage::{Usage, usage};
pub(crate) use entry::*;
pub(crate) use members::PersonalShellResult;
pub(crate) use models::*;
pub(crate) use preview::staged;
pub use program_resume::ResumeToken;
pub(crate) use screen_data::*;
pub use session::{
    BrowserOptions, Control, FailedMember, FileEvent, FirstCommitMissing, Instance, InstanceScreen, Outcome, Prepared, ProjectStatus, SetupDecision,
    StatusEvent, TrustReview, UnreadMessage, WaitKind, Waiting,
};
use spend::*;
use startup::*;
pub(crate) use suggestions::*;
use task_parts::*;
pub use tsp::WebScreenInbox;

#[cfg(test)]
use crate::tui::render::meter;
#[cfg(test)]
use crate::tui::{TerminalApp, buffer_text, render};

#[cfg(test)]
#[path = "tui/tests.rs"]
mod tests;

/// A panel over the stream.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Panel {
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
    /// The Claude Code sessions a new member can go on with (/spawn NAME
    /// --resume); they are in `App::session_pick`.
    Sessions,
    /// Terminal target for a command that needs a member.
    MemberCommand,
    /// A plan post line by line, to note and answer (tern only: Review on
    /// its card); which and its notes are in `App::plan`.
    Plan,
}

pub(crate) enum Ev {
    Key(KeyEvent),
    KeyReadFailed(io::Error),
    Paste(String),
    /// A left click in the terminal, at its column and row.
    #[cfg(test)]
    Click(u16, u16),
    Mouse(Pointer),
    TerminalResize,
    /// The mouse wheel: -1 up, 1 down.
    Scroll(isize),
    Redraw,
    Post(Posted),
    Agent(usize, AgentEvent),
    Forwarded(String, crate::runtime::forward::Card),
    EffortClaimed(hub::Claimed),
    Quick(hub::QuickCall),
    QuickReady(Option<hub::QuickTask>, Option<String>, Arc<AtomicBool>),
    Report(hub::ReportWake),
    IdleTasks(u64),
    /// /restart's build ended: its error output if it failed.
    Built(Result<(), String>),
    /// /logout's sign-out ended: what came of it, or why it failed.
    SignedOut(Provider, Result<String, String>),
    /// The kept sign-in changed on disk, as another session or the CLI
    /// signed in or out: `watch_sign_in` saw it.
    SignChanged,
    ExternalModels(Arc<AtomicBool>, Result<Vec<String>, model_picker::ExternalError>),
    /// What gh read of a pull request: its url, and its title and state
    /// unless gh failed.
    Pr(String, Option<(String, String)>),
    BranchRead(Option<BranchLog>),
    BranchPreview(String, Result<Vec<DiffFile>, String>),
    InboxSearch(u64, Result<Option<history::inbox::search::Answer>, String>),
    TaskSearch(u64, tsp::web_tasks::search::Answer),
    TaskWaitChanged(i64, Result<Result<bool, String>, String>),
    /// The repository's pull requests and issues gh listed, for `#`.
    Refs(Vec<refs::GhRef>),
    /// The Claude Code sessions of the project's folder, read for the
    /// `App::session_pick` that has this stop flag.
    Sessions(Arc<AtomicBool>, io::Result<claude_sessions::Read>),
    /// What gh read of the CI run a member's shell waits on: the row's ref,
    /// its gh arguments and `ci::answer`, None when gh failed.
    Run(String, Vec<String>, Option<(Vec<ci::Job>, bool)>),
    /// The members' long runs changed, or the time came to look at them:
    /// then true (`App::update_runs`).
    Runs(bool),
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
    CodexLimits(Arc<AtomicBool>, Option<String>, Option<Vec<member_types::Limit>>),
    CodexMissing,
    AntigravityQuota(spend::AntigravityUsage),
    /// The person's `$ command` ended: its card's id in `tools`, whether it
    /// succeeded, and its output as a member's Bash call gives it.
    Shell(String, bool, String),
    /// A program of the person's `$ command` asks for a password; the command.
    Askpass(crate::runtime::askpass::Question, String),
    /// A program asks on the group's socket for its Web state or a code.
    Pairing(crate::runtime::pairing::Ask),
    /// A member's failed turn is due to be retried: its name, and which
    /// try this is, so a turn that went on meanwhile is not retried.
    Retry(String, u32),
    /// A member's prompt cache, last read or written at this instant, is
    /// about to end: its name.
    Idle(String, Instant),
    /// A member started for a wake: its collab server joined, or waiting
    /// for it gave up.
    Joined(usize, Instant),
    /// The Git reads before a task's new conversation ended: the text of its
    /// earlier tasks, or None when the worktree changed after the claim.
    TaskContextReady(usize, Arc<AtomicBool>, Option<String>),
    /// What the 15 s git read found: `stale`, the members' branches, the
    /// tasks in review.
    Git(Option<&'static str>, HashMap<String, (u32, u32)>, Vec<tsp::TaskReview>),
    /// What the merge worker tells: a merge runs long, or one ended.
    Merge(server::MergeNews),
    /// The desktop stopped the project: close as /quit does.
    Stop,
}

#[derive(Clone, Copy)]
pub(crate) struct Pointer {
    pub(crate) phase: PointerPhase,
    pub(crate) column: u16,
    pub(crate) row: u16,
    pub(crate) modifiers: u8,
}

#[derive(Clone, Copy)]
pub(crate) enum PointerPhase {
    Down,
    Drag,
    Up,
    Scroll(isize),
}

const TASK_FOLLOWS_USAGE: &str = "/task follows 7 title adds a task that continues task 7, open or closed.";

/// /task's `rest` read as `follows N title`: the task it follows and what
/// comes after it. No number after the word: `rest` is a title as any.
fn followed(rest: &str) -> Result<(Option<i64>, &str), &'static str> {
    let Some(after) = rest.strip_prefix("follows ").map(str::trim_start) else { return Ok((None, rest)) };
    let (number, title) = after.split_once(' ').unwrap_or((after, ""));
    match number.parse() {
        Ok(_) if title.trim_start().is_empty() => Err(TASK_FOLLOWS_USAGE),
        Ok(id) => Ok((Some(id), title.trim_start())),
        Err(_) => Ok((None, rest)),
    }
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

impl App {
    /// The newest plan in entry `i`'s conversation, to review from My
    /// messages.
    pub(crate) fn plan_in(&self, i: usize) -> Option<usize> {
        self.thread(i).into_iter().rev().find(|&j| is_plan(&self.entries[j]))
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Filter {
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
pub(crate) struct DiffNote {
    pub(crate) task: i64,
    commit: String,
    pub(crate) path: String,
    pub(crate) row: usize,
    at: String,
    pub(crate) text: String,
}

/// A recent commit. The author is "@x" when a merge names the member.
pub(crate) struct Commit {
    full: String,
    pub(crate) short: String,
    pub(crate) who: String,
    pub(crate) when: String,
    pub(crate) subject: String,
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

pub(crate) struct App {
    pub(crate) hub: Arc<Hub>,
    pub(crate) paths: Paths,
    pub(crate) opts: Options,
    pub(crate) agents: Vec<Agent>,
    member_palette: HashMap<String, u8>,
    pub(crate) entries: Vec<Entry>,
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
    /// The thread that waits for each of them, and its command line.
    shell_workers: HashMap<u32, (thread::JoinHandle<bool>, String)>,
    /// The newest personal shell entry in this session. Never restored.
    latest_shell: Option<usize>,
    /// Who sees its result, once it ended and was kept for them.
    shell_seen: Option<&'static str>,
    /// The questions for a password their programs ask.
    askpass: askpass::State,
    pub(crate) commands: commands::State,
    /// Permission requests waiting for an answer, oldest first.
    pub(crate) asks: VecDeque<usize>,
    /// Writes each card shown and its answer to the asks table.
    ask_log: asks::Log,
    pub(crate) sign_in: Option<signin::Group>,
    in_tern: bool,
    /// `collab web serve` with no terminal: only its page can ask.
    unattended: bool,
    pub(crate) light: bool,
    pub(crate) other_endpoints: Option<other_endpoints::Window>,
    /// Per member, in its current turn: whether it posted, and its last text.
    turns: Vec<(bool, Option<usize>)>,
    /// Per member, its last tool call while nothing else came from it.
    runs: Vec<Option<usize>>,
    /// Per member, the text entry it is writing, grown by each delta.
    live: Vec<Option<usize>>,
    live_masks: Vec<secrets::Stream>,
    thoughts: Vec<events::LiveThought>,
    pub(crate) input: Prompt,
    pub(crate) terminal_hint: Option<&'static str>,
    /// The selected entry (an index into `entries`); none follows the end.
    pub(crate) sel: Option<usize>,
    /// The entry open in the detail view, and its scroll.
    pub(crate) detail: Option<(usize, u16)>,
    /// The panel open over the stream (Ctrl+T tasks, Ctrl+O members), and its scroll.
    pub(crate) panel: Option<(Panel, u16)>,
    /// The member whose counters are open in Spend.
    pub(crate) spend_detail: Option<usize>,
    pub(crate) spend: spend::State,
    /// The member picked in tern's Members window, by name (none: the
    /// first): its model and effort are the window's to switch.
    pub(crate) crew: Option<String>,
    /// tern's Work Tape is open (the tray's Tape button).
    pub(crate) tape: bool,
    /// The member whose closer look shows in tern's tray (a click on its card).
    pub(crate) peek: Option<String>,
    /// How far the open panel scrolls, as last drawn: its wrapped lines
    /// past its height.
    pub(crate) panel_end: std::cell::Cell<u16>,
    /// Changes when history moves entry indexes.
    pub(crate) entry_revision: u64,
    pub(crate) navigation: Navigation,
    /// How many rows the wheel has lifted the stream above that entry's
    /// end; kept under the stream's top where drawn.
    pub(crate) lift: std::cell::Cell<usize>,
    /// The item picked with ↑↓ in the / or @ list above the message line.
    pub(crate) pick: usize,
    pub(crate) filter: Filter,
    pub(crate) quit: bool,
    pub(crate) close_screen: close_screen::State,
    pub(crate) restart: bool,
    /// Images and long texts pasted into the message line: the mark shown
    /// there, what it stands for in the message sent.
    pasted: Vec<(String, String)>,
    /// The steps ⌘Z and Ctrl+Z take back in the message line.
    drafts: undo::Drafts,
    /// What the person sent, oldest first, for ↑ and ↓ in tern's composer.
    sent: Vec<String>,
    /// While Ctrl+R searches `sent`: the draft Esc gives back.
    pub(crate) searching: Option<String>,
    /// Where /restart's build reports back; none in tests.
    tx: Option<Sender<Ev>>,
    /// /restart's build is running.
    pub(crate) building: bool,
    /// Each member's branch against the main checkout's: commits ahead,
    /// behind. Refreshed with `stale`.
    pub(crate) branches: HashMap<String, (u32, u32)>,
    /// The main checkout's branch, as tern's composer shows it.
    pub(crate) head: String,
    /// collab's mark as the blob tern holds it, for the first screen (tern only).
    pub(crate) surface: tsp::State,
    /// The tasks in review, for Approve and Send back on tern's done
    /// notices: the task, its commit, what it changes. Refreshed with `stale`.
    reviews: Vec<tsp::TaskReview>,
    /// The change the Diff panel shows: the task in review (none for a
    /// commit), its head, each file's path, patch and "+3 −1", the file
    /// picked. Read from git once, when it opens.
    pub(crate) diff: Option<(Option<i64>, String, Vec<DiffFile>, usize)>,
    /// The person's notes on lines of a task's diff, for its next /review
    /// (as findings when sent back, nits when approved).
    pub(crate) notes: Vec<DiffNote>,
    /// While a note is written on a line of the Diff panel: the line's row
    /// in its file's patch, and the composer's draft it put aside. In the
    /// Plan panel the row is the plan's.
    pub(crate) noting: Option<(usize, String)>,
    /// The plan post the Plan panel shows (its entry), and the person's
    /// notes on its rows (`plan_rows`), for one answer to its author.
    pub(crate) plan: Option<(usize, Vec<(usize, String)>)>,
    /// What the Branch panel shows: the main checkout's last commits (hash,
    /// author, when as unix seconds, subject), each member's count of files
    /// not committed and its head: the main checkout's branch and state.
    /// Read from git once, when it opens.
    pub(crate) log: Option<BranchLog>,
    /// The Branch picker's picked row ("m:ann", "c:abc1234", "p:12"), whose
    /// change or summary its preview shows.
    pub(crate) branch_pick: String,
    pub(crate) review: tsp::Review,
    /// The /copy picker's picked row, whose text its preview shows.
    pub(crate) copy_pick: String,
    /// Each member's last /context reply read, the Context picker's, and
    /// the member it shows.
    pub(crate) usages: HashMap<String, Usage>,
    pub(crate) context_pick: String,
    pub(crate) member_command: Option<member_command::Pick>,
    /// Each Claude member's MCP calls a restart cut, (call, full name),
    /// while the word about them is not yet sent to it.
    mcp_cut: HashMap<String, Vec<(String, String)>>,
    /// The merges into the main checkout, off the screen's thread; none in
    /// tests, which merge at once.
    merges: Option<server::Merges>,
    pub(crate) events: events::State,
    /// The account's usage limits, as the last call of any member left
    /// them: the Spend sheet's.
    limits: Vec<member_types::Limit>,
    /// What the group spent on each of the last DAYS days, by date, the
    /// last the day it was read: the Spend sheet's, read at the start and
    /// as each turn ends.
    pub(crate) days: Vec<(chrono::NaiveDate, f64)>,
    /// The /rewind picker's picked row: a turn's index.
    rewind_pick: String,
    /// The /rewind picker asks to confirm: the message it
    /// goes back to before, and the member's message count it said
    /// would go. A rewind takes only that; a changed count asks again.
    pub(crate) rewind_ask: Option<(usize, usize)>,
    /// What the Sessions picker shows.
    pub(crate) session_pick: Option<claude_sessions::Pick>,
    /// The Agent call whose subagent's steps the Steps sheet shows.
    pub(crate) steps: String,
    /// The CI runs members' background shells wait on, by the shell's ref
    /// ("alice/b1"): each job's state as gh last read it, None until read.
    pub(crate) watched: HashMap<String, Option<Vec<ci::Job>>>,
    pub(crate) live_runs: live_runs::LiveRuns,
    job_reader: Option<mpsc::Sender<job_output::Request>>,
    job_readouts: HashMap<String, Option<job_output::Readout>>,
    completed_jobs: HashMap<String, job_output::Completed>,
    /// The jobs a restart stopped, by owner, until the owner read them.
    stopped_jobs: Vec<(String, Vec<String>)>,
    /// The post My messages shows whole (tern only), else its list.
    pub(crate) reading: Option<usize>,
    /// One next-message suggestion per member, in receipt order. The
    /// empty composer offers the newest, and Tab takes it.
    pub(crate) ghosts: Vec<Suggestion>,
    /// Each task's title, from its notice of being added or claimed: a
    /// done's rail line names it.
    pub(crate) titles: HashMap<i64, String>,
    /// The notices a later one answered: their rail dot is pending no
    /// more (`delivery::State::waits`).
    pub(crate) settled: HashSet<i64>,
    /// Polls whose card over the composer the person closed: their seg
    /// on the composer's rule brings one back.
    put_off: HashSet<i64>,
    /// The poll over the composer and the option its ❯ is on.
    pub(crate) poll_at: (i64, usize),
    /// Pending user questions. Refresh on a question event, never on a frame.
    pub(crate) questions: Vec<store::questions::PendingQuestion>,
    pub(crate) question_drafts: question::State,
    pub(crate) delivery: delivery::State,
    pub(crate) checked: Option<std::time::Instant>,
    /// What the last group check said of the rules file: why it cannot be
    /// read, else the lines it ignores; said again only when it changes.
    rules_said: Result<Vec<String>, String>,
    /// A /clear's notice waits for the branches: false till a git read
    /// that starts after it runs, true while that one runs.
    clear_reads: Option<bool>,
    /// Posts that mention the user and that the user has not looked at yet,
    /// oldest first: Ctrl+G goes to the first.
    pub(crate) unread: Vec<usize>,
    /// The tool calls the person opened in tern: past the last few, a call
    /// carries its output only once opened.
    pub(crate) opened: Vec<usize>,
    /// tern draws the screen, not the terminal.
    pub(crate) tern: bool,
    /// Sets the terminal's title; none with no terminal.
    pub(crate) terminal_title: Option<fn(&str)>,
    /// The member whose `restart` is under way: a failed build goes back
    /// to it.
    pub(crate) asked: Option<String>,
    /// A member's restart waits for every member's turn to end.
    pub(crate) waiting: bool,
    /// Messages for members held while a restart waits, so that no new
    /// turn starts: member, the message it is about, the text. They are
    /// delivered after the restart.
    pub(crate) held: Vec<(String, i64, String)>,
    /// The person's /pause: no member is sent anything new until /resume;
    /// what comes meanwhile waits in `held`, as at a waiting restart.
    pub(crate) paused: bool,
    /// The person signed out of codex (`signed_out` of Provider): OpenAI
    /// members do nothing, and what comes for them waits in `held`, until
    /// they sign in again, here or outside.
    signed_out: bool,
    /// The kept sign-in as last read (None: not read yet): when it changed
    /// and its size, whether the person signed out in it, and whether it
    /// lets an OpenAI member run (`ready` of Provider).
    sign_stamp: (Option<Option<(std::time::SystemTime, u64)>>, bool, bool),
    pub(crate) picker: model_picker::State,
    /// A sign-out under way stops when collab quits.
    logout_stop: Arc<AtomicBool>,
    pub(crate) project_check: project_check::State,
    /// tern's checklist of the board, kept with the board it was made from:
    /// it reads the parts done since, which only a new board changes.
    pub(crate) phases: std::cell::RefCell<(String, Option<serde_json::Value>)>,
    /// The root tasks with delegated plan approval, kept with the board they
    /// were read with: a closed root changes the board; a grant or revoke,
    /// only the person's (`change_plan_delegation`), clears the board kept.
    delegated: std::cell::RefCell<(String, Vec<i64>)>,
    /// The repository's pull requests and issues for `#`, read by gh in the
    /// background when `#` is typed.
    pub(crate) gh_refs: std::cell::RefCell<refs::Cache>,
    preview: preview::State,
    recap: recap::State,
    idle: idle::State,
    news: news::News,
    pub(crate) event_workers: EventWorkers,
    /// A desktop project's stop, files and status; none in the CLI.
    project_control: Option<Control>,
    /// What the desktop project's status keeps between event batches.
    status_feed: session::StatusFeed,
}

#[derive(Default)]
pub(crate) struct Navigation {
    /// How far an entry's open box scrolls.
    pub(crate) detail_end: std::cell::Cell<u16>,
    /// First visible Work Tape lane and number of lanes that fit.
    pub(crate) tape_top: std::cell::Cell<(usize, usize)>,
    /// Poll and draft reason for its None of these row.
    pub(crate) poll_why: Option<(i64, String)>,
    /// Permission request serial and selected answer.
    pub(crate) ask_at: (u64, usize),
    /// The permission ask's text, where the terminal could not show it whole.
    pub(crate) ask_text: std::cell::Cell<AskText>,
}

/// A permission ask's text as the terminal last drew it.
#[derive(Clone, Copy, Default)]
pub(crate) struct AskText {
    /// The request's serial.
    pub(crate) ask: u64,
    /// The first row shown, and the last one that can be first: 0 where
    /// the text fits.
    pub(crate) top: usize,
    pub(crate) end: usize,
    /// How many rows show.
    pub(crate) rows: usize,
}

const MAX_ENTRIES: usize = 20_000;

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

/// The roles a member can be given in the Members window, none first.
pub(crate) const ROLES: [Option<Role>; 4] = [None, Some(Role::Writer), Some(Role::Reviewer), Some(Role::Advisor)];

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
pub(crate) fn first_line(text: &str) -> String {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.next().unwrap_or_default();
    match first.strip_prefix("[collab] ").and_then(|h| h.strip_suffix(" wrote to you:")) {
        Some(who) => {
            let who = who.split_once(wake::SKILL_HINT_START).map_or(who, |(who, _)| who);
            format!("{who}: {}", lines.next().unwrap_or_default())
        }
        None => first.to_owned(),
    }
}

/// How many days the Spend sheet shows what the group spent on.
const DAYS: usize = 14;

impl App {
    /// What a restart is at, if one is building, waiting or to be run.
    pub(crate) fn restart_label(&self) -> Option<String> {
        if self.building {
            return Some("⟳ Building".into());
        }
        if self.waiting {
            let busy: Vec<String> =
                self.agents.iter().filter(|a| !a.removed && matches!(a.status, Status::Working | Status::Asking)).map(|a| format!("@{}", a.name)).collect();
            return Some(format!("⟳ Restart waits for {}", busy.join(" ")));
        }
        self.review.stale.map(|s| format!("⟳ {s}"))
    }
}
impl App {
    /// The open box scrolled `by` rows, never past its last line.
    pub(crate) fn scroll_detail(&mut self, by: isize) {
        let end = self.navigation.detail_end.get();
        if let Some((_, scroll)) = &mut self.detail {
            *scroll = (*scroll).min(end).saturating_add_signed(by as i16).min(end);
        }
    }

    /// The Work Tape's lanes moved `by` lanes, up for less than 0; its
    /// draw keeps the last lane at the bottom.
    pub(crate) fn scroll_tape(&self, by: isize) {
        let (top, fit) = self.navigation.tape_top.get();
        self.navigation.tape_top.set((top.saturating_add_signed(by), fit));
    }

    /// The Work Tape's page for PgUp/PgDn: the lanes that fit, as drawn.
    pub(crate) fn tape_page(&self) -> isize {
        self.navigation.tape_top.get().1.max(1) as isize
    }
}
