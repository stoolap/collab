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

use std::collections::VecDeque;
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub use crate::store::About;
use crate::store::{Measured, Poll, Session};

pub struct Hub {
    state: Mutex<State>,
    pub(crate) api_spend: std::sync::Arc<crate::harness::openai::pricing::Ledger>,
    pub(crate) openai_selection: Mutex<crate::harness::openai::auth::Selection>,
    wake: Condvar,
    /// Gets every message posted (the TUI and the agent manager).
    listener: Mutex<Option<Sender<Posted>>>,
    /// collab is shutting down: members that leave keep what they hold.
    stopping: AtomicBool,
    /// Admission for work that can run after the screen stops.
    work: Mutex<WorkState>,
    drained: Condvar,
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
    checking: Vec<(i64, String, std::time::Instant)>,
    /// The change each task in review shows its reviewer (task, reviewer,
    /// the diff, the git command that shows it, due): due once collab wakes
    /// the reviewer, then its next read carries it, once. Not stored, as
    /// `checking`.
    changes: Vec<(i64, String, String, String, bool)>,
    /// The members collab runs, started or not; none when members join on
    /// their own (`collab serve`).
    roster: Option<Vec<String>>,
    /// The members' roles the person set; one with none has none.
    roles: Vec<(String, Role)>,
    /// The members that cannot work until the person signs in again: none
    /// is picked to review or to take a task (task 1007).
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
    /// Each task's measurements by name, in task and name order: read
    /// whole once, then kept by `add_metric`, the one way a metric is
    /// written, so no frame or turn reads the table again (task 994).
    measured: Option<Vec<Measured>>,
}

struct Slot {
    name: String,
    online: bool,
    /// The last message id that mentions this agent.
    mentioned: i64,
    /// Waits numbered up to this one are cancelled.
    cancelled: u64,
    /// The last message id it has read.
    seen: i64,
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
    /// The message it answers or comes from, and the tasks it names.
    re: Option<i64>,
    tasks: Vec<i64>,
}

/// How many of `Said` are kept: a member further behind is held back by any.
const SAID: usize = 500;

/// The message `text` answers ("re #N", re://N) or a task comes from
/// ("(from #N)"), and the tasks it names ("task N", "part of N"), each
/// as a word of its own.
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
    let tasks = ["task ", "Task ", "part of "].into_iter().flat_map(numbers).map(|(_, n)| n).collect();
    (re, tasks)
}

