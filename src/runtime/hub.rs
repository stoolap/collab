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

//! Who is online, the order of posts, and waking agents on mentions.
//!
//! Stoolap has no LISTEN/NOTIFY, but every write passes through this process,
//! so the hub wakes waiters itself. Posts are inserted under the hub's lock:
//! ids then commit in order, so a reader that has seen id N never misses a
//! smaller id committed later.

use std::collections::{HashMap, VecDeque};
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub use crate::names::{SYSTEM, is_name_byte, valid_name};
use crate::openai_accounting::Selection;
pub use crate::store::About;
use crate::store::{Measured, OpenPoll, ReceiptLine, Session, TaskWait};
pub use crate::text::local_time;

mod open_questions;
mod plan_delegation;
mod polls;
mod questions;
mod quick;
pub use questions::QuestionWake;
pub(crate) use quick::{QuickCall, QuickSource, QuickTask, quick_ahead};
mod auto_effort;
mod held_calls;
pub(crate) use auto_effort::{AUTO_EFFORT, Claimed, auto_news};
#[cfg(test)]
pub(crate) use questions::saved_test_answer;
mod idle_tasks;
mod jobs;
pub(crate) use jobs::{RunningJob, job_name};
mod report;
mod review;
mod task_edit;
pub(crate) use task_edit::{PersonTaskChange, person_task_actions};
mod task_waits;
pub(crate) use task_waits::reply_target;

pub(crate) use plan_delegation::{MemberPlanVerdict, PLAN_CANCELLED, PLAN_TURN_CANCELLED, named_plan_task};
use polls::poll_voters;
pub(crate) use questions::Ask;
#[cfg(all(test, unix))]
pub(crate) use report::INSTRUCTION as REPORT_INSTRUCTION;
pub(crate) use report::git_blob_within;
pub(crate) use report::{ReportWake, busy, git_out_within, git_text_within, in_head, report_notice};
pub(crate) use review::Check;

/// A member's state at a report or idle-task scheduling check.
pub(crate) struct MemberActivity<'a> {
    pub(crate) name: &'a str,
    pub(crate) removed: bool,
    pub(crate) idle: bool,
    pub(crate) stopped: bool,
    pub(crate) planning: bool,
    pub(crate) limited: bool,
    pub(crate) signed_out: bool,
    pub(crate) queued: bool,
    pub(crate) read_due: bool,
}

pub(crate) trait MemberState {
    fn activity(&self) -> MemberActivity<'_>;
    fn is_busy(&self) -> bool;
    fn has_jobs(&self) -> bool;
    fn has_queued_posts(&self) -> bool;
}

pub struct Hub {
    state: Mutex<State>,
    pub(crate) pr_main_flow: bool,
    pub(crate) pr_poll: super::server::pr_flow::Poll,
    pub(crate) api_spend: std::sync::Arc<crate::openai_accounting::pricing::Ledger>,
    pub(crate) openai_selection: Mutex<Selection>,
    wake: Condvar,
    /// Gets every message posted (the TUI and the agent manager).
    listener: Mutex<Option<Sender<Posted>>>,
    /// Asks the TUI for a frame when what it shows changed with no post:
    /// a check's progress.
    redraw: Mutex<Option<Sender<()>>>,
    /// Personal MCP calls from Antigravity wait for their card in the TUI.
    forwarded: std::sync::OnceLock<(Sender<(String, super::forward::Card)>, bool)>,
    quick_calls: std::sync::OnceLock<Sender<QuickCall>>,
    quick_due: AtomicBool,
    /// The person's MCP server settings, whose tools members are offered:
    /// set by collab's own start only, so a test never reads the person's.
    mcp: std::sync::OnceLock<std::path::PathBuf>,
    pub(crate) review_data: std::sync::OnceLock<std::path::PathBuf>,
    /// collab is shutting down: members that leave keep what they hold.
    stopping: AtomicBool,
    /// A lifecycle event made the advisor report worth checking.
    report_due: AtomicBool,
    idle_tasks_due: AtomicBool,
    /// Admission for work that can run after the screen stops.
    work: Mutex<WorkState>,
    drained: Condvar,
    /// Holds the project's shared check target directory for one worker.
    pub(crate) check_worker: Mutex<()>,
    /// Orders acceptance of a new done against publication of a check result.
    check_result: Mutex<()>,
    /// Socket question calls that have not returned. `/stop` must reach
    /// these even while a call waits for `state`.
    question_calls: Mutex<Vec<(String, Arc<AtomicBool>)>>,
    open_questions_version: AtomicU64,
    /// Read marks dropped unwritten while another held `state`: slot,
    /// position before, epoch, the changes the read carried. The next lock
    /// that reads a position sets them back (`undo_dropped`), so a drop
    /// never waits for `state`.
    undone: Mutex<Vec<Undone>>,
    pub(crate) held_calls: held_calls::HeldCalls,
    pub(crate) moves: Arc<super::move_lines::State>,
    pub(crate) personal_mcp: Arc<super::forward::State>,
    pub(crate) askpass: Arc<super::askpass::Askpass>,
    /// The long runs of the members' shells.
    pub runs: Arc<super::runs::Runs>,
    /// The members' `collab verify` runs.
    pub(crate) verifies: super::server::verify::Runs,
    auto_effort: auto_effort::State,
}

#[derive(Default)]
struct WorkState {
    closed: bool,
    active: usize,
}

/// Held across an admitted job, but never across an idle socket read.
pub(crate) struct Work<'a>(&'a Hub);

impl Drop for Work<'_> {
    fn drop(&mut self) {
        let mut state = self.0.work.lock().unwrap_or_else(|e| e.into_inner());
        state.active -= 1;
        if state.closed && state.active == 0 {
            self.0.drained.notify_all();
        }
    }
}

/// A message as it was posted, for the listener.
pub struct Posted {
    pub id: i64,
    pub author: String,
    pub kind: String,
    pub body: String,
    /// The members it mentions (`all` stands for everyone); none for collab's notices.
    pub mentions: Vec<String>,
    pub about: About,
}

struct State {
    session: Session,
    agents: Vec<Slot>,
    /// The task board as `read` shows it, rebuilt after the tasks change.
    board: String,
    board_ok: bool,
    pr_waits: Arc<crate::store::PrWaits>,
    open_polls: Vec<OpenPoll>,
    next_msg: i64,
    next_task: i64,
    next_poll: i64,
    /// The last message a member or the user wrote (not collab), and its author.
    last_said: i64,
    last_said_by: String,
    /// What the last `SAID` of those messages are about, oldest first: a
    /// post or a task is held back only by one that bears on it.
    said: VecDeque<Said>,
    /// Branches their members marked ready to merge: name and commit.
    ready: Vec<(String, String)>,
    /// The commit of each member's branch its last approved review saw.
    approved: Vec<(String, String)>,
    /// The commit of its owner's branch when each task was last done: what
    /// its review approves.
    done_at: Vec<(i64, String)>,
    /// The tasks whose check runs, the commit it checks and since when. Not
    /// stored: a restart forgets them, so no task waits on a check that is gone.
    checking: Vec<Arc<Check>>,
    /// The members whose build target collab fills now, each with its stop.
    filling: Vec<(String, Arc<AtomicBool>)>,
    /// The change each task in review shows its reviewer (task, reviewer,
    /// the diff, the git command that shows it, due): due once collab wakes
    /// the reviewer, then its next read carries it, once. Not stored, as
    /// `checking`.
    changes: Vec<Change>,
    /// The members collab runs, started or not; none when members join on
    /// their own (`collab serve`).
    roster: Option<Vec<String>>,
    idle_tasks: idle_tasks::IdleTasks,
    /// The members' roles the person set; one with none has none.
    roles: Vec<(String, Role)>,
    /// How the members' turns are paid, started or not, as the TUI said it
    /// last.
    pays: Vec<(String, Pays)>,
    /// The members that cannot work until the person signs in again: none
    /// is picked to review or to take a task.
    signed_out: Vec<String>,
    /// The person collab runs the members for: a poll waits on their vote
    /// too; none under `collab serve`.
    person: Option<String>,
    /// The messages for the person not read yet on the screen, for
    /// `collab status`.
    unread: Vec<i64>,
    /// The person paused the members (/pause): a mention wakes no wait
    /// until /resume.
    paused: bool,
    /// A restart waits for every member's turn to end: a wait ends at once.
    restarting: bool,
    jobs: jobs::Jobs,
    cancelled_plan_turns: Vec<(String, Instant)>,
    report: report::Reports,
    /// Each task's measurements by name, in task and name order: read
    /// whole once, then kept by `add_metric`, the one way a metric is
    /// written, so no frame or turn reads the table again.
    measured: Option<Vec<Measured>>,
    /// The newest receipt of each task whose card the screen showed: read
    /// once, then again only after a write of it.
    receipts: HashMap<i64, Arc<[ReceiptLine]>>,
}

/// A change a task in review shows its reviewer: task, reviewer, the diff,
/// the git command that shows it, due. With no diff and no command it is
/// only the wake's cue for the task's receipt.
pub type Change = (i64, String, String, String, bool);

/// A read mark dropped unwritten: slot, position before, epoch, the
/// changes its read carried.
type Undone = (usize, i64, u64, Vec<Change>);

/// The read position a wake took (`Hub::mark_seen`), stored only once the
/// member's program wrote the wake: a collab that stops before the write
/// leaves the messages unread. A rewind or a new connection after the read
/// makes the mark stale: it then keeps and undoes nothing. A mark dropped
/// unwritten (a send cut or failed) makes the messages unread again.
pub struct ReadMark {
    hub: Arc<Hub>,
    /// The member's slot: slots stay, and a rename keeps its slot.
    slot: usize,
    /// Its read has the messages after this one, up to `to`.
    from: i64,
    to: i64,
    epoch: u64,
    /// A read of the member's own (`Hub::mark_own_read`): it moves the
    /// position only once written.
    own: bool,
    done: bool,
    /// The changes to review its read carries: they are due again when
    /// the read is not written.
    changes: Vec<Change>,
}

