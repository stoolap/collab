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

use super::server::stack::prs::StackPrs;
pub use crate::names::{SYSTEM, is_name_byte, valid_name};
use crate::openai_accounting::Selection;
use crate::platform::paths::MainFlow;
pub use crate::store::About;
use crate::store::{Measured, OpenPoll, ReceiptLine, Session, TaskWait};
pub use crate::text::local_time;

mod board;
mod members;
mod mentions;
mod metrics;
mod open_questions;
mod plan_delegation;
mod polls;
mod posts;
mod questions;
mod quick;
mod read_marks;
mod tasks;
pub use crate::text::cut;
pub use board::BOARD_UNCHANGED;
use members::voters;
pub use members::{Pays, Role, role_of};
use mentions::{addressed, unquoted};
pub(crate) use mentions::{for_each_addressed, own_words};
pub use mentions::{for_each_mention, reply};
pub use posts::Posted;
#[cfg(test)]
use posts::SAID;
use posts::{Said, behind, refs};
pub use questions::QuestionWake;
pub(crate) use quick::{QuickCall, QuickSource, QuickTask, quick_ahead};
pub use read_marks::ReadMark;
use read_marks::Undone;
use tasks::no_followed;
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
pub(crate) use report::{ReportWake, busy, git_ok_within, git_out_within, git_piped, git_text_within, in_head, report_notice};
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
    pub(crate) main_flow: MainFlow,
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
    /// Held by the `collab stack` call that changes a pull request branch.
    pub(crate) stack_build: Mutex<()>,
    /// Held while a merge or a move of the stack changes the main checkout.
    main_checkout: Mutex<()>,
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

struct State {
    session: Session,
    agents: Vec<Slot>,
    /// The task board as `read` shows it, rebuilt after the tasks change.
    board: String,
    board_ok: bool,
    pr_waits: Arc<crate::store::PrWaits>,
    /// The pull requests of the stack flow. Empty in the other flows.
    stack_prs: StackPrs,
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

impl Slot {
    /// The slot of a member that has read nothing.
    fn new(name: &str, online: bool) -> Self {
        Slot {
            name: name.to_owned(),
            online,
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
        }
    }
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

impl Hub {
    pub fn new(session: Session) -> stoolap::Result<Hub> {
        Self::with_main_flow(session, MainFlow::Local)
    }

    /// Whether only GitHub merges: no branch merges into the local main.
    pub(crate) fn pr_main_flow(&self) -> bool {
        self.main_flow == MainFlow::Pr
    }

    pub(crate) fn with_main_flow(session: Session, main_flow: MainFlow) -> stoolap::Result<Hub> {
        session.init_question_deliveries()?;
        let (msg, task, poll) = session.last_ids()?;
        let open_polls = session.poll_cards()?;
        let (mut approved, mut done_at) = (Vec::new(), Vec::new());
        session.commits(&mut approved, &mut done_at)?;
        let report = report::Reports::new(session.last_report_seq()?);
        let idle_tasks = idle_tasks::IdleTasks::recover(&session)?;
        let quick_due = session.has_queued_quick()?;
        Ok(Hub {
            main_flow,
            pr_poll: Default::default(),
            api_spend: Default::default(),
            openai_selection: Default::default(),
            state: Mutex::new(State {
                session,
                agents: Vec::new(),
                board: String::new(),
                board_ok: false,
                pr_waits: Default::default(),
                stack_prs: Default::default(),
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
            stack_build: Mutex::new(()),
            main_checkout: Mutex::new(()),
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

    /// The id the next message gets: it moves with each one written.
    pub fn next_msg(&self) -> i64 {
        self.lock().next_msg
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

    pub(crate) fn lock_openai_selection(&self, stop: impl Fn() -> bool) -> Option<MutexGuard<'_, Selection>> {
        self.lock_until(&self.openai_selection, stop)
    }

    /// Waits until no merge or move of the stack changes the main checkout.
    pub(crate) fn lock_main(&self, stop: impl Fn() -> bool) -> Option<MutexGuard<'_, ()>> {
        self.lock_until(&self.main_checkout, stop)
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

#[cfg(test)]
mod tests;