/// Whether `author`, who has read up to `seen`, must read first what others
/// wrote since: one naming it, answering the message `re`, or naming one of
/// `tasks`. Past what `said` keeps, anything.
fn behind(st: &State, author: &str, seen: i64, re: Option<i64>, tasks: &[i64]) -> bool {
    if st.last_said <= seen || st.last_said_by == author {
        return false;
    }
    if st.said.len() == SAID && st.said.front().is_some_and(|m| m.id > seen) {
        return true;
    }
    st.said.iter().rev().take_while(|m| m.id > seen).any(|m| {
        m.by != author && (m.names.iter().any(|n| n == author || n == "all") || re.is_some() && m.re == re || m.tasks.iter().any(|t| tasks.contains(t)))
    })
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

/// The author of the messages collab writes itself.
pub const SYSTEM: &str = "collab";

/// Every poll's last option; a vote for it says why.
pub const NONE: &str = "None of these";

/// A read's board when it is as the reader's last read gave it.
pub const BOARD_UNCHANGED: &str = "(unchanged since your last read)\n";

impl Hub {
    pub fn new(session: Session) -> stoolap::Result<Hub> {
        let (msg, task, poll) = session.last_ids()?;
        let (mut approved, mut done_at) = (Vec::new(), Vec::new());
        session.commits(&mut approved, &mut done_at)?;
        Ok(Hub {
            api_spend: Default::default(),
            openai_selection: Default::default(),
            state: Mutex::new(State {
                session,
                agents: Vec::new(),
                board: String::new(),
                board_ok: false,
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
                changes: Vec::new(),
                roster: None,
                roles: Vec::new(),
                signed_out: Vec::new(),
                person: None,
                unread: Vec::new(),
                paused: false,
                restarting: false,
                measured: None,
            }),
            wake: Condvar::new(),
            listener: Mutex::new(None),
            stopping: AtomicBool::new(false),
            work: Mutex::new(WorkState::default()),
            drained: Condvar::new(),
        })
    }

    pub fn set_listener(&self, tx: Sender<Posted>) {
        *self.listener.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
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

    /// Read before starting any OpenAI members in this app.
    pub(crate) fn load_api_spend(&self) -> stoolap::Result<()> {
        self.api_spend.replace(self.lock().session.api_spend()?);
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
        let mut st = self.lock();
        // the same work: what it comes from, or a part of the same task
        let (re, mut tasks) = refs(title);
        tasks.extend(parent);
        if behind(&st, author, seen, re, &tasks) {
            return Ok(None);
        }
        st.board_ok = false;
        let id = st.next_task;
        let criteria = (!accept.is_empty()).then(|| accept.join("\n"));
        st.session.add_task(id, title, author, parent, criteria.as_deref())?;
        if let Some((at, owner)) = due {
            st.session.schedule(id, at, owner)?;
        }
        st.next_task += 1;
        body.clear();
        let _ = write!(body, "@{author} added task {id}");
        if let Some(p) = parent {
            let _ = write!(body, " (part of {p})");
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
        Ok(Some(id))
    }

    /// Brings the scheduled tasks due by `now` (unix seconds) on the board:
    /// one held for an owner is claimed by it and wakes it, any other is
    /// open and wakes its author when a member, else everyone: one member
    /// is enough to take it (Fable via semih #7099). Returns how many came on.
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

    /// Opens a poll by `author` and wakes everyone: refused (`None`) like
    /// `add_task` when someone else wrote after message `seen`. `body` is
    /// scratch space for its message. Its last option is always `NONE`,
    /// added if the author did not give it.
    pub fn open_poll(&self, author: &str, question: &str, options: &[&str], seen: i64, body: &mut String) -> stoolap::Result<Option<i64>> {
        let mut st = self.lock();
        if st.last_said > seen && st.last_said_by != author {
            return Ok(None);
        }
        st.board_ok = false;
        let id = st.next_poll;
        let mut options: Vec<&str> = options.iter().copied().filter(|o| !o.eq_ignore_ascii_case(NONE)).collect();
        options.push(NONE);
        st.session.add_poll(id, author, question, &options.join("\n"))?;
        st.next_poll += 1;
        body.clear();
        let _ = write!(body, "@all poll {id}: {question}");
        for (n, o) in options.iter().enumerate() {
            let _ = write!(body, "\n{}. {o}", n + 1);
        }
        let _ = write!(body, "\nVote with vote({id}, option, reason). Votes stay hidden until everyone has voted or @{author} closes it.");
        self.insert_locked(st, author, "poll", body, None, None, &About::default())?;
        Ok(Some(id))
    }

    /// Poll `id`'s options, appended to `out`, when it is open and `voter`
    /// has not voted on it; false otherwise. Reads only: the board stays
    /// cached.
    pub fn ballot(&self, id: i64, voter: &str, out: &mut Vec<String>) -> stoolap::Result<bool> {
        let st = self.lock();
        let Some(poll) = st.session.poll(id)?.filter(|p| p.open) else { return Ok(false) };
        let mut votes = Vec::new();
        st.session.votes(id, &mut votes)?;
        if votes.iter().any(|(v, ..)| v == voter) {
            return Ok(false);
        }
        out.extend(poll.options.lines().map(str::to_owned));
        Ok(true)
    }

    /// `voter`'s vote on poll `id`: `choice` is an option's number or its
    /// text. Says in `out` what happened; false when refused. The vote
    /// that completes the members' closes the poll.
    pub fn vote(&self, id: i64, voter: &str, choice: &str, reason: &str, out: &mut String) -> stoolap::Result<bool> {
        let mut st = self.lock();
        let Some(poll) = st.session.poll(id)? else {
            let _ = write!(out, "there is no poll {id}");
            return Ok(false);
        };
        if !poll.open {
            let _ = write!(out, "poll {id} is closed");
            return Ok(false);
        }
        let options: Vec<&str> = poll.options.lines().collect();
        let picked = match choice.trim().parse::<usize>() {
            Ok(n) if (1..=options.len()).contains(&n) => Some(n - 1),
            _ => options.iter().position(|o| o.eq_ignore_ascii_case(choice.trim())),
        };
        let Some(picked) = picked else {
            let _ = write!(out, "poll {id} has no option {choice:?}; its options:");
            for (n, o) in options.iter().enumerate() {
                let _ = write!(out, " {}. {o}", n + 1);
            }
            return Ok(false);
        };
        if options[picked] == NONE && reason.trim().is_empty() {
            let _ = write!(out, "{NONE} on poll {id} needs a why: say why none fits");
            return Ok(false);
        }
        let mut votes = Vec::new();
        st.session.votes(id, &mut votes)?;
        if votes.iter().any(|(v, ..)| v == voter) {
            let _ = write!(out, "you voted on poll {id} already");
            return Ok(false);
        }
        st.session.add_vote(id, voter, picked as i64, reason)?;
        st.board_ok = false;
        votes.push((voter.to_owned(), picked, reason.to_owned()));
        let voters = poll_voters(&st);
        let voted = voters.iter().filter(|m| votes.iter().any(|(v, ..)| v == *m)).count();
        let _ = write!(out, "voted on poll {id} ({voted} of {} voters)", voters.len());
        if voted == voters.len() {
            out.push_str("; that was the last vote: the poll is closed");
            self.close_locked(st, id, &poll, &votes)?;
        } else {
            out.push_str("; the votes show when it closes");
        }
        Ok(true)
    }

    /// Closes poll `id` before every member voted: its author does, or
    /// the person (`any`). Says in `out` what happened.
    pub fn close_poll(&self, id: i64, who: &str, any: bool, out: &mut String) -> stoolap::Result<bool> {
        let st = self.lock();
        let Some(poll) = st.session.poll(id)? else {
            let _ = write!(out, "there is no poll {id}");
            return Ok(false);
        };
        if !poll.open {
            let _ = write!(out, "poll {id} is closed");
            return Ok(false);
        }
        if !any && poll.author != who {
            let _ = write!(out, "poll {id} is @{}'s: only its author closes it", poll.author);
            return Ok(false);
        }
        let mut votes = Vec::new();
        st.session.votes(id, &mut votes)?;
        let _ = write!(out, "closed poll {id}");
        self.close_locked(st, id, &poll, &votes)?;
        Ok(true)
    }

    /// Closes a poll and posts its result, each option with its votes and
    /// their reasons; wakes its author.
    fn close_locked(&self, mut st: MutexGuard<'_, State>, id: i64, poll: &Poll, votes: &[(String, usize, String)]) -> stoolap::Result<()> {
        st.session.close_poll(id)?;
        st.board_ok = false;
        let mut body = format!("poll {id} closed: {}", poll.question);
        for (n, o) in poll.options.lines().enumerate() {
            let mine: Vec<&(String, usize, String)> = votes.iter().filter(|(_, c, _)| *c == n).collect();
            let _ = write!(body, "\n- {o}: {}", mine.len());
            for (v, _, why) in mine {
                // the person may vote from tern with no why
                let _ = if why.is_empty() { write!(body, "\n  @{v}") } else { write!(body, "\n  @{v}: {why}") };
            }
        }
        self.insert_locked(st, SYSTEM, "poll", &body, None, Some(&poll.author), &About::default())?;
        Ok(())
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
    /// read (tasks 1093, 1094).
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
            let State { session, board, .. } = &mut *st;
            board.clear();
            if session.board(board)? + session.poll_board(&voters, board)? == 0 {
                board.push_str("(none)\n");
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
    }

    /// Inserts a message, records whom it mentions and wakes them.
    pub fn post(&self, author: &str, kind: &str, body: &str) -> stoolap::Result<i64> {
        Ok(self.insert(author, kind, body, i64::MAX, None, None, &About::default())?.expect("never behind"))
    }

    /// `post` with what it is about: a plan from plan mode, its step and reviewer.
    pub fn post_about(&self, author: &str, kind: &str, body: &str, about: &About) -> stoolap::Result<i64> {
        Ok(self.insert(author, kind, body, i64::MAX, None, None, about)?.expect("never behind"))
    }

    /// Takes back `author`'s message `id`: no `read` shows it any more.
    pub fn unpost(&self, id: i64, author: &str) -> stoolap::Result<()> {
        self.lock().session.unpost(id, author)
    }

    /// Like `post`, but writes nothing and returns `None` when someone other
    /// than `author` wrote after message `seen`: the author would answer
    /// without having read it. A new task counts as its author writing, as
    /// someone may have taken the work; collab's other notices (a done, a
    /// review, a claim, a join) do not: a post rarely answers them, and each
    /// refusal sends the whole post again.
    pub fn post_unless_behind(&self, author: &str, kind: &str, body: &str, seen: i64) -> stoolap::Result<Option<i64>> {
        self.insert(author, kind, body, seen, None, None, &About::default())
    }

    /// collab's notice about `about`; it wakes `wake` and holds back no one's post.
    pub fn notice_to(&self, kind: &str, body: &str, wake: Option<&str>, about: About) -> stoolap::Result<i64> {
        Ok(self.insert(SYSTEM, kind, body, i64::MAX, None, wake, &about)?.expect("never behind"))
    }

    #[allow(clippy::too_many_arguments)]
    fn insert(&self, author: &str, kind: &str, body: &str, seen: i64, actor: Option<&str>, wake: Option<&str>, about: &About) -> stoolap::Result<Option<i64>> {
        let st = self.lock();
        let (re, tasks) = refs(body);
        if behind(&st, author, seen, re, &tasks) {
            return Ok(None);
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
        st.session.post(id, author, kind, body, about)?;
        st.next_msg += 1;
        if let Some(said_by) = if author == SYSTEM { actor } else { Some(author) } {
            st.last_said = id;
            st.last_said_by.clear();
            st.last_said_by.push_str(said_by);
        }
        let mut woke = false;
        let listener = self.listener.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut mentions = Vec::new();
        // collab's own notices name members but are not addressed to them,
        // other than the one it wakes; a name quoted or in code is not addressed
        let scan = if author == SYSTEM { String::new() } else { unquoted(body) };
        let mut named = Vec::new();
        for_each_mention(&scan, |n| named.push(n.to_owned()));
        // the person's word that names no member is to everyone: it wakes
        // every wait, and the screen tells each (an @word that is no one's
        // name, as "@types/node", does not make it to no one)
        let person = author != SYSTEM && (kind == "say" || st.person.as_deref() == Some(author));
        if person && !named.iter().any(|n| addressed(&st, n)) {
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
            let (re, mut tasks) = refs(body);
            tasks.extend(about.task);
            let by = st.last_said_by.clone();
            if st.said.len() == SAID {
                st.said.pop_front();
            }
            st.said.push_back(Said { id, by, names: mentions.clone(), re, tasks });
        }
        drop(st);
        if woke {
            self.wake.notify_all();
        }
        if let Some(tx) = listener {
            let _ = tx.send(Posted { id, author: author.to_owned(), kind: kind.to_owned(), body: body.to_owned(), mentions, about: about.clone() });
        }
        Ok(id)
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
    /// its members would read again all since they joined (task 747).
    pub fn set_seen(&self, slot: usize, id: i64) {
        let mut st = self.lock();
        let s = &mut st.agents[slot];
        if id <= s.seen {
            return;
        }
        s.seen = id;
        let name = s.name.clone();
        if let Err(e) = st.session.set_seen(&name, id) {
            crate::log!("collab: storing @{name}'s read position: {e}");
        }
    }

    /// Why member `name` cannot be renamed now, if it cannot: what waits
    /// under its name and would go to it, not to the new one.
    pub fn rename_held(&self, name: &str) -> stoolap::Result<Option<String>> {
        // a change waiting for its review goes with it (rename_member)
        let st = self.lock();
        let checking: Vec<i64> = st.checking.iter().map(|c| c.0).collect();
        st.session.rename_held(name, &checking)
    }

    /// Member `old` is `new` from now on: its rows in the database and
    /// what collab keeps of it here (/rename @old new).
    pub fn rename_member(&self, old: &str, new: &str) -> stoolap::Result<()> {
        let mut st = self.lock();
        if st.agents.iter().any(|s| s.name == new) {
            return Err(stoolap::Error::internal(format!("@{new} is a member here")));
        }
        let checking: Vec<i64> = st.checking.iter().map(|c| c.0).collect();
        if let Some(why) = st.session.rename_held(old, &checking)? {
            return Err(stoolap::Error::internal(why));
        }
        st.session.rename_member(old, new)?;
        st.board_ok = false;
        let to = |n: &mut String| {
            if n == old {
                new.clone_into(n);
            }
        };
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
        s.rewind = Some(to);
    }

    /// Sets the read position a new connection in `slot` starts from: the
    /// stored one, or an earlier one `rewind` asked for. Returns it.
    pub fn start_seen(&self, slot: usize, stored: i64) -> i64 {
        let mut st = self.lock();
        let s = &mut st.agents[slot];
        s.seen = s.rewind.take().map_or(stored, |r| r.min(stored));
        s.seen
    }

    /// The last message id the member in `slot` has read.
    pub fn seen_at(&self, slot: usize) -> i64 {
        self.lock().agents[slot].seen
    }

    /// The slot of member `name` while it is connected.
    pub fn online_slot(&self, name: &str) -> Option<usize> {
        self.lock().agents.iter().position(|s| s.name == name && s.online)
    }

    /// Runs `f` on the session to read: unlike `write`, the board stays.
    pub fn read<T>(&self, f: impl FnOnce(&Session) -> T) -> T {
        f(&self.lock().session)
    }

    /// Whether someone other than `author` wrote last, after message `seen`.
    pub fn said_since(&self, author: &str, seen: i64) -> bool {
        let st = self.lock();
        st.last_said > seen && st.last_said_by != author
    }

    /// The last message id member `name` has read, 0 if it never connected.
    pub fn seen(&self, name: &str) -> i64 {
        self.lock().agents.iter().find(|s| s.name == name).map_or(0, |s| s.seen)
    }

    /// Marks member `name`'s branch ready to merge at `commit`, replacing
    /// an earlier mark.
    pub fn set_ready(&self, name: &str, commit: &str) {
        let mut st = self.lock();
        st.ready.retain(|(n, _)| n != name);
        st.ready.push((name.to_owned(), commit.to_owned()));
    }

    /// The commit member `name` marked ready, if any.
    pub fn ready_at(&self, name: &str) -> Option<String> {
        self.lock().ready.iter().find(|(n, _)| n == name).map(|(_, c)| c.clone())
    }

    /// Drops member `name`'s mark (its branch was merged).
    pub fn clear_ready(&self, name: &str) {
        self.lock().ready.retain(|(n, _)| n != name);
    }

    /// Records that member `name`'s branch was approved at `commit`.
    pub fn set_approved(&self, name: &str, commit: &str) -> stoolap::Result<()> {
        let mut st = self.lock();
        st.session.set_approved(name, commit)?;
        st.approved.retain(|(n, _)| n != name);
        st.approved.push((name.to_owned(), commit.to_owned()));
        Ok(())
    }

    /// Records that task `id` was done with its owner's branch at `commit`.
    pub fn set_done_at(&self, id: i64, commit: &str) -> stoolap::Result<()> {
        let mut st = self.lock();
        st.session.set_done_at(id, commit)?;
        st.done_at.retain(|(t, _)| *t != id);
        st.done_at.push((id, commit.to_owned()));
        Ok(())
    }

    /// Task `id` was done with no commit (Session::done_as kept that): it
    /// has no done commit here either (task 988).
    pub fn forget_done_at(&self, id: i64) {
        self.lock().done_at.retain(|(t, _)| *t != id);
    }

    /// Keeps `diff`, task `id`'s change, and `cmd`, the git command that
    /// shows it, for `reviewer`: its read carries it once `due` (or
    /// `change_due` later), in place of an earlier one.
    pub fn set_change(&self, id: i64, reviewer: &str, diff: String, cmd: String, due: bool) {
        let mut st = self.lock();
        st.changes.retain(|c| c.0 != id);
        st.changes.push((id, reviewer.to_owned(), diff, cmd, due));
    }

    /// Task `id`'s reviewer is woken: its next read carries the change.
    pub fn change_due(&self, id: i64) {
        if let Some(c) = self.lock().changes.iter_mut().find(|c| c.0 == id) {
            c.4 = true;
        }
    }

    /// Task `id` is reviewed or dropped: its change is read by no one.
    pub fn forget_change(&self, id: i64) {
        self.lock().changes.retain(|c| c.0 != id);
    }

    /// The changes due for the member in `slot`, taken: (task, diff, cmd).
    pub fn take_changes(&self, slot: usize) -> Vec<(i64, String, String)> {
        let mut st = self.lock();
        let name = st.agents[slot].name.clone();
        let (due, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut st.changes).into_iter().partition(|c| c.4 && c.1 == name);
        st.changes = rest;
        due.into_iter().map(|(id, _, diff, cmd, _)| (id, diff, cmd)).collect()
    }

    /// The commit of its owner's branch when task `id` was last done.
    pub fn done_at(&self, id: i64) -> Option<String> {
        self.lock().done_at.iter().find(|(t, _)| *t == id).map(|(_, c)| c.clone())
    }

    /// Task `id`'s check of `commit` starts; one of an earlier commit is
    /// then stale.
    pub fn check_start(&self, id: i64, commit: &str) {
        let mut st = self.lock();
        st.checking.retain(|(t, ..)| *t != id);
        st.checking.push((id, commit.to_owned(), std::time::Instant::now()));
    }

    /// Task `id`'s check of `commit` ended: false when it is stale, a later
    /// done having started another.
    pub fn check_end(&self, id: i64, commit: &str) -> bool {
        let mut st = self.lock();
        let at = st.checking.iter().position(|(t, c, _)| *t == id && c == commit);
        at.map(|i| st.checking.remove(i)).is_some()
    }

    /// Whether task `id`'s check still runs.
    pub fn checking(&self, id: i64) -> bool {
        self.lock().checking.iter().any(|(t, ..)| *t == id)
    }

    /// The checks running now: each task and since when.
    pub fn checks(&self) -> Vec<(i64, std::time::Instant)> {
        self.lock().checking.iter().map(|(t, _, at)| (*t, *at)).collect()
    }

    /// The commit of member `name`'s branch last approved, if any.
    pub fn approved_at(&self, name: &str) -> Option<String> {
        self.lock().approved.iter().find(|(n, _)| n == name).map(|(_, c)| c.clone())
    }

    /// The branches marked ready, in the order they were marked.
    pub fn ready(&self) -> Vec<(String, String)> {
        self.lock().ready.clone()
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

    /// Records until when member `name`'s prompt cache stays warm: a
    /// review goes to a warm member rather than an as free cold one.
    pub fn set_warm(&self, name: &str, until: Option<Instant>) {
        if let Some(s) = self.lock().agents.iter_mut().find(|s| s.name == name) {
            s.warm = until;
        }
    }

    /// The members whose prompt cache is warm now.
    pub fn warm(&self) -> Vec<String> {
        let now = Instant::now();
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

    /// Closes the open polls every member has voted on: one whose last
    /// voter-to-be left is not kept waiting for it.
    fn settle_polls(&self) -> stoolap::Result<()> {
        let mut open = Vec::new();
        self.lock().session.open_polls(&mut open)?;
        for id in open {
            let st = self.lock();
            let Some(poll) = st.session.poll(id)?.filter(|p| p.open) else { continue };
            let mut votes = Vec::new();
            st.session.votes(id, &mut votes)?;
            let voters = poll_voters(&st);
            if !voters.is_empty() && voters.iter().all(|m| votes.iter().any(|(v, ..)| v == m)) {
                self.close_locked(st, id, &poll, &votes)?;
            }
        }
        Ok(())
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

/// Unix seconds `at` as local "YYYY-MM-DD HH:MM".
pub fn local_time(at: i64) -> String {
    chrono::DateTime::from_timestamp(at, 0).map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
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
/// an @ in it too.
pub fn reply(to: &str, id: i64, quoted: &str, me: &str, text: &str) -> String {
    let first = quoted.lines().find(|l| !l.trim().is_empty()).unwrap_or_default();
    let first = first.trim().strip_prefix(&format!("@{me}")).map_or(first, |r| r.trim_start_matches([' ', ',', ':']));
    format!("@{to} re #{id} (\"{}\"): {text}", cut(own_words(first.trim()), 60).replace('@', ""))
}

/// A post's line without the head an answer starts with, `@x re #N ("the
/// quote"): ` or `re://N @x `: a reply to a reply quotes what it said, not
/// the quote before it, so a thread's quotes don't nest (semih #6271).
fn own_words(line: &str) -> &str {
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
/// two (Fable #12).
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

pub fn is_name_byte(c: u8) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-'
}

/// A valid agent name: 1 to 32 of `[a-z0-9_-]`, and not the system's.
pub fn valid_name(name: &str) -> bool {
    (1..=32).contains(&name.len()) && name.bytes().all(is_name_byte) && name != SYSTEM && name != "all"
}

/// The members: the roster, else those online.
fn voters(st: &State) -> Vec<String> {
    match &st.roster {
        Some(r) => r.clone(),
        None => st.agents.iter().filter(|s| s.online).map(|s| s.name.clone()).collect(),
    }
}

/// Who a poll waits on: the members, and the person collab runs them for.
fn poll_voters(st: &State) -> Vec<String> {
    let mut v = voters(st);
    v.extend(st.person.clone());
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_message_answers_and_the_tasks_it_names() {
        assert_eq!(refs("@semih re #12 (\"x\"): see task 4 and Task 5"), (Some(12), vec![4, 5]));
        assert_eq!(refs("@alice added task 9 (part of 3): y (from #40)"), (Some(40), vec![9, 3]));
        // as a word of its own
        assert_eq!(refs("more #5, subtask 6"), (None, vec![]));
    }

    fn mentions(body: &str) -> Vec<String> {
        let mut v = Vec::new();
        for_each_mention(body, |n| v.push(n.to_owned()));
        v
    }

    #[test]
    fn parses_mentions() {
        assert_eq!(mentions("@bob can you look? cc @all"), ["bob", "all"]);
        assert_eq!(mentions("mail a@b.com, @ alone, (@carol-2)."), ["carol-2"]);
        assert!(mentions("no mentions").is_empty());
    }

    #[test]
    fn a_quoted_name_addresses_no_one() {
        // the scan that copies nothing reads the same names
        let to = |body: &str| {
            let mut slices = Vec::new();
            for_each_addressed(body, |m| slices.push(m.to_owned()));
            let names = mentions(&unquoted(body));
            assert_eq!(slices, names, "{body}");
            names
        };
        assert_eq!(unquoted("a `b` c \"d"), "a   c \"d");
        // bob #4610: #4529 and #4560 named bob only as an example
        assert_eq!(to("@semih re #4556: kalıyor (\"@semih @bob re #4:\"), kime gittiğini"), ["semih"]);
        assert_eq!(to("`@bob` and “@carol” and ```\n@alice\n``` cc @all"), ["all"]);
        // a reply's quote names its post's author, the reply goes to the person
        assert_eq!(to("@semih re #4 (\"@bob said\"): ok"), ["semih"]);
        // a quote that never closes hides nothing
        assert_eq!(to("a 5\" screen, @bob?"), ["bob"]);
    }

    #[test]
    fn a_members_reply_names_its_post_and_wakes_its_author() {
        // GitHub #1: bob answers the person's post to him, as the person answers one
        let r = reply("semih", 12, "@bob, can you look at @carol's lexer?\nmore", "bob", "done");
        assert_eq!(r, "@semih re #12 (\"can you look at carol's lexer?\"): done");
        assert_eq!(mentions(&unquoted(&r)), ["semih"]);
        // the quote is cut, and an @ the reply's own words write still wakes
        let r = reply("alice", 3, &"x".repeat(80), "bob", "ok, @carol too");
        assert!(r.starts_with(&format!("@alice re #3 (\"{}…\"): ok", "x".repeat(60))), "{r}");
        assert_eq!(mentions(&unquoted(&r)), ["alice", "carol"]);
    }

    #[test]
    fn a_reply_to_a_reply_quotes_its_own_words() {
        // semih #6271: the quotes nested, "re #1074 ("re #1073 ("…
        let first = reply("bob", 1, "hello there", "alice", "first words");
        assert_eq!(reply("alice", 2, &first, "bob", "next"), "@alice re #2 (\"first words\"): next");
        // one written before, its quote nested already
        let old = "@alex re #1075 (\"re #1074 (\"re #1073 (\"re #1072 (\"re #1071 (\"re #1070 (\"claud…\"): Semih, PR is fine";
        assert_eq!(reply("alex", 1076, old, "claude", "ok"), "@alex re #1076 (\"Semih, PR is fine\"): ok");
        // an answer's re://N and its @name go too
        assert_eq!(reply("bob", 7, "re://6 @semih Evet, done", "alice", "ok"), "@bob re #7 (\"Evet, done\"): ok");
        // a post that is only a head is quoted as it is
        assert_eq!(reply("bob", 8, "re #3", "alice", "ok"), "@bob re #8 (\"re #3\"): ok");
    }

    #[test]
    fn a_quoted_name_wakes_no_one() {
        // its own database: memory:// is one the process's tests share
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = Hub::new(Session::new(db).unwrap()).unwrap();
        hub.join("alice");
        hub.join("bob");
        hub.post("alice", "answer", "@semih it keeps \"@semih @bob re #4:\"").unwrap();
        assert!(hub.lock().agents.iter().all(|s| s.mentioned == 0));
        hub.post("alice", "answer", "@bob \"x\"").unwrap();
        assert!(hub.lock().agents.iter().any(|s| s.name == "bob" && s.mentioned > 0));
    }

    #[test]
    fn a_notice_wakes_only_whom_it_is_for() {
        // a done names who sent the task back: its new reviewer alone is
        // woken (task 984)
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = Hub::new(Session::new(db).unwrap()).unwrap();
        for name in ["alice", "bob", "carol"] {
            hub.join(name);
        }
        let body = "@alice finished task 1; @carol reviews it (it was sent back at abc1234 by @bob: read #5 for the findings)";
        hub.notice_to("done", body, Some("carol"), About::of("alice", Some(1), Some("done.check"))).unwrap();
        assert!(hub.lock().agents.iter().all(|s| (s.name == "carol") == (s.mentioned > 0)));
    }

    #[test]
    fn a_renamed_member_keeps_its_tasks_read_and_session_its_posts_stay_as_written() {
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
        let ann = hub.join("ann").unwrap();
        hub.join("bob");
        hub.write(|s| s.join("ann")).unwrap();
        let mut body = String::new();
        let id = hub.add_task("parse", "ann", None, &[], i64::MAX, &mut body).unwrap().unwrap();
        hub.write(|s| s.claim(id, "ann", &mut String::new())).unwrap();
        let said = hub.post("ann", "finding", "a finding").unwrap();
        hub.set_seen(ann, said);
        hub.write(|s| s.save_session("ann", "s-1", None)).unwrap();
        hub.set_approved("ann", "abc").unwrap();
        // bob's name is taken
        assert!(hub.rename_member("ann", "bob").is_err());
        hub.rename_member("ann", "bea").unwrap();
        let mut board = String::new();
        hub.board(&mut board).unwrap();
        assert!(board.contains(&format!("task {id} (@bea) parse")), "{board}");
        assert_eq!(hub.seen("bea"), said);
        assert_eq!(hub.read(|s| s.seen_of("bea")).unwrap(), said);
        assert_eq!(hub.read(|s| s.saved_session("bea")).unwrap(), Some(("s-1".into(), None)));
        assert_eq!(hub.read(|s| s.saved_session("ann")).unwrap(), None);
        assert_eq!(hub.approved_at("bea").as_deref(), Some("abc"));
        let mut rows = db.query("SELECT author FROM messages WHERE id = $1", (said,)).unwrap();
        assert!(rows.advance());
        assert_eq!(rows.current_row().get(0).and_then(stoolap::Value::as_str), Some("ann"));
    }

    #[test]
    fn the_persons_word_to_a_killed_member_is_to_all() {
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = Hub::new(Session::new(db).unwrap()).unwrap();
        hub.join("alice");
        hub.join("carol");
        // /kill carol: its slot stays, the roster drops it
        hub.set_roster(vec!["alice".into()]);
        hub.post("semih", "say", "@carol's branch needs a rebase, who takes it?").unwrap();
        assert!(hub.lock().agents.iter().any(|s| s.name == "alice" && s.mentioned > 0));
    }

    #[test]
    fn a_scheduled_task_waits_off_the_board_then_wakes_its_owner() {
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
        hub.join("alice");
        hub.join("bob");
        let mut body = String::new();
        let id = hub.add_task_due("measure the trial", "semih", None, &[], i64::MAX, Some((1000, Some("bob"))), None, &mut body).unwrap().unwrap();
        assert!(body.contains(", scheduled for ") && body.contains(" for @bob: measure the trial"), "{body}");
        let open = hub.add_task_due("look again", "alice", None, &[], i64::MAX, Some((2000, None)), None, &mut body).unwrap().unwrap();
        // a scheduled part keeps its parent from being finished
        let trial = hub.add_task("the trial", "bob", None, &[], i64::MAX, &mut body).unwrap().unwrap();
        let part = hub.add_task_due("decide", "bob", Some(trial), &[], i64::MAX, Some((9000, Some("bob"))), None, &mut body).unwrap().unwrap();
        let mut left = Vec::new();
        hub.write(|s| s.parts(trial, &mut left)).unwrap();
        assert_eq!(left, [part]);
        // and is not one of its settled parts, which the Tasks panel lists
        // as finished (Fable via semih #7099 §2.6)
        let mut settled = Vec::new();
        hub.settled_parts(trial, &mut settled).unwrap();
        assert!(settled.is_empty(), "{settled:?}");
        let mut board = String::new();
        hub.board(&mut board).unwrap();
        assert!(board.contains(&format!("task {id} (scheduled for {}, @bob) measure the trial", local_time(1000))), "{board}");
        // before its time it stays, and no one is woken; the notice of its
        // adding names bob but is collab's, so wakes no one either
        assert_eq!(hub.fire_due(999).unwrap(), 0);
        assert!(hub.lock().agents.iter().all(|s| s.mentioned == 0));
        let mut title = String::new();
        assert!(matches!(hub.write(|s| s.claim(id, "alice", &mut title)).unwrap(), Some(crate::store::Refusal::Held { .. })));
        // a wrong one is dropped before its time by its author or the
        // member it is held for, no one else
        let wrong = hub.add_task_due("wrong time", "semih", None, &[], i64::MAX, Some((1000, Some("bob"))), None, &mut body).unwrap().unwrap();
        let other = hub.add_task_due("wrong title", "semih", None, &[], i64::MAX, Some((1000, Some("bob"))), None, &mut body).unwrap().unwrap();
        assert!(hub.write(|s| s.drop_task(wrong, "alice", "no", &mut title)).unwrap().is_some());
        assert!(hub.write(|s| s.drop_task(wrong, "semih", "wrong time", &mut title)).unwrap().is_none());
        assert!(hub.write(|s| s.drop_task(other, "bob", "wrong title", &mut title)).unwrap().is_none());
        // at its time: claimed by bob, and bob alone woken
        assert_eq!(hub.fire_due(1500).unwrap(), 1);
        assert!(hub.lock().agents.iter().any(|s| s.name == "bob" && s.mentioned > 0));
        assert!(hub.lock().agents.iter().all(|s| s.name == "bob" || s.mentioned == 0));
        board.clear();
        hub.board(&mut board).unwrap();
        assert!(board.contains(&format!("task {id} (@bob) measure the trial")), "{board}");
        // one past its time when collab starts again comes on at once,
        // open, and wakes its author alone, a member; once only
        let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
        hub.join("alice");
        hub.join("carol");
        assert_eq!(hub.fire_due(5000).unwrap(), 1);
        assert_eq!(hub.fire_due(6000).unwrap(), 0);
        assert!(hub.lock().agents.iter().all(|s| (s.name == "alice") == (s.mentioned > 0)));
        board.clear();
        hub.board(&mut board).unwrap();
        assert!(board.contains(&format!("task {open} (open) look again")), "{board}");
        // one held for a member that left is no one's: it still waits, then
        // comes on open (Fable via semih #7099 §2.5)
        let mut ids = Vec::new();
        hub.write(|s| s.release("bob", &mut ids)).unwrap();
        board.clear();
        hub.board(&mut board).unwrap();
        assert!(board.contains(&format!("task {part} (scheduled for {}) decide", local_time(9000))), "{board}");
        assert_eq!(hub.fire_due(9500).unwrap(), 1);
        board.clear();
        hub.board(&mut board).unwrap();
        assert!(board.contains(&format!("task {part} (open) [part of {trial}] decide")), "{board}");
        // its author bob is no member here, so it wakes everyone
        assert!(hub.lock().agents.iter().all(|s| s.mentioned > 0));
        // and one the person added wakes everyone too
        let hub = Hub::new(Session::new(db).unwrap()).unwrap();
        hub.join("alice");
        hub.join("carol");
        hub.add_task_due("look later", "semih", None, &[], i64::MAX, Some((10_000, None)), None, &mut body).unwrap().unwrap();
        assert_eq!(hub.fire_due(10_500).unwrap(), 1);
        assert!(hub.lock().agents.iter().all(|s| s.mentioned > 0));
    }

    #[test]
    fn times_a_task_is_scheduled_for() {
        use chrono::TimeZone;
        let now = chrono::Local.with_ymd_and_hms(2026, 12, 7, 20, 0, 0).unwrap();
        let at = |y, mo, d, h, mi| chrono::Local.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap().timestamp();
        assert_eq!(parse_due("+30m", now), Some(now.timestamp() + 1800));
        assert_eq!(parse_due("+2h", now), Some(now.timestamp() + 7200));
        assert_eq!(parse_due("+1d", now), Some(now.timestamp() + 86_400));
        // a time of day today, else tomorrow
        assert_eq!(parse_due("21:30", now), Some(at(2026, 12, 7, 21, 30)));
        assert_eq!(parse_due("18:00", now), Some(at(2026, 12, 8, 18, 0)));
        assert_eq!(parse_due("2026-12-08 09:15", now), Some(at(2026, 12, 8, 9, 15)));
        assert_eq!(parse_due("2026-12-08T09:15", now), Some(at(2026, 12, 8, 9, 15)));
        // past, or not a time
        for s in ["2026-12-01 10:00", "+0m", "+5s", "+5ş", "+1ğ", "+m", "tomorrow", "25:00", "", "+99999999999999d", "+9223372036854775807m"] {
            assert_eq!(parse_due(s, now), None, "{s}");
        }
    }

    #[test]
    fn names() {
        assert!(valid_name("alice"));
        assert!(valid_name("rust-dev_2"));
        assert!(!valid_name(""));
        assert!(!valid_name("Alice"));
        assert!(!valid_name("all"));
        assert!(!valid_name(SYSTEM));
        assert!(!valid_name(&"a".repeat(33)));
    }

    #[test]
    fn online_shows_what_each_member_does() {
        let db = stoolap::Database::open("memory://").unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = Hub::new(Session::new(db).unwrap()).unwrap();
        hub.join("alice");
        hub.join("bob");
        hub.join("carol");
        hub.set_doing("alice", "Bash cargo test", Some(Instant::now() - Duration::from_secs(125)));
        hub.set_doing("bob", "idle", None);
        let mut out = String::new();
        hub.online(&mut out);
        assert_eq!(out, "alice (Bash cargo test · 2m), bob (idle), carol");
        // a long command is cut: everyone reads this line in every read
        hub.set_doing("alice", &format!("Bash {}", "ü".repeat(100)), None);
        out.clear();
        hub.online(&mut out);
        assert!(out.starts_with(&format!("alice (Bash {}…), bob", "ü".repeat(35))), "{out}");
        // a member reads its role there
        hub.set_doing("alice", "Bash cargo test", Some(Instant::now() - Duration::from_secs(125)));
        hub.set_role("alice", Some(Role::Writer));
        hub.set_role("bob", Some(Role::Reviewer));
        hub.set_role("carol", Some(Role::Advisor));
        hub.set_role("bob", None);
        out.clear();
        hub.online(&mut out);
        assert_eq!(out, "alice (writer · Bash cargo test · 2m), bob (idle), carol (advisor)");
    }

    /// What one online line costs: every read writes one. `cargo test -q
    /// online_cost -- --ignored --nocapture`, run alone for the allocations.
    #[test]
    #[ignore]
    fn online_cost() {
        let db = stoolap::Database::open("memory://").unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = Hub::new(Session::new(db).unwrap()).unwrap();
        for (name, doing, role) in [("alice", "Bash cargo test", Some(Role::Writer)), ("bob", "idle", Some(Role::Reviewer)), ("carol", "", None)] {
            hub.join(name);
            hub.set_doing(name, doing, Some(Instant::now() - Duration::from_secs(125)));
            hub.set_role(name, role);
        }
        let mut out = String::with_capacity(256);
        let n = 100_000u32;
        let allocs = crate::ALLOCS.load(std::sync::atomic::Ordering::Relaxed);
        let start = Instant::now();
        for _ in 0..n {
            out.clear();
            hub.online(&mut out);
        }
        let took = start.elapsed() / n;
        let allocs = (crate::ALLOCS.load(std::sync::atomic::Ordering::Relaxed) - allocs) as f64 / f64::from(n);
        println!("{out}: {took:?}, {allocs} allocations per call");
    }

    #[test]
    fn approvals_outlive_a_restart() {
        let db = stoolap::Database::open("memory://").unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
        hub.write(|s| s.add_task(1, "t", "alice", None, None)).unwrap();
        hub.set_done_at(1, "c1").unwrap();
        hub.set_approved("alice", "c1").unwrap();
        hub.set_approved("alice", "c2").unwrap();
        drop(hub);
        let hub = Hub::new(Session::new(db).unwrap()).unwrap();
        assert_eq!(hub.done_at(1).as_deref(), Some("c1"));
        assert_eq!(hub.approved_at("alice").as_deref(), Some("c2"));
        assert_eq!(hub.approved_at("bob"), None);
    }

    #[test]
    fn the_measurements_kept_in_memory_are_the_table_s_before_and_after_a_restart() {
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
        let rows = |all: &[Measured]| all.iter().map(|m| (m.task, m.name.clone(), m.first, m.last, m.unit.clone(), m.n, m.values.clone())).collect::<Vec<_>>();
        hub.add_metric(8, "alice", "q6", 12.5, Some("ms"), None, None).unwrap();
        // read once, then kept: a new name, a new task before the others
        // and a value after the first all land where the table has them
        let before = hub.measured(rows).unwrap();
        assert_eq!(before, vec![(8, "q6".into(), 12.5, 12.5, "ms".into(), 1, vec![12.5])]);
        assert_eq!(hub.add_metric(8, "alice", "q6", 9.0, Some("ms"), None, None).unwrap(), (12.5, 2));
        hub.add_metric(8, "alice", "cost", 1.5, Some("$"), None, None).unwrap();
        hub.add_metric(3, "bob", "rows", 40.0, None, None, None).unwrap();
        let kept = hub.measured(rows).unwrap();
        let mut table = Vec::new();
        hub.read(|s| s.metrics(&mut table)).unwrap();
        assert_eq!(kept, rows(&table));
        assert_eq!(kept.iter().map(|m| (m.0, m.1.as_str())).collect::<Vec<_>>(), [(3, "rows"), (8, "cost"), (8, "q6")]);
        assert_eq!(kept[2].6, vec![12.5, 9.0]);
        // a restart's first read has every one of them
        drop(hub);
        let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
        assert_eq!(hub.measured(rows).unwrap(), kept);
        // a write that fails may have landed in part: the kept copy goes,
        // and the next read is the table's
        db.execute("DROP TABLE metrics", ()).unwrap();
        assert!(hub.add_metric(8, "alice", "q6", 7.0, Some("ms"), None, None).is_err());
        assert!(hub.lock().measured.is_none());
        crate::store::init_schema(&db).unwrap();
        db.execute("INSERT INTO metrics (task, author, name, value) VALUES (5, 'bob', 'rows', 2.0)", ()).unwrap();
        assert_eq!(hub.measured(rows).unwrap(), vec![(5, "rows".into(), 2.0, 2.0, String::new(), 1, vec![2.0])]);
    }

    #[test]
    fn a_members_spend_and_contexts_outlive_a_restart() {
        // its own: "memory://" is one database the whole process shares,
        // and another test's turns would be read with these
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
        let mut a = crate::agents::Agent::new("alice", std::env::temp_dir(), None, None);
        a.context = 40_000;
        a.on_turn_end(1.5, 0);
        hub.write(|s| s.add_turn("alice", a.cost(), a.base(), a.context, [0; 4])).unwrap();
        // a turn with no context known yet adds no point to the line
        a.context = 0;
        a.on_turn_end(2.25, 0);
        hub.write(|s| s.add_turn("alice", a.cost(), a.base(), a.context, [0; 4])).unwrap();
        hub.write(|s| s.add_turn("bob", 9.0, 0.0, 5_000, [0; 4])).unwrap();
        drop(hub);
        let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
        let mut a = crate::agents::Agent::new("alice", std::env::temp_dir(), None, None);
        let base = hub.write(|s| s.turn_base("alice")).unwrap();
        a.carry(&hub.write(|s| s.turns("alice", crate::agents::CONTEXTS)).unwrap(), base);
        assert_eq!((a.cost(), a.base(), a.contexts.clone()), (2.25, 0.0, vec![40_000]));
        // its resumed session reports its spend from the session's start,
        // the $2.25 before the restart included: not added again (#6834)
        a.on_turn_end(2.75, 0);
        assert_eq!(a.cost(), 2.75);
        // a turn kept before the base was has none: all it spent counts as
        // sessions left
        db.execute("INSERT INTO turns (name, cost, context) VALUES ('carol', 4.0, 0)", ()).unwrap();
        assert_eq!(hub.write(|s| s.turn_base("carol")).unwrap(), None);
        let mut c = crate::agents::Agent::new("carol", std::env::temp_dir(), None, None);
        c.carry(&[(4.0, 0)], None);
        assert_eq!((c.cost(), c.base()), (4.0, 4.0));
        // its session's first report holds that $4 again, and adds nothing
        c.on_turn_end(4.25, 0);
        assert_eq!(c.cost(), 4.0);
        c.on_turn_end(4.5, 0);
        assert_eq!(c.cost(), 4.25);
        // only the last n are read
        assert_eq!(hub.write(|s| s.turns("alice", 1)).unwrap(), vec![(2.25, 0)]);
        assert_eq!(hub.write(|s| s.turns("dave", 5)).unwrap(), vec![]);
        assert_eq!(hub.write(|s| s.turn_base("dave")).unwrap(), None);
    }

    #[test]
    fn the_groups_spend_is_summed_by_day() {
        use chrono::{Days, Local, TimeZone};
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let noon = |back: u64| Local.from_local_datetime(&(Local::now().date_naive() - Days::new(back)).and_hms_opt(12, 0, 0).unwrap()).unwrap().to_utc();
        let turn = |name: &str, cost: f64, back: u64| {
            db.execute("INSERT INTO turns (name, cost, context, at) VALUES ($1, $2, 0, $3)", (name, cost, noon(back))).unwrap();
        };
        // alice's first turn, older than the days shown, counts none but
        // is what her next turn's spend is reckoned from
        turn("alice", 10.0, 20);
        turn("alice", 12.0, 1);
        turn("alice", 12.5, 0);
        // bob's first turn counts none: its cost is all he spent before
        turn("bob", 3.0, 1);
        turn("bob", 4.0, 0);
        // carol removed and added again starts at $0: that turn counts none,
        // as a first turn, not a negative day
        turn("carol", 5.0, 1);
        turn("carol", 0.25, 0);
        turn("carol", 1.0, 0);
        // dave's process, killed, resumes its session at a cost it saved
        // before: the drop is no day's spend, what it spends after is
        // (semih #7951: each restart counted a member's whole $90)
        turn("dave", 90.0, 1);
        turn("dave", 91.0, 0);
        turn("dave", 88.0, 0);
        turn("dave", 89.0, 0);
        let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
        assert_eq!(hub.write(|s| s.days(3)).unwrap(), vec![0.0, 2.0, 4.25]);
        // a turn kept now gives its spend as days counts it, which the
        // Spend sheet adds to today's (task 1001)
        let add = |name: &str, cost: f64| hub.write(|s| s.add_turn(name, cost, 0.0, 0, [0; 4])).unwrap();
        assert_eq!(add("dave", 90.5), 1.5);
        assert_eq!(add("carol", 0.5), 0.0);
        assert_eq!(add("erin", 7.0), 0.0);
        assert_eq!(hub.write(|s| s.days(3)).unwrap(), vec![0.0, 2.0, 5.75]);
    }

    #[test]
    fn a_change_is_read_once_due_and_never_once_reviewed() {
        // its own database: memory:// is one the process's tests share
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = Hub::new(Session::new(db).unwrap()).unwrap();
        let bob = hub.join("bob").unwrap();
        hub.set_change(1, "bob", "d1".into(), "c1".into(), false);
        hub.set_change(2, "bob", "d2".into(), "c2".into(), false);
        // not due till its reviewer is woken
        assert!(hub.take_changes(bob).is_empty());
        hub.change_due(1);
        assert_eq!(hub.take_changes(bob), [(1, "d1".to_owned(), "c1".to_owned())]);
        assert!(hub.take_changes(bob).is_empty());
        // reviewed (or dropped) before its wake: gone
        hub.forget_change(2);
        hub.change_due(2);
        assert!(hub.take_changes(bob).is_empty());
    }

    #[test]
    fn a_pause_keeps_a_mentioned_wait_blocked_until_resume() {
        let db = stoolap::Database::open("memory://").unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = std::sync::Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
        let slot = hub.join("alice").unwrap();
        hub.join("bob");
        hub.set_paused(true);
        let waiter = {
            let hub = hub.clone();
            std::thread::spawn(move || hub.wait(slot, 1, 0, Duration::from_secs(10)))
        };
        hub.post("bob", "say", "@alice look").unwrap();
        // mentioned, but paused: it does not return
        std::thread::sleep(Duration::from_millis(200));
        assert!(!waiter.is_finished());
        hub.set_paused(false);
        assert!(matches!(waiter.join().unwrap(), Woke::Mentioned));
    }

    #[test]
    fn a_waiting_restart_ends_the_waits() {
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = std::sync::Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
        let slot = hub.join("alice").unwrap();
        let waiter = {
            let hub = hub.clone();
            std::thread::spawn(move || hub.wait(slot, 1, 0, Duration::from_secs(10)))
        };
        std::thread::sleep(Duration::from_millis(100));
        assert!(!waiter.is_finished());
        // the restart waits on her turn: her wait ends now, and one she
        // calls meanwhile does too
        hub.set_restarting(true);
        assert!(matches!(waiter.join().unwrap(), Woke::Restarting));
        // ... after a pause, so one that waits again does not spin
        let at = Instant::now();
        assert!(matches!(hub.wait(slot, 2, 0, Duration::from_millis(300)), Woke::Restarting));
        assert!(at.elapsed() >= Duration::from_millis(300));
        // given up, a wait waits again
        hub.set_restarting(false);
        assert!(matches!(hub.wait(slot, 3, 0, Duration::from_millis(50)), Woke::TimedOut));
    }

    #[test]
    fn durations() {
        assert_eq!(elapsed(Duration::from_secs(42)), "42s");
        assert_eq!(elapsed(Duration::from_secs(185)), "3m");
        assert_eq!(elapsed(Duration::from_secs(3900)), "1h5m");
    }
}