impl ReadMark {
    /// The mark of a read that carries `changes` (`Hub::take_changes`).
    pub fn carrying(mut self, changes: Vec<Change>) -> Self {
        self.changes = changes;
        self
    }

    /// The program wrote the wake (true): store the position. Its write
    /// failed (false): the messages are unread again.
    pub fn written(mut self, wrote: bool) {
        // dropped unwritten, it sets the position back
        if !wrote {
            return;
        }
        self.done = true;
        // collab stopping: the messages stay unread
        let hub = self.hub.clone();
        let Some(mut st) = hub.marks_until(|| false) else { return };
        let st = &mut *st;
        let s = &mut st.agents[self.slot];
        let Some(to) = self.current(s) else { return };
        // a read with no message in it: its position is kept already
        if to <= s.kept {
            return;
        }
        match st.session.keep_seen(&s.name, to) {
            Ok(()) => self.kept(s, Some(to)),
            Err(e) => crate::log!("collab: storing @{}'s read position: {e}", s.name),
        }
    }

    /// Native OpenAI: keeps the wake's user `item` in conversation
    /// `session`, the background jobs `told` as taken by it, and the read
    /// position in one transaction. A stale mark keeps no position. False:
    /// `stop` came first, and nothing is kept. A false or failed keep
    /// leaves the messages unread.
    pub(crate) fn keep_native(self, session: &str, item: &serde_json::value::RawValue, told: &[&str], stop: impl Fn() -> bool) -> stoolap::Result<bool> {
        let hub = self.hub.clone();
        let Some(mut st) = hub.marks_until(&stop) else { return Ok(false) };
        if stop() || hub.is_stopping() {
            return Ok(false);
        }
        let st = &mut *st;
        let s = &mut st.agents[self.slot];
        let to = self.current(s);
        st.session.keep_item_seen(session, item, told, to.map(|to| (s.name.as_str(), to)))?;
        self.kept(s, to);
        Ok(true)
    }

    /// The position to store for the slot's `s`: none for a stale mark.
    /// A wake's never past one a failed wake set back to before `from`:
    /// its messages are not in this read. An own read has all since the
    /// member's last read.
    fn current(&self, s: &Slot) -> Option<i64> {
        (s.epoch == self.epoch).then_some(if self.own || s.seen >= self.from { self.to } else { s.seen })
    }

    /// The store kept `to`, the mark's position for the slot's `s`.
    fn kept(mut self, s: &mut Slot, to: Option<i64>) {
        self.done = true;
        if let Some(to) = to {
            s.kept = s.kept.max(to);
            s.seen = s.seen.max(to);
        }
    }
}

#[cfg(test)]
impl ReadMark {
    /// A mark on a hub of its own, for a test that needs one to send.
    pub(crate) fn test() -> Self {
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
        let slot = hub.join("test").unwrap();
        hub.mark_seen(slot, 0, 0)
    }
}

impl Drop for ReadMark {
    fn drop(&mut self) {
        if !self.done {
            self.done = true;
            // an own read moved no position to set back, only its board
            // and changes come back
            let before = if self.own { i64::MAX } else { self.from };
            // never waits for `state`: a /stop that ended a wait for it
            // drops the mark while another may still hold it
            let changes = std::mem::take(&mut self.changes);
            self.hub.undone.lock().unwrap_or_else(|e| e.into_inner()).push((self.slot, before, self.epoch, changes));
            if let Ok(mut st) = self.hub.state.try_lock() {
                self.hub.undo_dropped(&mut st);
            }
        }
    }
}

struct Slot {
    name: String,
    online: bool,
    /// The last message id that mentions this agent.
    mentioned: i64,
    /// Waits numbered up to this one are cancelled.
    cancelled: u64,
    /// The last message id it has read, with what wakes not written yet
    /// read for it: the next wake reads after it.
    seen: i64,
    /// The last message id it has read for sure: by its own reads and by
    /// wakes its program wrote. Its connection reads after it, and stores
    /// it when it leaves.
    kept: i64,
    /// Counts the times its read position was set back or started again:
    /// a `ReadMark` from before such a change keeps and undoes nothing.
    epoch: u64,
    /// Where its next connection starts reading, if it must start earlier
    /// than the stored position: a new conversation has read nothing.
    rewind: Option<i64>,
    /// What it is doing, as the TUI saw it last, and since when if working.
    doing: String,
    since: Option<Instant>,
    /// Until when its prompt cache stays warm, as the TUI saw it last.
    warm: Option<Instant>,
    /// The board as its last read gave it whole: the next read says only
    /// that it is unchanged.
    board: String,
}

/// What a message a member or the user wrote is about, as `behind` weighs it.
struct Said {
    id: i64,
    by: String,
    /// The members it names or wakes; `all` for everyone.
    names: Vec<String>,
    /// Its body names `@all`: it asks each member.
    to_all: bool,
    /// The message it answers or comes from, and the tasks it names.
    re: Option<i64>,
    tasks: Vec<i64>,
}

/// How many of `Said` are kept: a member further behind is held back by any.
const SAID: usize = 500;

/// The message `text` answers ("re #N", re://N) or a task comes from
/// ("(from #N)"), and the tasks it names ("task N", "part of N",
/// "(follows N)"), each as a word of its own.
fn refs(text: &str) -> (Option<i64>, Vec<i64>) {
    let numbers = |mark: &'static str| {
        text.match_indices(mark).filter_map(move |(at, _)| {
            let word = !text[..at].chars().next_back().is_some_and(char::is_alphanumeric);
            let rest = &text[at + mark.len()..];
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            rest[..digits].parse::<i64>().ok().filter(|_| word).map(|n| (at, n))
        })
    };
    let re = ["re #", "re://", "(from #"].into_iter().flat_map(numbers).min_by_key(|&(at, _)| at).map(|(_, n)| n);
    let tasks = ["task ", "Task ", "part of ", "(follows "].into_iter().flat_map(numbers).map(|(_, n)| n).collect();
    (re, tasks)
}

/// Whether `author`, who has read up to `seen`, must read first what others
/// wrote since: one naming it, answering the message `re`, or naming one of
/// `tasks`. Past what `said` keeps, anything. With `asker`, only its own
/// answers to `re` count: the others answer a question to @all each.
fn behind(st: &State, author: &str, seen: i64, re: Option<i64>, asker: Option<&str>, tasks: &[i64]) -> bool {
    if st.last_said <= seen || st.last_said_by == author {
        return false;
    }
    if st.said.len() == SAID && st.said.front().is_some_and(|m| m.id > seen) {
        return true;
    }
    st.said.iter().rev().take_while(|m| m.id > seen).any(|m| {
        m.by != author
            && (m.names.iter().any(|n| n == author || n == "all")
                || re.is_some() && m.re == re && asker.is_none_or(|a| m.by == a)
                || m.tasks.iter().any(|t| tasks.contains(t)))
    })
}

/// Why a new task cannot follow task `follows`: there is none.
fn no_followed(st: &State, follows: Option<i64>) -> stoolap::Result<Option<String>> {
    Ok(match follows {
        Some(id) if st.session.task(id)?.is_none() => Some(format!("There is no task {id}.")),
        _ => None,
    })
}

/// How a member's turns are paid, for who goes first among the as free.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pays {
    /// A subscription plan.
    Plan,
    /// The API, or a route not known yet (a Claude member before its init,
    /// a wrapper member).
    Other,
    /// An OpenAI member: the plan or the API, as the group's OpenAI login
    /// is now.
    OpenAi,
}

pub enum Woke {
    Mentioned,
    TimedOut,
    Cancelled,
    /// A restart waits for this member's turn to end.
    Restarting,
}

/// How long a wait called while a restart waits takes to answer it.
const RESTART_PAUSE: Duration = Duration::from_secs(5);

/// Every poll's last option; a vote for it says why.
pub const NONE: &str = "None of these";

/// A read's board when it is as the reader's last read gave it.
pub const BOARD_UNCHANGED: &str = "(unchanged since your last read)\n";

impl Hub {
    pub fn new(session: Session) -> stoolap::Result<Hub> {
        Self::with_main_flow(session, false)
    }

    pub(crate) fn with_main_flow(session: Session, pr_main_flow: bool) -> stoolap::Result<Hub> {
        session.init_question_deliveries()?;
        let (msg, task, poll) = session.last_ids()?;
        let open_polls = session.poll_cards()?;
        let (mut approved, mut done_at) = (Vec::new(), Vec::new());
        session.commits(&mut approved, &mut done_at)?;
        let report = report::Reports::new(session.last_report_seq()?);
        let idle_tasks = idle_tasks::IdleTasks::recover(&session)?;
        let quick_due = session.has_queued_quick()?;
        Ok(Hub {
            pr_main_flow,
            pr_poll: Default::default(),
            api_spend: Default::default(),
            openai_selection: Default::default(),
            state: Mutex::new(State {
                session,
                agents: Vec::new(),
                board: String::new(),
                board_ok: false,
                pr_waits: Default::default(),
                open_polls,
                next_msg: msg + 1,
                next_task: task + 1,
                next_poll: poll + 1,
                last_said: 0,
                last_said_by: String::new(),
                said: VecDeque::new(),
                ready: Vec::new(),
                approved,
                done_at,
                checking: Vec::new(),
                filling: Vec::new(),
                changes: Vec::new(),
                roster: None,
                idle_tasks,
                roles: Vec::new(),
                pays: Vec::new(),
                signed_out: Vec::new(),
                person: None,
                unread: Vec::new(),
                paused: false,
                restarting: false,
                jobs: Default::default(),
                cancelled_plan_turns: Vec::new(),
                report,
                measured: None,
                receipts: HashMap::new(),
            }),
            wake: Condvar::new(),
            listener: Mutex::new(None),
            redraw: Mutex::new(None),
            forwarded: std::sync::OnceLock::new(),
            quick_calls: std::sync::OnceLock::new(),
            quick_due: AtomicBool::new(quick_due),
            mcp: std::sync::OnceLock::new(),
            review_data: std::sync::OnceLock::new(),
            stopping: AtomicBool::new(false),
            report_due: AtomicBool::new(true),
            idle_tasks_due: AtomicBool::new(true),
            work: Mutex::new(WorkState::default()),
            drained: Condvar::new(),
            check_worker: Mutex::new(()),
            check_result: Mutex::new(()),
            question_calls: Mutex::new(Vec::new()),
            open_questions_version: AtomicU64::new(1),
            undone: Mutex::new(Vec::new()),
            held_calls: held_calls::HeldCalls::default(),
            moves: Arc::default(),
            personal_mcp: Arc::default(),
            askpass: Arc::default(),
            runs: Arc::default(),
            verifies: Default::default(),
            auto_effort: Default::default(),
        })
    }

    pub fn set_listener(&self, tx: Sender<Posted>) {
        *self.listener.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    }

    pub fn set_redraw(&self, tx: Sender<()>) {
        *self.redraw.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    }

    pub(crate) fn redraw(&self) {
        if let Some(tx) = &*self.redraw.lock().unwrap_or_else(|e| e.into_inner()) {
            let _ = tx.send(());
        }
    }

    pub(crate) fn set_forwarded(&self, tx: Sender<(String, super::forward::Card)>, fixed_plan: bool) {
        let _ = self.forwarded.set((tx, fixed_plan));
    }

    pub(crate) fn forwarded(&self, member: &str, card: super::forward::Card) -> bool {
        self.forwarded.get().is_some_and(|(tx, _)| tx.send((member.to_owned(), card)).is_ok())
    }

    pub(crate) fn fixed_acp_plan(&self) -> bool {
        self.forwarded.get().is_some_and(|(_, fixed_plan)| *fixed_plan)
    }

    /// Members are offered the tools of the person's MCP servers in `dir`;
    /// collab's own start sets it once.
    pub fn set_mcp(&self, dir: std::path::PathBuf) {
        let _ = self.mcp.set(dir);
    }

    /// The person's MCP server settings, if collab's start set them.
    pub fn mcp(&self) -> Option<&std::path::Path> {
        self.mcp.get().map(std::path::PathBuf::as_path)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `lock` for a read of a read position: what marks dropped
    /// meanwhile set back is set back first.
    fn marks(&self) -> MutexGuard<'_, State> {
        let mut st = self.lock();
        self.undo_dropped(&mut st);
        st
    }

    /// `marks`, but it gives up when `stop` says so or collab stops.
    fn marks_until(&self, stop: impl Fn() -> bool) -> Option<MutexGuard<'_, State>> {
        let mut st = self.lock_until(&self.state, stop)?;
        self.undo_dropped(&mut st);
        Some(st)
    }

    /// Sets back the read positions of the marks dropped unwritten. The
    /// changes they carried are due again, in front and in their order, so
    /// one that came since stays after them; one replaced or reviewed since
    /// is not. The board their reads gave is not read: the next read has it
    /// whole.
    fn undo_dropped(&self, st: &mut State) {
        let mut undone = self.undone.lock().unwrap_or_else(|e| e.into_inner());
        if undone.is_empty() {
            return;
        }
        let mut again: Vec<Change> = Vec::new();
        for (slot, before, epoch, changes) in undone.drain(..) {
            let s = &mut st.agents[slot];
            if s.epoch == epoch {
                // a read of the member's own kept what it read
                s.seen = s.seen.min(before).max(s.kept);
            }
            s.board.clear();
            again.extend(changes);
        }
        drop(undone);
        again.retain(|c| !st.changes.iter().any(|n| n.0 == c.0) && st.session.task(c.0).is_ok_and(|t| t.is_some_and(|t| t.0 == "review")));
        st.changes.splice(0..0, again);
    }

    /// Marks `name` online and returns its slot, or None if it already is.
    pub fn join(&self, name: &str) -> Option<usize> {
        let mut st = self.lock();
        // the members a poll counts may change
        st.board_ok = false;
        if let Some(i) = st.agents.iter().position(|s| s.name == name) {
            let slot = &mut st.agents[i];
            if slot.online {
                return None;
            }
            slot.online = true;
            slot.cancelled = 0;
            // a new connection may be a new conversation: the board whole
            slot.board.clear();
            return Some(i);
        }
        st.agents.push(Slot {
            name: name.to_owned(),
            online: true,
            mentioned: 0,
            cancelled: 0,
            seen: 0,
            kept: 0,
            epoch: 0,
            rewind: None,
            doing: String::new(),
            since: None,
            warm: None,
            board: String::new(),
        });
        Some(st.agents.len() - 1)
    }

    pub fn leave(&self, slot: usize) {
        let mut st = self.lock();
        st.agents[slot].online = false;
        st.agents[slot].cancelled = u64::MAX;
        self.held_calls.clear(&st.agents[slot].name);
        st.board_ok = false;
        let counted = st.roster.is_none();
        drop(st);
        self.wake.notify_all();
        if counted && let Some(_work) = self.admit() {
            let _ = self.settle_polls();
        }
    }

    /// Runs `f` on the single writer session. Rows that two members may
    /// change at once go through here: Stoolap refuses a concurrent UPDATE of
    /// a row at once, with an untyped error, rather than letting it wait.
    /// Every change to the tasks goes through here, which keeps the board
    /// cache honest.
    pub fn write<T>(&self, f: impl FnOnce(&Session) -> T) -> T {
        let mut st = self.lock();
        st.board_ok = false;
        f(&st.session)
    }

    pub(crate) fn write_until<T>(&self, stop: impl Fn() -> bool, f: impl FnOnce(&Session) -> T) -> Option<T> {
        let mut st = self.lock_until(&self.state, stop)?;
        st.board_ok = false;
        Some(f(&st.session))
    }

    /// Read before starting any OpenAI members in this app.
    pub(crate) fn load_api_spend(&self) -> stoolap::Result<()> {
        let mut st = self.lock();
        st.session.refresh_retention()?;
        self.api_spend.replace(st.session.api_spend()?);
        Ok(())
    }

    /// Adds a task under the next id and announces it, as `author` did;
    /// returns the id. Like a post, it is refused (`None`) when someone
    /// other than `author` wrote after message `seen`: two members woken by
    /// the same message would otherwise each add the same work. The check,
    /// the task and its notice are one step under the lock. A subtask names
    /// its `parent`. Its `accept` criteria, if any, are kept with it and said
    /// in the notice. `body` is scratch space for the notice.
    pub fn add_task(&self, title: &str, author: &str, parent: Option<i64>, accept: &[&str], seen: i64, body: &mut String) -> stoolap::Result<Option<i64>> {
        self.add_task_due(title, author, parent, accept, seen, None, None, body)
    }

    /// [`add_task`](Self::add_task) with a `due` time: then it waits off the
    /// board until that time (unix seconds), held for the owner given with
    /// it if any, and [`fire_due`](Self::fire_due) brings it on. Its notice
    /// wakes `wake`, told to claim it if it can.
    #[allow(clippy::too_many_arguments)]
    pub fn add_task_due(
        &self,
        title: &str,
        author: &str,
        parent: Option<i64>,
        accept: &[&str],
        seen: i64,
        due: Option<(i64, Option<&str>)>,
        wake: Option<&str>,
        body: &mut String,
    ) -> stoolap::Result<Option<i64>> {
        self.add_task_wait(title, author, parent, None, accept, seen, due, wake, body, None, || false).map(|result| result.ok().flatten())
    }

    /// [`add_task_due`](Self::add_task_due) with a wait, and with the task
    /// it `follows`: an earlier one in any state, which does not change.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn add_task_wait(
        &self,
        title: &str,
        author: &str,
        parent: Option<i64>,
        follows: Option<i64>,
        accept: &[&str],
        seen: i64,
        due: Option<(i64, Option<&str>)>,
        wake: Option<&str>,
        body: &mut String,
        wait: Option<TaskWait>,
        stop: impl Fn() -> bool,
    ) -> stoolap::Result<Result<Option<i64>, String>> {
        let Some(mut st) = self.lock_until(&self.state, &stop) else { return Ok(Err("Stopped before adding the task.".into())) };
        // the same work: what it comes from, a part of the same task or one
        // that follows the same task
        let (re, mut tasks) = refs(title);
        tasks.extend(parent);
        tasks.extend(follows);
        if behind(&st, author, seen, re, None, &tasks) {
            return Ok(Ok(None));
        }
        if let Some(why) = no_followed(&st, follows)? {
            return Ok(Err(why));
        }
        let id = st.next_task;
        let criteria = (!accept.is_empty()).then(|| accept.join("\n"));
        if let Some(wait) = wait
            && let Err(why) = task_waits::validate(&st, id, parent, wait, seen, self.pr_main_flow)?
        {
            return Ok(Err(why));
        }
        if stop() || self.is_stopping() {
            return Ok(Err("Stopped before adding the task.".into()));
        }
        st.board_ok = false;
        if let Some(wait) = wait {
            st.session.add_waiting_task(id, title, author, parent, criteria.as_deref(), wait, follows)?;
        } else {
            st.session.add_task_due(id, title, author, parent, criteria.as_deref(), due, follows)?;
        }
        st.next_task += 1;
        body.clear();
        let _ = write!(body, "@{author} added task {id}");
        if let Some(p) = parent {
            let _ = write!(body, " (part of {p})");
        }
        if let Some(f) = follows {
            let _ = write!(body, " (follows {f})");
        }
        if let Some((at, owner)) = due {
            let _ = write!(body, ", scheduled for {}", local_time(at));
            if let Some(o) = owner {
                let _ = write!(body, " for @{o}");
            }
        }
        let _ = write!(body, ": {title}");
        for c in accept {
            let _ = write!(body, "\n- accept: {c}");
        }
        if let Some(w) = wake {
            let _ = write!(body, "\n@{w}: task {id} is open; claim it if you can take it.");
        }
        let about = About { whom: wake.map(str::to_owned), ..About::of(author, Some(id), None) };
        self.insert_locked(st, SYSTEM, "task", body, Some(author), wake, &about)?;
        Ok(Ok(Some(id)))
    }

    /// Replaces the author's criteria without removing a review command.
    #[cfg(test)]
    pub(super) fn task_accept(&self, id: i64, author: &str, accept: &str, stop: impl Fn() -> bool) -> stoolap::Result<Result<bool, String>> {
        let edit = self.edit_task_accept(id, author, accept.lines().collect(), false, stop)?;
        Ok(edit.map(|reply| reply.starts_with("Changed")))
    }

    /// The effort line alone changes only the effort. An advisor can set it on
    /// any task that is not closed. Other lines without it keep the effort.
    pub(super) fn edit_task_accept(
        &self,
        id: i64,
        author: &str,
        mut lines: Vec<&str>,
        add: bool,
        stop: impl Fn() -> bool,
    ) -> stoolap::Result<Result<String, String>> {
        use crate::store::{effort_change, effort_refused, take_effort, task_criteria, task_effort, with_effort};
        let stopped = || Ok(Err("The edit was stopped before it was saved.".into()));
        let given = match take_effort(&mut lines) {
            Ok(given) => given,
            Err(why) => return Ok(Err(why)),
        };
        let effort_only = given.is_some() && lines.is_empty();
        let Some(mut st) = self.lock_until(&self.state, &stop) else { return stopped() };
        let Some((status, owner, ..)) = st.session.task(id)? else { return Ok(Err(format!("There is no task {id}."))) };
        let stored = st.session.accept(id)?;
        let old = task_effort(&stored);
        let effort = given.unwrap_or(old);
        // an author may send the stored line back among its criteria
        if (effort_only || effort != old) && role_of(&st.roles, author) != Some(Role::Advisor) {
            return Ok(Err(effort_refused(effort)));
        }
        if !effort_only && st.session.author(id)? != author {
            return Ok(Err(format!("Only the author of task {id} can change its acceptance criteria.")));
        }
        let before: Vec<&str> = task_criteria(&stored).collect();
        let lines: Vec<&str> =
            if effort_only || add { before.iter().copied().chain(lines.into_iter().filter(|line| !before.contains(line))).collect() } else { lines };
        let same = lines == before;
        if !matches!(status.as_str(), "open" | "claimed" | "scheduled") && !(status == "review" && same && given.is_some()) {
            return Ok(Err(if effort_only {
                format!("Task {id} is {status}. Set the effort only on a task that is not closed.")
            } else {
                format!("Task {id} is {status}. Change criteria only on open, claimed or scheduled tasks.")
            }));
        }
        let required = st.session.review_accept(id, &stored)?;
        if let Some(line) = required.lines().find(|line| !lines.contains(line)) {
            return Ok(Err(format!("Keep the review command in task {id}: {line}")));
        }
        if same && effort == old {
            return Ok(Ok(if effort_only {
                format!("The effort of task {id} is unchanged.")
            } else {
                format!("Acceptance criteria for task {id} are unchanged.")
            }));
        }
        let what = if same { format!("the effort of task {id}.") } else { format!("acceptance criteria for task {id}.") };
        let mut body = format!("@{author} changed {what}");
        let mut reply = format!("Changed {what}");
        if effort != old {
            let change = effort_change(old, effort);
            let _ = write!(body, "\n{change}");
            let _ = write!(reply, " {change}.");
        }
        // an effort wakes nobody: the owner's work stays as it is
        let (step, whom) = if same { ("task.effort", None) } else { ("task.accept", owner) };
        if !same {
            task_edit::criteria_change(&mut body, &before.join("\n"), &lines.join("\n"));
        }
        let accept = with_effort(&lines, effort);
        let about = About { whom: whom.clone(), ..About::of(author, Some(id), Some(step)) };
        if stop() || self.is_stopping() {
            return stopped();
        }
        st.session.post_task_accept(id, &accept, &required, st.next_msg, &body, &about)?;
        st.board_ok = false;
        self.publish_locked(st, SYSTEM, "task", &body, Some(author), whom.as_deref().filter(|o| *o != author), &about, false);
        Ok(Ok(reply))
    }

    pub(super) fn task_rename(&self, id: i64, author: &str, title: &str, stop: impl Fn() -> bool) -> stoolap::Result<Result<bool, String>> {
        let stopped = || Ok(Err("The rename was stopped before it was saved.".into()));
        let Some(mut st) = self.lock_until(&self.state, &stop) else { return stopped() };
        let Some((status, owner, before, ..)) = st.session.task(id)? else { return Ok(Err(format!("There is no task {id}."))) };
        if st.session.author(id)? != author {
            return Ok(Err(format!("Only the author of task {id} can rename it.")));
        }
        if !matches!(status.as_str(), "open" | "claimed") {
            return Ok(Err(format!("Task {id} is {status}. Rename only open or claimed tasks.")));
        }
        let title = match task_edit::keep_source(title, &before) {
            Ok(title) => title,
            Err(reason) => return Ok(Err(reason.into())),
        };
        if before == title {
            return Ok(Ok(false));
        }
        let body = format!("@{author} renamed task {id}.\nBefore: {before}\nAfter: {title}");
        let about = About { whom: owner.clone(), ..About::of(author, Some(id), Some("task.rename")) };
        if stop() || self.is_stopping() {
            return stopped();
        }
        st.session.post_task_rename(id, &title, st.next_msg, &body, &about)?;
        st.board_ok = false;
        self.publish_locked(st, SYSTEM, "task", &body, Some(author), owner.as_deref().filter(|o| *o != author), &about, false);
        Ok(Ok(true))
    }

    /// Brings the scheduled tasks due by `now` (unix seconds) on the board:
    /// one held for an owner is claimed by it and wakes it, any other is
    /// open and wakes its author when a member, else everyone: one member
    /// is enough to take it. Returns how many came on.
    pub fn fire_due(&self, now: i64) -> stoolap::Result<usize> {
        let mut due = Vec::new();
        let members;
        {
            let mut st = self.lock();
            st.session.due_tasks(now, &mut due)?;
            due.retain(|(id, _, owner, _)| st.session.open_due(*id, owner.is_some()).unwrap_or(false));
            if !due.is_empty() {
                st.board_ok = false;
            }
            members = voters(&st);
        }
        for (id, title, owner, author) in &due {
            let to = owner.as_deref().or(members.contains(author).then_some(author.as_str()));
            let body = match (owner, to) {
                (Some(o), _) => format!("task {id} is due now and yours, @{o}: {title}"),
                (None, Some(a)) => format!("task {id} is due now and open, @{a}: {title}"),
                (None, None) => format!("@all task {id} is due now and open: {title}"),
            };
            self.notice_to("task", &body, Some(to.unwrap_or("all")), About::of(SYSTEM, Some(*id), Some("task.due")))?;
        }
        Ok(due.len())
    }

    /// Task `id`'s parts that left the board: id, status, title. Reads
    /// only: the board stays cached.
    pub fn settled_parts(&self, id: i64, out: &mut Vec<(i64, String, String)>) -> stoolap::Result<()> {
        self.lock().session.settled_parts(id, out)
    }

    /// The last `n` tasks done that are no task's part: id, title, owner.
    /// For the person's board only; a member's read has none of them.
    pub fn finished(&self, n: usize, out: &mut Vec<(i64, String, Option<String>)>) -> stoolap::Result<()> {
        self.lock().session.finished(n, out)
    }

    /// Calls `f` with each task's measurements by name, in task and name
    /// order: the table is read on the first call only.
    pub fn measured<T>(&self, f: impl FnOnce(&[Measured]) -> T) -> stoolap::Result<T> {
        let mut st = self.lock();
        let State { session, measured, .. } = &mut *st;
        if measured.is_none() {
            let mut all = Vec::new();
            session.metrics(&mut all)?;
            *measured = Some(all);
        }
        Ok(f(measured.as_deref().unwrap_or_default()))
    }

    /// Records a measurement on task `task`, and keeps it with the others
    /// read: returns the first value measured by that name on it and how
    /// many there are, this one too.
    #[allow(clippy::too_many_arguments)]
    pub fn add_metric(
        &self,
        task: i64,
        author: &str,
        name: &str,
        value: f64,
        unit: Option<&str>,
        sha: Option<&str>,
        note: Option<&str>,
    ) -> stoolap::Result<(f64, i64)> {
        let mut st = self.lock();
        // The insert may have landed before the count failed: the next
        // read loads the table again.
        let (first, n) = st.session.add_metric(task, author, name, value, unit, sha, note).inspect_err(|_| st.measured = None)?;
        if let Some(all) = &mut st.measured {
            let unit = unit.unwrap_or_default().to_owned();
            let paid = crate::store::paid_of(name, author, note.unwrap_or_default(), value);
            match all.binary_search_by(|m| (m.task, m.name.as_str()).cmp(&(task, name))) {
                Ok(i) => {
                    let m = &mut all[i];
                    (m.last, m.unit, m.n) = (value, unit, n);
                    m.values.push(value);
                    // collab's last row decides
                    if let Some(paid) = paid {
                        m.paid = paid;
                    }
                }
                Err(i) => all.insert(i, Measured { task, name: name.to_owned(), first, last: value, unit, n, values: vec![value], paid: paid.flatten() }),
            }
        }
        Ok((first, n))
    }

    /// Keeps what a member spent on task `task` it gave back, and how it
    /// paid: in the metrics table as collab's, not with the measurements
    /// read.
    pub fn add_cost_part(&self, task: i64, value: f64, paid: crate::store::Paid) -> stoolap::Result<()> {
        self.lock().session.add_metric(task, SYSTEM, crate::store::COST_PART, value, Some("$"), None, paid.note()).map(drop)
    }

    /// The id the next message gets: it moves with each one written.
    pub fn next_msg(&self) -> i64 {
        self.lock().next_msg
    }

    /// collab's last `limit` notices of tasks' ways to the main checkout,
    /// for the Tape's task lanes.
    pub fn flow(&self, limit: i64, out: &mut Vec<(String, String, i64, About)>) -> stoolap::Result<()> {
        self.lock().session.flow(limit, out)
    }

    /// Appends the task board to `out`, querying only after a change.
    pub fn board(&self, out: &mut String) -> stoolap::Result<()> {
        let mut st = self.lock();
        if !st.board_ok {
            let voters = poll_voters(&st);
            let State { session, board, pr_waits, open_polls, person, roster, agents, .. } = &mut *st;
            if self.pr_main_flow {
                *pr_waits = Arc::new(session.pr_waits()?);
            }
            board.clear();
            let is_member = |name: &str| roster.as_ref().map_or_else(|| agents.iter().any(|s| s.name == name), |r| r.iter().any(|m| m == name));
            if session.board_for_person(board, person.as_deref().unwrap_or("the user"), is_member, pr_waits)? == 0 && open_polls.is_empty() {
                board.push_str("(none)\n");
            }
            for poll in open_polls {
                let voted = poll.voters.iter().filter(|&v| voters.contains(v)).count();
                let _ = writeln!(board, "poll {} (open, {voted} of {} voted) {}", poll.id, voters.len(), poll.question);
            }
            st.board_ok = true;
        }
        out.push_str(&st.board);
        Ok(())
    }

    /// Appends the board to the read of the member in `slot`: whole, or one
    /// line when it is as that member's last read gave it.
    pub fn board_for(&self, slot: usize, out: &mut String) -> stoolap::Result<()> {
        let mut board = String::new();
        self.board(&mut board)?;
        let role = {
            let st = self.lock();
            role_of(&st.roles, &st.agents[slot].name)
        };
        self.mark_efforts(role, &mut board)?;
        let mut st = self.lock();
        let last = &mut st.agents[slot].board;
        if *last == board {
            out.push_str(BOARD_UNCHANGED);
        } else {
            out.push_str(&board);
            *last = board;
        }
        Ok(())
    }

    /// Member `name` no longer holds what it read (its context was
    /// compacted): its next read has the board whole.
    pub fn forget_board(&self, name: &str) {
        if let Some(s) = self.lock().agents.iter_mut().find(|s| s.name == name) {
            s.board.clear();
        }
    }

    /// collab is shutting down: from now on a member that leaves keeps its
    /// tasks, to go on with them when collab starts again.
    pub fn stop(&self) {
        self.stopping.store(true, Ordering::Release);
        self.stop_pr_poll();
    }

    pub(crate) fn stop_pr_poll(&self) {
        self.pr_poll.stop();
    }

    pub fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::Acquire)
    }

    pub(crate) fn stop_flag(&self) -> &AtomicBool {
        &self.stopping
    }

    pub(crate) fn admit(&self) -> Option<Work<'_>> {
        let mut state = self.work.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return None;
        }
        state.active += 1;
        Some(Work(self))
    }

    pub(crate) fn stop_work(&self) {
        {
            let mut state = self.work.lock().unwrap_or_else(|e| e.into_inner());
            if state.closed {
                return;
            }
            state.closed = true;
            self.stop();
        }
        // a person's MCP call or list a member's server waits on ends
        self.moves.stop_all();
        super::forward::stop_all(&self.personal_mcp);
        self.drained.notify_all();
        self.listener.lock().unwrap_or_else(|e| e.into_inner()).take();
        // Synchronize with the waiter checking its predicate before it sleeps.
        let _state = self.lock();
        self.wake.notify_all();
    }

    /// False when shutdown interrupted the timer.
    pub(crate) fn work_delay(&self, timeout: Duration) -> bool {
        let state = self.work.lock().unwrap_or_else(|e| e.into_inner());
        let (state, _) = self.drained.wait_timeout_while(state, timeout, |s| !s.closed).unwrap_or_else(|e| e.into_inner());
        !state.closed
    }

    pub(crate) fn drain_work(&self) {
        let state = self.work.lock().unwrap_or_else(|e| e.into_inner());
        drop(self.drained.wait_while(state, |s| s.active != 0).unwrap_or_else(|e| e.into_inner()));
        self.personal_mcp.pool.join_cancellations();
    }

    /// Inserts a message, records whom it mentions and wakes them.
    pub fn post(&self, author: &str, kind: &str, body: &str) -> stoolap::Result<i64> {
        self.post_about(author, kind, body, &About::default())
    }

    /// `post` with what it is about: a plan from plan mode, its step and reviewer.
    pub fn post_about(&self, author: &str, kind: &str, body: &str, about: &About) -> stoolap::Result<i64> {
        Ok(self.insert(self.lock(), author, kind, body, i64::MAX, None, None, about)?.expect("never behind"))
    }

    /// Takes back `author`'s message `id`: no `read` shows it any more.
    pub fn unpost(&self, id: i64, author: &str) -> stoolap::Result<()> {
        let st = self.lock();
        if st.person.as_deref() == Some(author) {
            if st.session.unpost_question_reply(id, author, reply_target)? {
                self.open_questions_version.fetch_add(1, Ordering::Release);
            }
            Ok(())
        } else {
            st.session.unpost(id, author)
        }
    }

    /// Like `post`, but writes nothing and returns `None` when someone other
    /// than `author` wrote after message `seen`: the author would answer
    /// without having read it. A new task counts as its author writing, as
    /// someone may have taken the work; collab's other notices (a done, a
    /// review, a claim, a join) do not: a post rarely answers them, and each
    /// refusal sends the whole post again.
    pub(crate) fn post_unless_behind(&self, author: &str, kind: &str, body: &str, seen: i64, stop: impl Fn() -> bool) -> Result<Option<i64>, String> {
        let Some(st) = self.lock_until(&self.state, &stop) else { return Err("Stopped before posting.".into()) };
        if stop() || self.is_stopping() {
            return Err("Stopped before posting.".into());
        }
        self.insert(st, author, kind, body, seen, None, None, &About::default()).map_err(|e| format!("database error: {e}"))
    }

    /// collab's notice about `about`; it wakes `wake` and holds back no one's post.
    pub fn notice_to(&self, kind: &str, body: &str, wake: Option<&str>, about: About) -> stoolap::Result<i64> {
        Ok(self.insert(self.lock(), SYSTEM, kind, body, i64::MAX, None, wake, &about)?.expect("never behind"))
    }

    /// Keeps the result of `person`'s `$` command, for the advisors or for
    /// every member: each reads it in its next read. It is no one's word, so
    /// it wakes no one, holds back no one's post and names no one.
    pub(crate) fn shell_result(&self, person: &str, body: &str, advisor: bool) -> stoolap::Result<()> {
        let step = if advisor { crate::store::SHELL_ADVISOR } else { crate::store::SHELL_ALL };
        let mut st = self.lock();
        st.session.post(st.next_msg, person, crate::store::SHELL, body, &About { step: Some(step.into()), ..About::default() })?;
        st.next_msg += 1;
        Ok(())
    }

    pub(crate) fn mcp_change(&self, change: crate::mcp::ToolChange) {
        let st = self.lock();
        match st.session.post_mcp_change(st.next_msg, &change) {
            Ok(true) => self.publish_locked(st, SYSTEM, crate::mcp::CHANGE_NOTICE, &change.body, None, None, &About::default(), false),
            Ok(false) => {}
            Err(e) => crate::log!("collab: could not keep an MCP change notice: {e}"),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn insert(
        &self,
        st: MutexGuard<'_, State>,
        author: &str,
        kind: &str,
        body: &str,
        seen: i64,
        actor: Option<&str>,
        wake: Option<&str>,
        about: &About,
    ) -> stoolap::Result<Option<i64>> {
        if kind == "plan" && st.cancelled_plan_turns.iter().any(|(name, _)| name == author) {
            return Err(stoolap::Error::internal(PLAN_TURN_CANCELLED));
        }
        let (re, tasks) = refs(body);
        if let Some(id) = st.report.posted_by(author, kind) {
            return Ok(Some(id));
        }
        if st.report.post_stopped(author, kind) {
            return Err(stoolap::Error::internal("the advisor report was stopped"));
        }
        // a message to @all asks each member: others' answers to it hold
        // back no one's, its asker's still do (a task from it is held back
        // too: the same work)
        if st.last_said > seen {
            // `said` is in id order
            let asker = re.and_then(|r| st.said.binary_search_by_key(&r, |m| m.id).ok()).map(|i| &st.said[i]).filter(|m| m.to_all).map(|m| m.by.as_str());
            if behind(&st, author, seen, re, asker, &tasks) {
                return Ok(None);
            }
        }
        self.insert_locked(st, author, kind, body, actor, wake, about).map(Some)
    }

    /// Inserts a message while holding the lock `st`, which it releases
    /// before waking anyone.
    #[allow(clippy::too_many_arguments)]
    fn insert_locked(
        &self,
        mut st: MutexGuard<'_, State>,
        author: &str,
        kind: &str,
        body: &str,
        actor: Option<&str>,
        wake: Option<&str>,
        about: &About,
    ) -> stoolap::Result<i64> {
        let id = st.next_msg;
        let timed;
        let about = if matches!(about.step.as_deref(), Some("merge.ok" | "review.back")) {
            timed = About { recorded_at: Some(chrono::Utc::now()), ..about.clone() };
            &timed
        } else {
            about
        };
        let report = st.report.post_through(author, kind);
        if let Some((through, message_through)) = report {
            if !st.session.post_report(id, author, kind, body, through, message_through)? {
                return Err(stoolap::Error::internal("this advisor report is already complete"));
            }
            st.report.record_post(id);
        } else if kind == "plan" && about.step.is_some() {
            st.session.post_plan(id, author, body, about)?;
        } else if let Some(change) = open_questions::change(st.person.as_deref(), id, author, kind, body) {
            if st.session.post_with_question(id, author, kind, body, about, change)? {
                self.open_questions_version.fetch_add(1, Ordering::Release);
            }
        } else {
            st.session.post(id, author, kind, body, about)?;
        }
        self.publish_locked(st, author, kind, body, actor, wake, about, report.is_some());
        Ok(id)
    }

    /// Publishes a committed message, then wakes its recipients.
    #[allow(clippy::too_many_arguments)]
    fn publish_locked(
        &self,
        mut st: MutexGuard<'_, State>,
        author: &str,
        kind: &str,
        body: &str,
        actor: Option<&str>,
        wake: Option<&str>,
        about: &About,
        report: bool,
    ) {
        let listener = self.listener.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let (woke, post) = self.published(&mut st, author, kind, body, actor, wake, about, report, listener.is_some());
        drop(st);
        if woke {
            self.wake.notify_all();
        }
        if let (Some(tx), Some(post)) = (listener, post) {
            let _ = tx.send(post);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn published(
        &self,
        st: &mut State,
        author: &str,
        kind: &str,
        body: &str,
        actor: Option<&str>,
        wake: Option<&str>,
        about: &About,
        report: bool,
        listening: bool,
    ) -> (bool, Option<Posted>) {
        let id = st.next_msg;
        st.next_msg += 1;
        if author == SYSTEM && kind == "leave" {
            self.quick_due.store(true, Ordering::Release);
        }
        if author == SYSTEM
            && matches!(kind, "task" | "done" | "review" | "check" | "merge" | "drop" | "leave")
            && !matches!(about.step.as_deref(), Some(crate::store::IDLE_TASK_WAKE | crate::store::IDLE_TASK_ADVISOR))
        {
            self.idle_tasks_due.store(true, Ordering::Release);
        }
        if listening && author == SYSTEM && kind == "task" && wake.is_some() {
            st.idle_tasks.pending_posts.push(id);
        }
        // /stop ends the old work, not the next request from the user.
        if matches!(kind, "say" | "ask") && st.person.as_deref() == Some(author) {
            st.idle_tasks.resume();
        }
        if let Some(said_by) = if author == SYSTEM { actor } else { Some(author) } {
            st.last_said = id;
            st.last_said_by.clear();
            st.last_said_by.push_str(said_by);
        }
        let mut woke = false;
        let mut mentions = Vec::new();
        // collab's own notices name members but are not addressed to them,
        // other than the one it wakes; a name quoted or in code is not addressed
        let directed = kind == "ask";
        let scan = if author == SYSTEM || report || directed { String::new() } else { unquoted(body) };
        let mut named = Vec::new();
        for_each_mention(&scan, |n| named.push(n.to_owned()));
        if report {
            named.extend(st.person.iter().cloned());
        }
        // the person's word that names no member is to everyone: it wakes
        // every wait, and the screen tells each (an @word that is no one's
        // name, as "@types/node", does not make it to no one)
        let to_all = named.iter().any(|n| n == "all");
        let person = author != SYSTEM && (kind == "say" || st.person.as_deref() == Some(author));
        if person && !directed && !named.iter().any(|n| addressed(st, n)) {
            named.push("all".to_owned());
        }
        let mut each = |name: &str| {
            if !mentions.iter().any(|m| m == name) {
                mentions.push(name.to_owned());
            }
            for s in st.agents.iter_mut() {
                if s.name != author && (name == "all" || s.name == name) {
                    s.mentioned = id;
                    woke = true;
                }
            }
        };
        for n in &named {
            each(n);
        }
        if let Some(name) = wake {
            each(name);
        }
        if st.last_said == id {
            let (re, mut tasks) = if crate::store::outside_numbers(kind) { (None, Vec::new()) } else { refs(body) };
            tasks.extend(about.task);
            let by = st.last_said_by.clone();
            if st.said.len() == SAID {
                st.said.pop_front();
            }
            st.said.push_back(Said { id, by, names: mentions.clone(), to_all, re, tasks });
        }
        (woke, listening.then(|| Posted { id, author: author.to_owned(), kind: kind.to_owned(), body: body.to_owned(), mentions, about: about.clone() }))
    }

    /// Blocks until a message after `seen` mentions the agent in `slot`, wait
    /// number `nr` (numbered from 1 per connection) is cancelled, or `timeout`
    /// passes.
    pub fn wait(&self, slot: usize, nr: u64, seen: i64, timeout: Duration) -> Woke {
        let deadline = Instant::now() + timeout;
        let mut st = self.lock();
        // one called while a restart waits ends after a pause, not at once:
        // a member that waits again each time would spin
        let mut pause = st.restarting.then(|| Instant::now() + RESTART_PAUSE.min(timeout));
        loop {
            let s = &st.agents[slot];
            if s.cancelled >= nr || self.is_stopping() {
                return Woke::Cancelled;
            }
            if st.restarting {
                match pause {
                    Some(until) if Instant::now() < until => {
                        st = self.wake.wait_timeout(st, until - Instant::now()).unwrap_or_else(|e| e.into_inner()).0;
                        continue;
                    }
                    _ => return Woke::Restarting,
                }
            }
            pause = None;
            if s.mentioned > seen && !st.paused {
                return Woke::Mentioned;
            }
            let now = Instant::now();
            if now >= deadline {
                return Woke::TimedOut;
            }
            st = self.wake.wait_timeout(st, deadline - now).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// Pauses the members' waits (/pause), or lets them wake with what
    /// mentioned them meanwhile (/resume).
    pub fn set_paused(&self, on: bool) {
        self.lock().paused = on;
        self.wake.notify_all();
    }

    /// A restart waits for every member's turn to end (on), or was given up:
    /// a member in a wait would hold it, so each wait ends meanwhile.
    pub fn set_restarting(&self, on: bool) {
        self.lock().restarting = on;
        self.wake.notify_all();
    }

    /// Whether a restart waits for the members' turns to end.
    pub fn restarting(&self) -> bool {
        self.lock().restarting
    }

    /// Cancels wait number `nr` of the agent in `slot`, and any before it.
    pub fn cancel_wait(&self, slot: usize, nr: u64) {
        let mut st = self.lock();
        let s = &mut st.agents[slot];
        s.cancelled = s.cancelled.max(nr);
        drop(st);
        self.wake.notify_all();
    }

    /// Records that the member in `slot` has read up to message `id`, in
    /// the database too: a collab killed or crashed stores no leave, and
    /// its members would read again all since they joined.
    pub fn set_seen(&self, slot: usize, id: i64) {
        let mut st = self.lock();
        let s = &mut st.agents[slot];
        if id <= s.kept {
            return;
        }
        s.kept = id;
        s.seen = s.seen.max(id);
        let name = s.name.clone();
        if let Err(e) = st.session.set_seen(&name, id) {
            crate::log!("collab: storing @{name}'s read position: {e}");
        }
    }

    /// Records that a wake for the member in `slot` read the messages after
    /// `since` up to `id`, here only: its program has not written the wake
    /// yet. The returned mark stores the position once the write is done,
    /// or sets it back to `since` if the write failed.
    pub fn mark_seen(self: &Arc<Self>, slot: usize, since: i64, id: i64) -> ReadMark {
        self.mark_read(slot, since, id, false)
    }

    /// `mark_seen` for a read of the member's own: the next wake still
    /// reads its messages until the read is written.
    pub fn mark_own_read(self: &Arc<Self>, slot: usize, id: i64) -> ReadMark {
        self.mark_read(slot, 0, id, true)
    }

    fn mark_read(self: &Arc<Self>, slot: usize, from: i64, id: i64, own: bool) -> ReadMark {
        let mut st = self.marks();
        self.mark_read_locked(&mut st, slot, from, id, own)
    }

    fn mark_read_locked(self: &Arc<Self>, st: &mut State, slot: usize, from: i64, id: i64, own: bool) -> ReadMark {
        let s = &mut st.agents[slot];
        if !own {
            s.seen = s.seen.max(id);
        }
        ReadMark { hub: self.clone(), slot, from, to: id, epoch: s.epoch, own, done: false, changes: Vec::new() }
    }

    /// Why member `name` cannot be renamed now, if it cannot: what waits
    /// under its name and would go to it, not to the new one.
    pub fn rename_held(&self, name: &str) -> stoolap::Result<Option<String>> {
        // a change waiting for its review goes with it (rename_member)
        let st = self.lock();
        let checking: Vec<i64> = st.checking.iter().map(|c| c.id).collect();
        st.session.rename_held(name, &checking)
    }

    /// Member `old` is `new` from now on: its rows in the database and
    /// what collab keeps of it here (/rename @old new).
    pub fn rename_member(&self, old: &str, new: &str) -> stoolap::Result<()> {
        self.move_member_name(old, new, false)
    }

    /// Undo a rename that could not save the member files.
    pub(crate) fn undo_rename_member(&self, old: &str, new: &str) -> stoolap::Result<()> {
        self.move_member_name(new, old, true)
    }

    fn move_member_name(&self, old: &str, new: &str, undo: bool) -> stoolap::Result<()> {
        let mut st = self.lock();
        if st.agents.iter().any(|s| s.name == new) {
            return Err(stoolap::Error::internal(format!("@{new} is a member here")));
        }
        let checking: Vec<i64> = st.checking.iter().map(|c| c.id).collect();
        if let Some(why) = st.session.rename_held(old, &checking)? {
            return Err(stoolap::Error::internal(why));
        }
        st.session.rename_member(old, new, undo)?;
        self.open_questions_version.fetch_add(1, Ordering::Release);
        st.session.rename_folded(old, new);
        self.api_spend.rename_member(old, new);
        // its MCP servers' processes are kept by its name
        super::forward::end_member(&self.personal_mcp, old);
        self.moves.revoke(old);
        st.board_ok = false;
        let to = |n: &mut String| {
            if n == old {
                new.clone_into(n);
            }
        };
        for poll in &mut st.open_polls {
            to(&mut poll.author);
            poll.voters.iter_mut().for_each(to);
        }
        st.ready.iter_mut().for_each(|(n, _)| to(n));
        st.approved.iter_mut().for_each(|(n, _)| to(n));
        st.changes.iter_mut().for_each(|c| to(&mut c.1));
        st.agents.iter_mut().for_each(|s| to(&mut s.name));
        st.roles.iter_mut().for_each(|(n, _)| to(n));
        Ok(())
    }

    /// Makes member `name`'s next connection read again the last `back`
    /// messages: it starts a conversation that has not read them.
    pub fn rewind(&self, name: &str, back: i64) {
        let to = (self.lock().next_msg - 1 - back).max(0);
        self.rewind_to(name, to);
    }

    /// Makes member `name`'s next connection read again what came after
    /// message `to` (/rewind: a conversation that had read only that far).
    pub fn rewind_to(&self, name: &str, to: i64) {
        let mut st = self.lock();
        let i = match st.agents.iter().position(|s| s.name == name) {
            Some(i) => i,
            None => {
                st.agents.push(Slot {
                    name: name.to_owned(),
                    online: false,
                    mentioned: 0,
                    cancelled: 0,
                    seen: 0,
                    kept: 0,
                    epoch: 0,
                    rewind: None,
                    doing: String::new(),
                    since: None,
                    warm: None,
                    board: String::new(),
                });
                st.agents.len() - 1
            }
        };
        let s = &mut st.agents[i];
        s.seen = s.seen.min(to);
        s.kept = s.kept.min(to);
        s.epoch += 1;
        s.rewind = Some(to);
    }

    /// Sets the read position a new connection in `slot` starts from: the
    /// stored one, or an earlier one `rewind` asked for. Returns it.
    pub fn start_seen(&self, slot: usize, stored: i64) -> i64 {
        let mut st = self.lock();
        let s = &mut st.agents[slot];
        s.seen = s.rewind.take().map_or(stored, |r| r.min(stored));
        s.kept = s.seen;
        s.epoch += 1;
        s.seen
    }

    /// The last message id the member in `slot` has read, with what wakes
    /// not written yet read for it.
    pub fn seen_at(&self, slot: usize) -> i64 {
        self.marks().agents[slot].seen
    }

    /// The last message id the member in `slot` has read for sure: not
    /// what a wake its program has not written yet read for it.
    pub fn kept_at(&self, slot: usize) -> i64 {
        self.lock().agents[slot].kept
    }

    /// The slot of member `name` while it is connected.
    pub fn online_slot(&self, name: &str) -> Option<usize> {
        self.lock().agents.iter().position(|s| s.name == name && s.online)
    }

    /// Runs `f` on the session to read: unlike `write`, the board stays.
    pub fn read<T>(&self, f: impl FnOnce(&Session) -> T) -> T {
        f(&self.lock().session)
    }

    pub(crate) fn read_until<T>(&self, stop: impl Fn() -> bool, f: impl FnOnce(&Session) -> T) -> Option<T> {
        let st = self.lock_until(&self.state, stop)?;
        Some(f(&st.session))
    }

    /// Read without waiting for the group's session lock.
    pub(crate) fn try_read<T>(&self, f: impl FnOnce(&Session) -> T) -> Option<T> {
        self.try_read_board(|session, _| f(session))
    }

    /// Read the PR labels from the last projection of the board.
    pub(crate) fn try_read_board<T>(&self, f: impl FnOnce(&Session, &Arc<crate::store::PrWaits>) -> T) -> Option<T> {
        let st = match self.state.try_lock() {
            Ok(st) => st,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        Some(f(&st.session, &st.pr_waits))
    }

    /// Whether someone other than `author` wrote last, after message `seen`.
    pub fn said_since(&self, author: &str, seen: i64) -> bool {
        let st = self.lock();
        st.last_said > seen && st.last_said_by != author
    }

    /// The last message id member `name` has read, 0 if it never connected.
    pub fn seen(&self, name: &str) -> i64 {
        self.marks().agents.iter().find(|s| s.name == name).map_or(0, |s| s.seen)
    }

    pub(crate) fn lock_openai_selection(&self, stop: impl Fn() -> bool) -> Option<MutexGuard<'_, Selection>> {
        self.lock_until(&self.openai_selection, stop)
    }

    fn lock_until<'a, T>(&self, lock: &'a Mutex<T>, stop: impl Fn() -> bool) -> Option<MutexGuard<'a, T>> {
        while !self.is_stopping() && !stop() {
            match lock.try_lock() {
                Ok(guard) => return Some(guard),
                Err(std::sync::TryLockError::Poisoned(e)) => return Some(e.into_inner()),
                Err(std::sync::TryLockError::WouldBlock) => {
                    if !self.work_delay(Duration::from_millis(20)) {
                        return None;
                    }
                }
            }
        }
        None
    }

    /// Records what member `name` is doing, for `online`: `since` is when
    /// its turn began, if it is working.
    pub fn set_doing(&self, name: &str, doing: &str, since: Option<Instant>) {
        let mut st = self.lock();
        if let Some(s) = st.agents.iter_mut().find(|s| s.name == name) {
            doing.clone_into(&mut s.doing);
            s.since = since;
        }
    }

    /// Marks that collab fills member `name`'s build target, until
    /// `end_fill`. The flag tells it to stop; None when one runs already.
    pub(crate) fn start_fill(&self, name: &str) -> Option<Arc<AtomicBool>> {
        let filling = &mut self.lock().filling;
        if filling.iter().any(|(who, _)| who == name) {
            return None;
        }
        let stop = Arc::new(AtomicBool::new(false));
        filling.push((name.to_owned(), stop.clone()));
        Some(stop)
    }

    pub(crate) fn end_fill(&self, name: &str) {
        self.lock().filling.retain(|(who, _)| who != name);
    }

    /// /stop: the fills of `names`' build targets end and leave no part.
    pub(crate) fn stop_fills(&self, names: &[String]) {
        let all = names.iter().any(|n| n == "all");
        for (_, stop) in self.lock().filling.iter().filter(|(who, _)| all || names.contains(who)) {
            stop.store(true, Ordering::Release);
        }
    }

    /// Whether member `name`'s turn runs, as the screen saw it last.
    pub fn working(&self, name: &str) -> bool {
        self.lock().agents.iter().any(|s| s.name == name && s.since.is_some())
    }

    /// Records until when member `name`'s prompt cache stays warm: a
    /// review goes to a warm member rather than an as free cold one.
    pub fn set_warm(&self, name: &str, until: Option<Instant>) {
        if let Some(s) = self.lock().agents.iter_mut().find(|s| s.name == name) {
            s.warm = until;
        }
    }

    /// Sets how the members' turns are paid: a review goes to a member on a
    /// plan before an as free other. The TUI sets it when a
    /// member's model, init or login changes, not each frame.
    pub fn set_pays(&self, pays: Vec<(String, Pays)>) {
        self.lock().pays = pays;
    }

    /// The members a subscription plan pays now: the OpenAI ones only while
    /// no API key is selected, read here, when a member is picked, not each
    /// frame.
    pub fn on_plan(&self) -> Vec<String> {
        let openai = !self.api_spend.is_api();
        let plan = |p: Pays| p == Pays::Plan || p == Pays::OpenAi && openai;
        self.lock().pays.iter().filter(|(_, p)| plan(*p)).map(|(n, _)| n.clone()).collect()
    }

    /// The members whose prompt cache is warm now.
    pub fn warm(&self) -> Vec<String> {
        self.warm_at(Instant::now())
    }

    pub(crate) fn warm_at(&self, now: Instant) -> Vec<String> {
        self.lock().agents.iter().filter(|s| s.warm.is_some_and(|w| w > now)).map(|s| s.name.clone()).collect()
    }

    /// Sets the members collab runs: a member that has not started yet
    /// can still be asked to review, and starts when it is woken.
    pub fn set_roster(&self, names: Vec<String>) {
        let mut st = self.lock();
        st.roster = Some(names);
        st.board_ok = false;
        drop(st);
        let _ = self.settle_polls();
    }

    /// Sets the person collab runs the members for: polls wait on their
    /// vote too.
    pub fn set_person(&self, name: &str) {
        let mut st = self.lock();
        st.person = Some(name.to_owned());
        st.board_ok = false;
    }

    /// The person collab runs the members for, if it runs them.
    pub fn person(&self) -> Option<String> {
        self.lock().person.clone()
    }

    /// Sets the messages for the person the screen shows unread.
    pub fn set_unread(&self, ids: &[i64]) {
        ids.clone_into(&mut self.lock().unread);
    }

    /// The messages for the person not read yet on the screen.
    pub fn unread(&self) -> Vec<i64> {
        self.lock().unread.clone()
    }

    /// Whether `name` may join: one of the members collab runs, or anyone
    /// under `collab serve`, where members join on their own.
    pub fn may_join(&self, name: &str) -> bool {
        self.lock().roster.as_ref().is_none_or(|r| r.iter().any(|n| n == name))
    }

    /// The members that can review: the roster, else those online.
    pub fn members(&self) -> Vec<String> {
        voters(&self.lock())
    }

    /// Sets the members' roles, as kept in the data directory.
    pub fn set_roles(&self, roles: Vec<(String, Role)>) {
        self.lock().roles = roles;
    }

    /// Sets member `name`'s role; none takes it away.
    pub fn set_role(&self, name: &str, role: Option<Role>) {
        let mut st = self.lock();
        st.roles.retain(|(n, _)| n != name);
        st.roles.extend(role.map(|r| (name.to_owned(), r)));
    }

    /// The members' roles.
    pub fn roles(&self) -> Vec<(String, Role)> {
        self.lock().roles.clone()
    }

    /// Sets the members that cannot work until the person signs in again.
    pub fn set_signed_out(&self, names: Vec<String>) {
        self.lock().signed_out = names;
    }

    /// The members that cannot work until the person signs in again.
    pub fn signed_out(&self) -> Vec<String> {
        self.lock().signed_out.clone()
    }

    /// Whether one of `by` wrote after message `id` an answer to it (re) or
    /// a post that names `author`; past the last `SAID` messages, yes.
    pub fn answered(&self, id: i64, author: &str, by: &[&str]) -> bool {
        let st = self.lock();
        if st.said.len() == SAID && st.said.front().is_some_and(|m| m.id > id) {
            return true;
        }
        st.said.iter().any(|m| m.id > id && by.contains(&m.by.as_str()) && (m.re == Some(id) || m.names.iter().any(|n| n == author)))
    }

    /// Member `name`'s role, if it has one.
    pub fn role(&self, name: &str) -> Option<Role> {
        role_of(&self.lock().roles, name)
    }

    /// Whether `body` addresses a member or @all, as a post's wake reads it:
    /// an @name quoted, in code or no member's addresses no one.
    pub fn addresses(&self, body: &str) -> bool {
        let scan = unquoted(body);
        let st = self.lock();
        let mut any = false;
        for_each_mention(&scan, |n| any |= addressed(&st, n));
        any
    }

    /// Writes the online agents, comma separated, to `out`, each with its
    /// role and what it is doing if collab runs it: "bob (writer · Bash
    /// cargo test · 2m)". What it does is cut to 40 characters: every
    /// member reads this line in every read.
    pub fn online(&self, out: &mut String) {
        let st = self.lock();
        for (i, s) in st.agents.iter().filter(|s| s.online).enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(&s.name);
            // written straight to `out`, with no part made on its own
            let mut sep = " (";
            if let Some(role) = role_of(&st.roles, &s.name) {
                out.push_str(sep);
                out.push_str(role.name());
                sep = " · ";
            }
            if !s.doing.is_empty() {
                out.push_str(sep);
                match s.doing.char_indices().nth(40) {
                    Some((i, _)) => {
                        out.push_str(&s.doing[..i]);
                        out.push('…');
                    }
                    None => out.push_str(&s.doing),
                }
                sep = " · ";
                if let Some(t) = s.since {
                    out.push_str(sep);
                    write_elapsed(out, t.elapsed());
                }
            }
            if sep != " (" {
                out.push(')');
            }
        }
    }
}

/// A member's role, which the person sets: it changes what collab asks of
/// it. A member with none writes code and reviews it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Woken first for an open task; reviews code only when no one else can.
    Writer,
    /// Reviews code first.
    Reviewer,
    /// Reviews plans first; reviews code and takes open tasks only when no
    /// one else can.
    Advisor,
}

impl Role {
    pub const ALL: [Role; 3] = [Role::Writer, Role::Reviewer, Role::Advisor];

    pub fn name(self) -> &'static str {
        match self {
            Role::Writer => "writer",
            Role::Reviewer => "reviewer",
            Role::Advisor => "advisor",
        }
    }

    pub fn parse(s: &str) -> Option<Role> {
        Role::ALL.into_iter().find(|r| r.name() == s)
    }
}

/// `name`'s role in `roles`.
pub fn role_of(roles: &[(String, Role)], name: &str) -> Option<Role> {
    roles.iter().find(|(n, _)| n == name).map(|&(_, r)| r)
}

/// A time to schedule a task for, in unix seconds, from `now`: "+30m",
/// "+2h", "+1d"; "18:00", today or else tomorrow; "2026-12-08 18:00" (or
/// with a T), local time. None for anything else or a time past.
pub fn parse_due(s: &str, now: chrono::DateTime<chrono::Local>) -> Option<i64> {
    use chrono::{Local, NaiveDateTime, NaiveTime, TimeZone};
    let s = s.trim();
    if let Some(n) = s.strip_prefix('+') {
        let (num, unit) = n.split_at(n.char_indices().last()?.0);
        let secs = match unit {
            "m" => 60,
            "h" => 3600,
            "d" => 86_400,
            _ => return None,
        };
        // past what a date holds is none (+99999999999999d)
        let at = num.parse::<i64>().ok().filter(|&n| n > 0)?.checked_mul(secs)?.checked_add(now.timestamp())?;
        return chrono::DateTime::from_timestamp(at, 0).map(|_| at);
    }
    let at = if let Ok(t) = NaiveTime::parse_from_str(s, "%H:%M") {
        let today = now.date_naive().and_time(t);
        let day = if Local.from_local_datetime(&today).earliest()? > now { today } else { today + chrono::Duration::days(1) };
        Local.from_local_datetime(&day).earliest()?
    } else {
        let d = NaiveDateTime::parse_from_str(&s.replacen('T', " ", 1), "%Y-%m-%d %H:%M").ok()?;
        Local.from_local_datetime(&d).earliest()?
    };
    (at > now).then(|| at.timestamp())
}

/// A duration as the status shows it: "42s", "3m", "1h5m".
pub fn elapsed(d: Duration) -> String {
    let mut out = String::new();
    write_elapsed(&mut out, d);
    out
}

/// Writes `elapsed(d)` to `out`.
fn write_elapsed(out: &mut String, d: Duration) {
    let s = d.as_secs();
    let _ = match s {
        0..60 => write!(out, "{s}s"),
        60..3600 => write!(out, "{}m", s / 60),
        _ => write!(out, "{}h{}m", s / 3600, s % 3600 / 60),
    };
}

/// Calls `f` with each `@name` in `body`: letters, digits, `_` and `-`.
pub fn for_each_mention(body: &str, mut f: impl FnMut(&str)) {
    let b = body.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'@' && (i == 0 || !is_name_byte(b[i - 1])) {
            let start = i + 1;
            let mut end = start;
            while end < b.len() && is_name_byte(b[end]) {
                end += 1;
            }
            if end > start {
                f(&body[start..end]);
            }
            i = end;
        } else {
            i += 1;
        }
    }
}

/// Whether `@n` addresses someone: @all, or a member of the roster when
/// collab runs the members (a /killed one's slot stays), else an agent.
fn addressed(st: &State, n: &str) -> bool {
    n == "all" || st.roster.as_ref().map_or_else(|| st.agents.iter().any(|s| s.name == n), |r| r.iter().any(|m| m == n))
}

/// `body` with what it quotes blanked: each `…`, "…" and “…” that closes, so
/// an @name there (an example, a reply's quote, code) addresses no one. A
/// quote that never closes hides nothing.
fn unquoted(body: &str) -> String {
    // a space for each quote that closes: between two parts
    let mut out = String::with_capacity(body.len());
    let mut first = true;
    for_each_unquoted(body, |part| {
        if !std::mem::take(&mut first) {
            out.push(' ');
        }
        out.push_str(part);
    });
    out
}

/// Each part of `body` that `unquoted` keeps, as a slice of it: the text
/// between the quotes that close, with no copy.
fn for_each_unquoted(body: &str, mut f: impl FnMut(&str)) {
    let (mut start, mut at) = (0, 0);
    while let Some(off) = body[at..].find(['`', '"', '“']) {
        let open = at + off;
        let q = body[open..].chars().next().unwrap_or('"');
        let close = if q == '“' { '”' } else { q };
        let after = open + q.len_utf8();
        match body[after..].find(close) {
            Some(end) => {
                f(&body[start..open]);
                start = after + end + close.len_utf8();
                at = start;
            }
            None => at = after,
        }
    }
    f(&body[start..]);
}

/// Calls `f` with each `@name` in `body` that addresses: none in a quote
/// or code, as the hub reads a post's mentions. It copies nothing, for
/// what runs each frame.
pub(crate) fn for_each_addressed(body: &str, mut f: impl FnMut(&str)) {
    for_each_unquoted(body, |part| for_each_mention(part, &mut f));
}

/// `text` from `me` as a reply to post `id` by `to`, which it names and
/// quotes so its author knows what it answers: `@bob re #12 ("the first
/// words…"): text`. The quote wakes no one: `me`'s name leading it goes,
/// an @ in it too. A member of another project does not get it, so it is not
/// named: `@kite (…)` would wake this group's kite.
pub fn reply(to: &str, id: i64, quoted: &str, me: &str, text: &str) -> String {
    let first = quoted.lines().find(|l| !l.trim().is_empty()).unwrap_or_default();
    let first = first.trim().strip_prefix(&format!("@{me}")).map_or(first, |r| r.trim_start_matches([' ', ',', ':']));
    let quote = cut(own_words(first.trim()), 60).replace('@', "");
    if crate::names::is_foreign(to) { format!("re #{id} (\"{quote}\"): {text}") } else { format!("@{to} re #{id} (\"{quote}\"): {text}") }
}

/// A post's line without the head an answer starts with, `@x re #N ("the
/// quote"): ` or `re://N @x `: a reply to a reply quotes what it said, not
/// the quote before it, so a thread's quotes don't nest.
pub(crate) fn own_words(line: &str) -> &str {
    // the "@x " before a head goes with it
    fn unnamed(s: &str) -> &str {
        s.strip_prefix('@').and_then(|r| r.split_once(' ')).map_or(s, |(_, r)| r.trim_start())
    }
    fn undigit(s: &str) -> &str {
        s.trim_start_matches(|c: char| c.is_ascii_digit())
    }
    let mut s = line;
    if let Some(r) = s.strip_prefix("re://") {
        s = unnamed(undigit(r).trim_start());
    } else if let Some(r) = unnamed(s).strip_prefix("re #")
        && let Some(q) = undigit(r).strip_prefix(" (\"")
    {
        // the quote is cut to 60 cells: its end is the last "): " in reach
        let reach = q.char_indices().nth(66).map_or(q.len(), |(i, _)| i);
        if let Some(i) = q[..reach].rfind("\"): ") {
            s = &q[i + 4..];
        }
    }
    if s.trim().is_empty() { line } else { s.trim() }
}

/// `s` cut to `n` cells, with "…" when cut: a wide character counts its
/// two.
pub fn cut(s: &str, n: usize) -> String {
    use unicode_width::UnicodeWidthChar;
    let mut w = 0;
    match s.char_indices().find(|&(_, c)| {
        w += c.width().unwrap_or(0);
        w > n
    }) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_owned(),
    }
}

/// The members: the roster, else those online.
fn voters(st: &State) -> Vec<String> {
    match &st.roster {
        Some(r) => r.clone(),
        None => st.agents.iter().filter(|s| s.online).map(|s| s.name.clone()).collect(),
    }
}

#[cfg(test)]
mod tests;
