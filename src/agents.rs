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

//! The members collab runs: one headless Claude Code process each
//! (`claude -p`, stream-json both ways), in its own git worktree.
//!
//! A process starts on the member's first message. Its output is turned into
//! `AgentEvent`s on a reader thread; everything written to it (messages,
//! permission answers, interrupts) is written from the UI thread.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::harness::{self, Answer, Harness, Kind};
use crate::platform::paths::{Paths, Pick};
use crate::runtime::hub::{Hub, MemberActivity, MemberState, QuestionWake, ReadMark};
use crate::runtime::member::{AgentEvent, Init, Job, RequestState};
use crate::runtime::wake::{COMPACTING, READ_FIRST, is_question_reply, woken};

mod launch;

#[cfg(all(test, unix))]
pub(crate) use launch::FAKE_OPENAI;
#[cfg(test)]
pub(crate) use launch::STARTS;
pub use launch::{keep_renamed, kept_renamed};

/// The group's permission mode out of plan mode: the one collab was
/// started with, else auto.
fn base_mode(opts: &Options) -> &str {
    opts.permission_mode.as_deref().unwrap_or("auto")
}

/// How many turns' contexts a member keeps, for the Spend sheet's line.
pub const CONTEXTS: usize = 200;

/// The display text for one measured request, reused until its age changes.
pub(crate) struct CacheLine {
    pub sample: (u64, u64, i64),
    pub minutes: i64,
    pub text: String,
}

pub struct Options {
    pub model: Option<String>,
    pub permission_mode: Option<String>,
    /// The user's name in the group.
    pub human: String,
    /// Members that continue an existing Claude Code session: name, session id.
    pub resume: Vec<(String, String)>,
    /// The group's session name, given with /rename.
    pub name: Option<String>,
    /// The group's hub, for a member in collab's own process (OpenAI).
    pub hub: Option<Arc<Hub>>,
}

/// Who asked for a /context.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextFor {
    Person,
    /// Collab by itself.
    Collab,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// No process yet: it starts on the first message.
    NotStarted,
    Idle,
    Working,
    /// Waiting for the user to answer a permission request.
    Asking,
    Exited,
}
pub(crate) type SkillCatalog = Arc<[(String, String)]>;
/// A message a member was told, as a point to rewind to: its conversation
/// just before it.
pub struct Turn {
    pub text: String,
    /// When it was told, "HH:MM".
    pub at: String,
    /// The last group message it had read then.
    pub seen: i64,
    /// Its last reply before it, where the forked conversation ends.
    pub uuid: String,
}
/// How many side questions (/btw) a member's next one carries.
pub const SIDE: usize = 3;

pub struct Agent {
    pub name: String,
    pub dir: PathBuf,
    pub status: Status,
    pub steer_continues: bool,
    pub steering: Vec<i64>,
    pub project_blocked: Option<(Kind, crate::trust::Blocked)>,
    /// The tool the current turn runs, for the status line.
    pub doing: Option<String>,
    pub(crate) doing_tool: Option<ToolStyle>,
    /// When what it does began, when that is not its turn: a compaction.
    /// Until it ends, no tool takes `doing`'s place.
    pub doing_since: Option<Instant>,
    pub api_attempt: Option<Instant>,
    pub api_wait: Option<(Instant, u64, String)>,
    pub request_state: Option<(Instant, RequestState)>,
    /// When the current turn began.
    pub since: Option<Instant>,
    /// Its spend in all and the last request counted (`tokens_to`) as the
    /// current turn began: its receipt counts from them.
    pub turn_from: (f64, i64),
    /// The tokens its context holds, and the model's context size (0 until a
    /// turn ends).
    pub context: u64,
    pub window: u64,
    /// The context size its own /context gave for the model it runs, 0 when
    /// none did: Claude Code compacts by it, where a turn's end gives the
    /// model's largest.
    pub told_window: u64,
    /// Its floor: the context of its first reply after its last compaction,
    /// the summary and the fixed part (system prompt, tools), which a
    /// compaction does not make smaller. None until one is seen; due from
    /// a compaction until its next reply gives it.
    pub floor: Option<u64>,
    pub floor_due: bool,
    /// Its context at each turn's end since collab started, the last
    /// CONTEXTS of them: a compaction is a drop.
    pub contexts: Vec<u64>,
    /// Its prompt cache: when a reply last read or wrote it, and how long
    /// it lasts from then.
    pub cache: Option<(Instant, Duration)>,
    /// The shells it runs in the background; its process ending ends them.
    pub jobs: Vec<Job>,
    /// The long runs of its shell calls that are no background job's
    /// (`App::update_runs`). They count nowhere as background work.
    pub runs: Vec<Job>,
    /// A native member's job ended since collab last woke it for one: its
    /// end waits for its next request, or a turn of its own once it is idle.
    pub jobs_due: bool,
    /// Its plan as its last TodoWrite left it: "2/5 · Running the tests",
    /// the item it works on after the count of those done.
    pub plan: Option<String>,
    /// What its process said of itself as it started.
    pub init: Option<Init>,
    /// Skill names and descriptions from this process. None until it reports.
    pub(crate) skills: Option<SkillCatalog>,
    /// How its process's login pays, as `claude auth status` said; Unknown
    /// until it says.
    pub login: crate::store::Paid,
    /// Messages for the next turn, sent when the current one ends, with the
    /// id of the group message each is about.
    pub queue: Vec<(i64, String)>,
    /// Taken out of the group with /kill: not woken, not shown.
    pub removed: bool,
    /// Its calls running, by id, as the loop guard compares them.
    pub calls: HashMap<String, String>,
    /// The call it last finished, its result without digits, and how many
    /// times in a row it made that call with that result.
    pub repeat: Option<(String, String, u32)>,
    /// The tasks it holds that are over their budget, with what each cost.
    pub over: Vec<(i64, f64)>,
    /// An OpenAI member's requests and their tokens in its session: how
    /// many, input, cached and output, as openai_requests holds them after
    /// its last request.
    pub tokens: [u64; 4],
    /// The session `tokens` count and its last request's id: a request
    /// reads only the rows after it.
    pub tokens_to: Option<(String, i64)>,
    /// An OpenAI member's last answered request of its conversation: input,
    /// cached, output and reasoning tokens.
    pub last: [u64; 4],
    /// When that request ended, in Unix milliseconds.
    pub last_at: Option<i64>,
    pub(crate) cache_line: RefCell<Option<CacheLine>>,
    /// Whether that request was a compaction.
    pub last_compact: bool,
    /// An OpenAI session's kept prompt in estimated tokens: its system
    /// prompt, AGENTS.md, skills and tools.
    pub prompt_tokens: Option<(String, [u64; 4])>,
    /// What the turn under way used so far, as `AgentEvent::Used` says:
    /// requests, input, cached and output tokens.
    pub used: [u64; 4],
    pub(crate) subagent_used: Option<[u64; 3]>,
    /// ACP may end a compaction without reporting any token counts.
    pub compaction_usage_reported: bool,
    /// Dollars spent in the sessions it left.
    cost_before: f64,
    /// Dollars its session reported: a process that resumes or forks a
    /// session counts from that session's start, earlier processes' spend
    /// included.
    cost_now: f64,
    /// The active harness's reported USD, separate from historical task accounting.
    pub(crate) reported_usd: Option<f64>,
    /// Carried on from a turn kept with no base: what its session spent
    /// before is in `cost_before` already, so its first report adds nothing.
    base_unknown: bool,
    /// Of its dollars, what a Claude member spent on the API in all, from
    /// its turns kept since `turns.api` was added.
    pub api_spent: f64,
    /// How it paid as its turn now running started, Mixed after a change
    /// in it; none with no turn started.
    pub paid_from: Option<crate::store::Paid>,
    /// What its turns' use is kept under, as its harness last said; none:
    /// its harness's provider.
    pub turn_provider: Option<String>,
    proc: Option<Box<dyn Harness>>,
    /// The session of an earlier process, continued by the next one.
    pub session: Option<String>,
    /// A session from outside collab this member was forked from.
    pub origin: Option<String>,
    /// What it was told in this collab's run, oldest first, and its last
    /// reply's uuid so far: /rewind's points.
    pub turns: Vec<Turn>,
    pub last_reply: String,
    /// The next process forks `session` at this reply (/rewind), and is
    /// told this note first once the one running ends.
    pub rewind_at: Option<String>,
    pub rewound: Option<String>,
    /// Its own model (/model), over collab's --model; none: that one.
    pub model: Option<String>,
    /// Its effort now: its own (/effort), or its task's on `auto`; none:
    /// Claude Code's default.
    pub effort: Option<String>,
    /// `/effort @name auto`: collab sets `effort` by the task it holds.
    pub auto_effort: bool,
    /// The task that sets `effort` on `auto`.
    pub effort_task: Option<i64>,
    /// The effort its turn runs at, for a program that takes a new one in a
    /// turn only with a message.
    turn_effort: Option<String>,
    /// Its speed mode (/fast, /ultrafast); none: the standard speed.
    pub speed: Option<harness::Speed>,
    /// The mode went on while a turn ran, which can still say it is off.
    pub speed_due: bool,
    /// Its side thread (/btw): the last `SIDE` side questions and their
    /// answers, oldest first, which the next side question carries.
    pub side: Vec<(String, String)>,
    /// Whether the process goes on with `session` and has not yet said it
    /// could: if it ends first, the session is gone.
    pub resuming: bool,
    /// The message the process was started with, to send it again to a new
    /// session if the resume fails.
    pub first: Option<String>,
    /// Started for a wake that waits in `queue` until its collab server
    /// joins, so the wake can carry its read.
    pub joining: Option<Instant>,
    /// The ChatGPT plan's usage limit stopped its last turn: what comes
    /// waits in `queue` until the person chooses Retry.
    pub limited: bool,
    /// The status of `AgentEvent::FailStatus`, until its turn's end
    /// takes it.
    pub fail_status: Option<u16>,
    /// The person's posts told to it and not yet sent, each with the
    /// person: the turn that carries one may end with a guess at their
    /// next message.
    pub asked: Vec<(i64, String)>,
    /// Whether its next message, collab's own word, carries its read too
    /// (a restart's wake), or else asks for one.
    pub read_due: bool,
    /// Whether the brief still has to ride on the next message: a continued
    /// session may keep the system prompt it began with.
    brief_due: bool,
    brief_note: String,
    /// A /compact waits for the turn running to end.
    compact_due: bool,
    /// The compaction asked or waiting is collab's own, not the person's:
    /// a session that cannot take it skips it without a word.
    pub compact_auto: bool,
    /// A /clear waits for the turn running to end.
    pub clear_due: bool,
    /// Its turn is a /compact: neither its end nor a merge on the way
    /// compacts it again.
    pub compacting: bool,
    /// The session it continues began with another system prompt or tool
    /// list than this process's, which a resumed session keeps until a
    /// compaction takes this one.
    pub prompt_stale: bool,
    /// This process's system prompt and tool list, as `prompt_stale`
    /// compares them.
    prompt: String,
    /// An advisor's designs that woke it and wait for an answer: id and
    /// author. Kept in memory only: a restart forgets them.
    pub designs: Vec<(i64, String)>,
    /// A /context waits for the turn running to end, and for whom.
    context_due: Option<ContextFor>,
    /// Its turn is a /context: its reply is read into the sheet, not the
    /// stream.
    pub context_asked: bool,
    /// Whom each /context sent and not yet answered is for, oldest first. A
    /// turn's end leaves them: a reply can come after it.
    pub context_replies: VecDeque<ContextFor>,
    /// Its turn was interrupted (/stop, a steer): its end is no failure.
    pub stopped: bool,
    /// Its plan from plan mode waits for its review and the user's
    /// approval: a process starts in plan mode until then.
    pub planning: bool,
    /// The cancelled turn remains barred from posting plans until the next send.
    pub(crate) cancelled_plan_turn: Option<Instant>,
    /// Its plan_mode call that waits for its result: only a call that
    /// succeeds puts it in plan mode.
    pub plan_call: Option<String>,
    /// Its process ended with no stop from collab or the person (a crash,
    /// a kill from outside): an error, not a stop.
    pub crashed: bool,
    /// collab stopped its process, and that one's `Exited` has not come:
    /// it may still hold the member's place in the group. What comes waits
    /// in `queue` for that end.
    pub ending: bool,
    /// The person signed out of its provider: it does nothing until they
    /// sign in again, and what comes for it waits.
    pub signed_out: bool,
    /// What its process runs, as its model said when it started.
    pub harness: Kind,
    /// The name it had until /rename: its next start tells it, once.
    pub renamed_from: Option<String>,
}

impl MemberState for Agent {
    fn activity(&self) -> MemberActivity<'_> {
        MemberActivity {
            name: &self.name,
            removed: self.removed,
            idle: self.status == Status::Idle,
            stopped: self.stopped,
            planning: self.planning,
            limited: self.limited,
            signed_out: self.signed_out,
            queued: self.has_queued_posts(),
            read_due: self.read_due,
        }
    }

    #[inline(always)]
    fn is_busy(&self) -> bool {
        !self.removed && (matches!(self.status, Status::Working | Status::Asking) || self.joining.is_some() || self.compacting)
    }

    #[inline(always)]
    fn has_jobs(&self) -> bool {
        !self.removed && !self.jobs.is_empty()
    }

    #[inline(always)]
    fn has_queued_posts(&self) -> bool {
        !self.queue.is_empty()
    }
}

impl Agent {
    /// What the screens list under it: its background jobs, then its runs.
    pub(crate) fn job_rows(&self) -> impl Iterator<Item = &Job> {
        self.jobs.iter().chain(&self.runs)
    }

    /// A member that goes on with its own `session`, or else with a copy of
    /// `origin` (so the original stays as it is), or else starts anew.
    pub fn new(name: &str, dir: PathBuf, origin: Option<String>, session: Option<String>) -> Agent {
        Agent {
            session,
            origin,
            turns: Vec::new(),
            last_reply: String::new(),
            rewind_at: None,
            rewound: None,
            model: None,
            effort: None,
            auto_effort: false,
            effort_task: None,
            turn_effort: None,
            speed: None,
            speed_due: false,
            side: Vec::new(),
            resuming: false,
            first: None,
            joining: None,
            limited: false,
            fail_status: None,
            asked: Vec::new(),
            read_due: false,
            brief_due: false,
            compact_due: false,
            compact_auto: false,
            clear_due: false,
            compacting: false,
            prompt_stale: false,
            prompt: String::new(),
            designs: Vec::new(),
            context_due: None,
            context_asked: false,
            context_replies: VecDeque::new(),
            stopped: false,
            planning: false,
            cancelled_plan_turn: None,
            plan_call: None,
            crashed: false,
            ending: false,
            signed_out: false,
            harness: Kind::default(),
            renamed_from: None,
            removed: false,
            calls: HashMap::new(),
            repeat: None,
            over: Vec::new(),
            brief_note: String::new(),
            name: name.to_owned(),
            dir,
            status: Status::NotStarted,
            steer_continues: false,
            steering: Vec::new(),
            project_blocked: None,
            doing: None,
            doing_tool: None,
            doing_since: None,
            api_attempt: None,
            api_wait: None,
            request_state: None,
            since: None,
            turn_from: (0.0, 0),
            context: 0,
            window: 0,
            told_window: 0,
            floor: None,
            floor_due: false,
            contexts: Vec::new(),
            cache: None,
            jobs: Vec::new(),
            runs: Vec::new(),
            jobs_due: false,
            plan: None,
            init: None,
            skills: None,
            login: crate::store::Paid::Unknown,
            queue: Vec::new(),
            tokens: [0; 4],
            tokens_to: None,
            last: [0; 4],
            last_at: None,
            cache_line: RefCell::new(None),
            last_compact: false,
            prompt_tokens: None,
            used: [0; 4],
            subagent_used: None,
            compaction_usage_reported: false,
            cost_before: 0.0,
            cost_now: 0.0,
            reported_usd: None,
            base_unknown: false,
            api_spent: 0.0,
            paid_from: None,
            turn_provider: None,
            proc: None,
        }
    }

    pub fn cost(&self) -> f64 {
        self.cost_before + self.cost_now
    }

    /// What it spent in the sessions it left, kept with each turn.
    pub fn base(&self) -> f64 {
        self.cost_before
    }

    /// Carries on from its turns before a restart, oldest first (each its
    /// spend in all and its context), and the last one's `base`: the rest
    /// is its session's, which that session reports again when resumed.
    /// With no base kept, all of it counts as sessions it left, and its
    /// session's first report, which holds it again, adds nothing.
    pub fn carry(&mut self, turns: &[(f64, u64)], base: Option<f64>) {
        let cost = turns.last().map_or(0.0, |t| t.0);
        self.cost_before = base.unwrap_or(cost);
        self.cost_now = cost - self.cost_before;
        self.base_unknown = base.is_none() && !turns.is_empty();
        self.contexts = turns.iter().map(|t| t.1).filter(|&c| c > 0).collect();
    }

    /// Whether its last calls were one call with one result, LOOP times or
    /// more.
    pub fn looping(&self) -> bool {
        self.repeat.as_ref().is_some_and(|r| r.2 >= crate::rules::LOOP)
    }

    pub(crate) fn offer_advisor_quick(&self, text: &mut String) {
        crate::runtime::wake::offer_advisor_quick(text, || self.proc.as_ref().is_some_and(|proc| proc.quick_tasks()));
    }

    /// Sends `text` as the member's next message: now if it is idle (starting
    /// its process if need be), else when its turn ends. A message's wake
    /// that starts the process waits for its collab server (`joining`).
    pub fn tell(&mut self, about: i64, text: String, paths: &Paths, opts: &Options, ix: usize, tx: &Sender<(usize, AgentEvent)>) -> io::Result<()> {
        self.tell_wake(about, text, paths, opts, ix, tx, None, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn tell_wake(
        &mut self,
        about: i64,
        text: String,
        paths: &Paths,
        opts: &Options,
        ix: usize,
        tx: &Sender<(usize, AgentEvent)>,
        wake: Option<QuestionWake>,
        read: Option<ReadMark>,
    ) -> io::Result<()> {
        // a wake queued here is not written: `read`, dropped, leaves its
        // messages unread
        match self.status {
            _ if self.ending => {
                self.queue.push((about, text));
                Ok(())
            }
            Status::Working | Status::Asking => {
                self.queue.push((about, text));
                Ok(())
            }
            Status::Idle if self.joining.is_some() || self.limited => {
                self.queue.push((about, text));
                Ok(())
            }
            Status::NotStarted | Status::Exited => {
                self.start(paths, opts, ix, tx)?;
                if about > 0 || self.read_due {
                    self.joining = Some(Instant::now());
                }
                if self.joining.is_some() || self.limited {
                    self.queue.push((about, text));
                    return Ok(());
                }
                if self.resuming {
                    self.first = Some(text.clone());
                }
                let suggest = self.asker(|id| id == about, 0);
                self.send_user(&text, suggest)
            }
            Status::Idle => {
                self.remember_antigravity_plan(paths);
                let suggest = self.asker(|id| id == about, 0);
                self.send_user_inner(&text, suggest, wake, read)
            }
        }
    }

    /// Runs it on `proc`, a test's.
    #[cfg(test)]
    pub(crate) fn run_on(&mut self, proc: Box<dyn Harness>) {
        self.proc = Some(proc);
    }

    /// The person whose post it sends now, if any: one `going` names
    /// after `seen`. Every post `going` names leaves `asked`; one up to
    /// `seen` the member read in its turn, and asks for no guess.
    fn asker(&mut self, going: impl Fn(i64) -> bool, seen: i64) -> Option<String> {
        let mut who = None;
        self.asked.retain(|(id, human)| {
            let gone = going(*id);
            if gone && *id > seen {
                who = Some(human.clone());
            }
            !gone
        });
        who
    }

    /// After a turn: sends what was queued meanwhile, as one message,
    /// leaving out what the member already read in the group (up to `seen`)
    /// during that turn: a turn about it would only say there is nothing new.
    /// A message's wake goes with the member's read (`read`, None when it
    /// cannot be had), as `woken` makes it.
    pub fn flush(&mut self, seen: i64, read: impl FnOnce() -> Option<(String, ReadMark)>) -> io::Result<()> {
        self.flush_wakes(seen, read, None)
    }

    pub(crate) fn flush_wakes(&mut self, seen: i64, read: impl FnOnce() -> Option<(String, ReadMark)>, hub: Option<&Arc<Hub>>) -> io::Result<()> {
        if self.status != Status::Idle || self.ending || self.joining.is_some() || self.limited {
            return Ok(());
        }
        // the compaction first; what was queued goes after its turn
        if std::mem::take(&mut self.compact_due) {
            return self.request_compaction();
        }
        if let Some(who) = self.context_due.take() {
            return self.ask_context(who);
        }
        let mut fresh = std::mem::take(&mut self.queue);
        let suggest = self.asker(|id| fresh.iter().any(|(q, _)| *q == id), seen);
        // 0: collab's own word, about no message, always goes
        fresh.retain(|(id, text)| *id == 0 || *id > seen || is_question_reply(*id, text));
        if fresh.is_empty() {
            return Ok(());
        }
        let wake = hub.and_then(|hub| {
            let ids: Vec<_> = fresh.iter().filter(|(id, text)| is_question_reply(*id, text)).map(|(id, _)| *id).collect();
            (!ids.is_empty()).then(|| QuestionWake::new(hub, &self.name, ids))
        });
        let quick = fresh.iter().all(|(_, text)| crate::runtime::wake::is_quick(text));
        let due = !quick && std::mem::take(&mut self.read_due);
        if !quick {
            for (_, text) in &mut fresh {
                self.offer_advisor_quick(text);
            }
        }
        let (text, mark) = match (!quick && (due || fresh.iter().any(|(id, _)| *id > 0))).then(read).flatten() {
            Some((r, mark)) => (woken(&fresh, &r), Some(mark)),
            None => (fresh.into_iter().map(|(_, t)| t).collect::<Vec<_>>().join("\n\n") + if due { READ_FIRST } else { "" }, None),
        };
        if let Some(hub) = hub {
            self.allow_next_plan_turn(hub);
        }
        self.send_user_inner(&text, suggest, wake, mark)
    }

    /// Starts a turn for its background jobs' ends if one is due and it is
    /// idle; else the end goes with its next request, or this runs again
    /// at its turn's end.
    pub fn wake_jobs(&mut self) -> io::Result<()> {
        if !self.jobs_due || self.status != Status::Idle || self.ending || self.joining.is_some() || self.limited {
            return Ok(());
        }
        let turn = harness::Turn { model: self.model.as_deref(), effort: self.effort.as_deref(), planning: self.planning, suggest: None };
        running(&mut self.proc)?.wake_jobs(&turn)?;
        self.jobs_due = false;
        self.works();
        (self.doing, self.doing_since) = (None, None);
        self.begin_turn();
        Ok(())
    }

    pub(crate) fn allow_next_plan_turn(&mut self, hub: &Hub) {
        if let Some(turn) = self.cancelled_plan_turn.take() {
            hub.next_plan_turn(&self.name, turn);
        }
    }

    /// When what it shows it does began: a compaction's start, else its
    /// turn's.
    pub fn doing_for(&self) -> Option<Instant> {
        self.doing_since.or(self.since)
    }

    /// Compacts its context, keeping what its work goes on from: now if it
    /// is idle, else once its turn ends. A member not running has nothing to
    /// compact, and one compacting now nothing more: a second would only
    /// summarize the summary.
    pub fn compact(&mut self) -> io::Result<()> {
        self.compact_auto = false;
        self.request_compaction()
    }

    /// A compaction collab asks for itself, after a merge or at a work
    /// boundary, of a member whose program takes one; one the person asked
    /// for stays theirs.
    pub fn compact_automatically(&mut self) -> io::Result<()> {
        if !self.harness.features().auto_compact {
            return Ok(());
        }
        if !self.compact_due && !self.compacting {
            self.compact_auto = true;
        }
        self.request_compaction()
    }

    fn request_compaction(&mut self) -> io::Result<()> {
        if self.compacting {
            return Ok(());
        }
        match self.status {
            // a compaction is a request too: past the usage limit it waits
            Status::Working | Status::Asking => {
                self.compact_due = true;
                Ok(())
            }
            Status::Idle if self.limited => {
                self.compact_due = true;
                Ok(())
            }
            Status::Idle => {
                running(&mut self.proc)?.compact()?;
                self.works();
                self.compacting = true;
                self.begin_turn();
                // its turn is the compaction: said so, from any program
                (self.doing, self.doing_since) = (Some(COMPACTING.into()), Some(Instant::now()));
                self.doing_tool = None;
                Ok(())
            }
            Status::NotStarted | Status::Exited => Ok(()),
        }
    }

    pub fn skip_compaction(&mut self) {
        self.compacting = false;
        self.since = None;
        self.status = Status::Idle;
        self.stopped = false;
        (self.doing, self.doing_since) = (None, None);
    }

    /// Whether a /context it was asked waits for its reply.
    pub fn context_waits(&self) -> bool {
        self.context_due.is_some() || self.context_asked
    }

    /// Asks Claude Code what fills its context: now if it is idle, else once
    /// its turn ends (not again when that turn is the /context). A member
    /// not running has no context. One the person asks for too is theirs.
    pub fn ask_context(&mut self, who: ContextFor) -> io::Result<()> {
        if !self.harness.features().context && self.proc.is_some() {
            return Err(io::Error::other("this member's program does not support /context"));
        }
        match self.status {
            Status::Working | Status::Asking => {
                let waiting = if self.context_asked { self.context_replies.back_mut() } else { Some(self.context_due.get_or_insert(who)) };
                if let (Some(asked), ContextFor::Person) = (waiting, who) {
                    *asked = who;
                }
                Ok(())
            }
            Status::Idle => {
                running(&mut self.proc)?.ask_context()?;
                self.works();
                self.context_asked = true;
                self.context_replies.push_back(who);
                self.begin_turn();
                Ok(())
            }
            Status::NotStarted | Status::Exited => Ok(()),
        }
    }

    /// Runs `then` once what was sent to its program is written (true) or
    /// failed (false); none running: false now.
    pub fn written(&mut self, then: Box<dyn FnOnce(bool) + Send>) {
        match self.proc.as_mut() {
            Some(p) => p.written(then),
            None => then(false),
        }
    }

    /// Sends `text` as its next turn; `suggest`, the person whose post it
    /// carries, makes that turn end with a guess at their next message.
    fn send_user(&mut self, text: &str, suggest: Option<String>) -> io::Result<()> {
        self.send_user_inner(text, suggest, None, None)
    }

    fn send_user_inner(&mut self, text: &str, suggest: Option<String>, wake: Option<QuestionWake>, read: Option<ReadMark>) -> io::Result<()> {
        let briefed;
        let text = if self.brief_due {
            briefed = format!("{}\n\n{text}", self.brief_note);
            &briefed
        } else {
            text
        };
        let turn = harness::Turn { model: self.model.as_deref(), effort: self.effort.as_deref(), planning: self.planning, suggest: suggest.as_deref() };
        let proc = running(&mut self.proc)?;
        match (wake, read) {
            (wake, Some(read)) => proc.send_read(text, &turn, wake, read)?,
            (Some(wake), None) => proc.send_question(text, &turn, wake)?,
            (None, None) => proc.send(text, &turn)?,
        }
        self.brief_due = false;
        self.works();
        (self.doing, self.doing_since) = (None, None);
        self.begin_turn();
        Ok(())
    }

    /// Its turn begins, unless one is under way: when, and its spend and
    /// last request counted then. A status an earlier turn left unread goes.
    pub fn begin_turn(&mut self) {
        if self.since.is_none() {
            self.fail_status = None;
            self.turn_effort.clone_from(&self.effort);
            self.since = Some(Instant::now());
            self.turn_from = (self.cost(), self.tokens_to.as_ref().map_or(0, |t| t.1));
        }
    }

    /// What its turn that ends used: the tokens it read uncached and wrote,
    /// then its spend, each none when not known. `requests`: the input,
    /// cached and output tokens of its turn's requests (`turn_requests`),
    /// for a member that records them; none takes `used`. Read after its
    /// end's cost is in (`on_turn_end`), before `used` is kept.
    pub fn turn_used(&self, dollars: bool, requests: Option<[u64; 3]>) -> (Option<u64>, Option<f64>) {
        let [_, i, c, o] = self.used;
        let [input, cached, output] = requests.unwrap_or([i, c, o]);
        let tokens = Some(input.saturating_sub(cached) + output).filter(|&n| n > 0);
        let spent = self.cost() - self.turn_from.0;
        (tokens, Some(spent).filter(|&s| dollars && s >= 0.0))
    }

    /// Its own model from now (none: collab's `default`, else Claude
    /// Code's): a running process switches at once, its next turn on it;
    /// a stopped one starts on it.
    pub fn set_model(&mut self, model: Option<String>, default: Option<&str>) -> io::Result<()> {
        // another company's model runs in another program: its conversation
        // cannot go with it, so the member starts a new one there
        // so too for one not running: the other program cannot go on with
        // the session it kept. Another endpoint is another server: the same.
        let to = Kind::of(model.as_deref().or(default));
        let moves = crate::harness::new_conversation(self.model.as_deref().or(default), model.as_deref().or(default));
        if moves && matches!(self.status, Status::Working | Status::Asking) {
            return Err(io::Error::other(format!("@{} is at work: move it to another company's model once its turn ends", self.name)));
        }
        // one that does not take it leaves the pick as it was: a refused
        // model is not the next start's
        if !moves && let Some(p) = &mut self.proc {
            let mut model = model.as_deref().or(default);
            if to.features().bare_model {
                model = model.and_then(|m| m.strip_prefix(to.features().prefix));
            }
            p.set_model(model)?;
        }
        let changed = self.model.as_deref().or(default) != model.as_deref().or(default);
        self.model = model;
        // a new model reads none of the old one's cache
        self.cache = None;
        // a codex thread goes on from the wrapper to OpenAI
        let thread = moves && self.thread_moves(to);
        if moves {
            if self.proc.is_some() {
                self.kill();
                // its next message starts the other program
                self.status = Status::Exited;
            }
            if !thread {
                self.session = None;
            }
            // its tokens were the session's
            (self.tokens, self.tokens_to) = ([0; 4], None);
            // nor does it go back to the conversation it joined from: a
            // move back would fork that one again, from before the group
            if !thread {
                self.origin = None;
            }
            self.rewind_at = None;
            self.harness = to;
            self.reported_usd = None;
            // the old conversation's points to rewind to went with it
            self.turns.clear();
            self.last_reply.clear();
        }
        // the model its last turn or process ran on is not its next one's
        if (changed || self.proc.is_none())
            && let Some(init) = &mut self.init
        {
            init.model.clear();
        }
        Ok(())
    }

    /// Whether its session, a codex thread, goes on when it moves to `to`:
    /// the wrapper's to OpenAI, which reads it once from its rollout.
    /// An OpenAI session begun here is no codex thread.
    pub fn thread_moves(&self, to: Kind) -> bool {
        self.harness.keeps_session_on(to, self.session.as_deref())
    }

    /// Starts it over on a new conversation (/clear): now if it is not in a
    /// turn, else once its turn ends. Its name, branch, worktree and tasks
    /// stay. Whether it was cleared now.
    pub fn clear(&mut self) -> bool {
        if matches!(self.status, Status::Working | Status::Asking) {
            self.clear_due = true;
            return false;
        }
        self.clear_due = false;
        // its process's end, as a rewind's, starts it again for what waits;
        // else its next message does, on a new conversation
        let ending = self.proc.is_some();
        self.kill();
        self.status = if ending { Status::Working } else { Status::Exited };
        self.session = None;
        (self.tokens, self.tokens_to) = ([0; 4], None);
        (self.last_compact, self.last, self.last_at) = (false, [0; 4], None);
        self.origin = None;
        self.rewind_at = None;
        self.cache = None;
        // the new conversation's size is unknown until it reports one
        self.context = 0;
        (self.floor, self.floor_due) = (None, false);
        self.compact_due = false;
        self.context_due = None;
        self.turns.clear();
        self.last_reply.clear();
        true
    }

    /// Its own effort from now (none: Claude Code's default): a running
    /// process switches at once, a stopped one starts on it. Its cache
    /// stays: the model is the same. Not taken, the pick stays too.
    pub fn set_effort(&mut self, effort: Option<String>) -> io::Result<()> {
        if let Some(p) = &mut self.proc {
            p.set_effort(effort.as_deref())?;
        }
        self.effort = effort;
        Ok(())
    }

    /// Its turn goes on at its effort now, set for `task`, which it claimed
    /// in it: a program that waits for a message gets one line. None when
    /// the turn runs at that effort.
    pub fn work_at_effort(&mut self, task: i64) -> io::Result<()> {
        if self.stopped || self.turn_effort == self.effort || !matches!(self.status, Status::Working | Status::Asking) {
            return Ok(());
        }
        let line = format!("[collab] Task {task} runs at {} effort. Go on.", self.effort.as_deref().unwrap_or("default"));
        if running(&mut self.proc)?.note(&line)? {
            self.turn_effort.clone_from(&self.effort);
        }
        Ok(())
    }

    /// Its speed mode from its next turn (none: the standard speed). A mode
    /// its process does not take leaves the pick as it was; off is off for
    /// its next start even then, as a mode costs more.
    pub fn set_speed(&mut self, speed: Option<harness::Speed>) -> io::Result<()> {
        let told = self.proc.as_mut().map_or(Ok(()), |p| p.set_speed(speed));
        if told.is_ok() || speed.is_none() {
            self.speed = speed;
            self.speed_due = matches!(self.status, Status::Working | Status::Asking);
        }
        told
    }

    /// What the person picked for it, as the next start finds it, kept
    /// under `name`.
    pub fn pick<'a>(&'a self, name: &'a str) -> Pick<'a> {
        Pick {
            name,
            model: self.model.as_deref(),
            effort: self.effort.as_deref().filter(|_| !self.auto_effort),
            speed: self.speed.map(harness::Speed::name),
            auto: self.auto_effort,
        }
    }

    /// Stops the shell `id` it runs in the background; its next
    /// background_tasks_changed leaves it out. A Codex member runs none.
    pub fn stop_job(&mut self, id: &str) -> io::Result<()> {
        running(&mut self.proc)?.stop_job(id)
    }

    pub fn steer(&mut self, post: i64, text: &str) -> io::Result<bool> {
        if self.steering.contains(&post) {
            return Ok(true);
        }
        if self.status == Status::Working && !self.stopped && self.harness.features().steer_jobs && running(&mut self.proc)?.steer(post, text)? {
            self.steering.push(post);
            self.turn_effort.clone_from(&self.effort);
            return Ok(true);
        }
        Ok(false)
    }

    pub fn interrupt_steer(&mut self, generation: u64) -> io::Result<()> {
        if self.status == Status::Working && !self.stopped && running(&mut self.proc)?.interrupt_steer(generation)? {
            self.stopped = true;
        }
        Ok(())
    }

    pub fn interrupt(&mut self) -> io::Result<()> {
        self.compact_due = false;
        let task_start = self.proc.as_ref().is_some_and(|p| p.task_first_pending());
        if task_start || self.harness.features().stop_ends_start && self.joining.take().is_some() {
            // The first wake still waits for the MCP server. Do not let a
            // late join send it after /stop closed this startup.
            // Keep a task's join until exit, so it cannot restart as an ordinary wake.
            running(&mut self.proc)?.kill();
            self.stopped = true;
        } else if matches!(self.status, Status::Working | Status::Asking) {
            running(&mut self.proc)?.interrupt()?;
            self.stopped = true;
        } else if let Some(p) = &mut self.proc {
            // its turn ended: a guess at the person's next message may run
            p.hush();
        }
        Ok(())
    }

    /// Its permission mode: plan while its plan waits, else auto, where
    /// Claude Code's classifier allows what is safe and the user answers
    /// only the rest, or the one collab was started with.
    pub(crate) fn mode<'a>(&self, opts: &'a Options) -> &'a str {
        let mode = if self.planning { "plan" } else { base_mode(opts) };
        self.harness.features().mode.map_or(mode, |named| named(mode))
    }

    /// A successful Antigravity MCP call keeps its plan marker. ACP tool
    /// reports do not decide whether it entered plan mode.
    pub(crate) fn remember_antigravity_plan(&mut self, paths: &Paths) -> bool {
        if self.harness.features().plan_marker.is_some() && !self.planning && crate::platform::paths::planning_file(&paths.data, &self.name).is_file() {
            self.planning = true;
            return true;
        }
        false
    }

    /// Its plan approved: out of plan mode, a running process at once.
    pub fn leave_plan(&mut self, opts: &Options) -> io::Result<()> {
        self.planning = false;
        let mode = self.mode(opts);
        match &mut self.proc {
            Some(p) => p.set_mode(mode),
            None => Ok(()),
        }
    }

    /// Refuses a permission request with `message`, which it reads.
    pub fn refuse(&mut self, request_id: &str, message: &str) -> io::Result<()> {
        running(&mut self.proc)?.answer(request_id, Answer::Deny(message))
    }

    /// Answers a permission request. `always` also applies Claude Code's
    /// suggested rules for the rest of the session; the group keeps them
    /// (see `ALLOWED`).
    pub fn answer(&mut self, request_id: &str, input: &Value, suggestions: &Value, allow: bool, always: bool) -> io::Result<()> {
        let answer = match allow {
            true => Answer::Allow { input, suggestions, always },
            false => Answer::Deny("The user denied this in collab."),
        };
        running(&mut self.proc)?.answer(request_id, answer)
    }

    /// Ends the turn and returns newly reported USD for the merge counter.
    pub fn on_turn_end(&mut self, cost: Option<f64>, window: u64) -> f64 {
        let mut reported = 0.0;
        if let Some(cost) = cost {
            let change = cost - self.cost_now;
            self.reported_usd = Some(self.reported_usd.map_or(cost, |total| (total + change).max(0.0)));
            // Its session's spend before, counted again: this one turn's
            // historical delta is unknown.
            if std::mem::take(&mut self.base_unknown) {
                self.cost_before -= cost;
                self.turn_from.0 = f64::INFINITY;
            } else {
                reported = change;
            }
            self.cost_now = cost;
        }
        self.context_asked = false;
        self.compacting = false;
        self.speed_due = false;
        if window > 0 && self.told_window == 0 {
            self.window = window;
        }
        if self.context > 0 {
            if self.contexts.len() == CONTEXTS {
                self.contexts.remove(0);
            }
            self.contexts.push(self.context);
        }
        self.since = None;
        self.request_state = None;
        // a stopped process's last turn leaves no process to be idle
        if self.status != Status::Exited && !self.ending {
            self.status = Status::Idle;
        }
        (self.doing, self.doing_since) = (None, None);
        // a call cut off with its turn gets no result
        self.calls.clear();
        self.stopped = false;
        reported
    }

    /// Its process ended, as that process's last event says.
    pub fn on_exit(&mut self) {
        self.ending = false;
        self.forget_process();
    }

    /// Drops what it kept of its process, ended or stopped by collab.
    pub(crate) fn forget_process(&mut self) {
        self.skills = None;
        self.steer_continues = false;
        self.steering.clear();
        // a process collab stopped (kill) has no proc here: one still
        // here ended on its own
        self.crashed = self.proc.is_some();
        if let Some(mut p) = self.proc.take() {
            p.wait();
        }
        self.stopped = false;
        self.status = Status::Exited;
        self.joining = None;
        (self.doing, self.doing_since) = (None, None);
        self.calls.clear();
        self.since = None;
        self.request_state = None;
        self.jobs.clear();
        // its next process reads the ends it did not (`Jobs::load`)
        self.jobs_due = false;
        // a /compact or /context it died in never ends: its next start
        // would refuse a compaction and read its first reply as a sheet
        self.compacting = false;
        self.context_asked = false;
        self.context_replies.clear();
    }

    /// A side question to this member (/btw): one answer from a fork of its
    /// session that is not kept, so neither its conversation nor the group
    /// sees it; no tool runs (dontAsk with nothing allowed), and one turn
    /// ends it. It carries the side thread, so a follow-up knows what was
    /// asked aside before; the fork itself is always of the member's latest.
    /// None before it has a session.
    pub fn btw(&self, paths: &Paths, opts: &Options, question: &str) -> io::Result<Option<Command>> {
        match self.side_question(paths, opts, question)? {
            Some(harness::SideRun::Command(cmd, _)) => Ok(Some(cmd)),
            Some(harness::SideRun::Exchange(_)) => Err(io::Error::other("this side question requires a protocol exchange")),
            None => Ok(None),
        }
    }

    pub fn side_question(&self, paths: &Paths, opts: &Options, question: &str) -> io::Result<Option<harness::SideRun>> {
        let chat = Kind::of(self.model.as_deref().or(opts.model.as_deref()))
            .features()
            .side_chat
            .ok_or_else(|| io::Error::other("this member's program does not support /btw"))?;
        let Some(session) = &self.session else { return Ok(None) };
        let place = self.place_for(paths, &opts.human, opts.hub.as_deref());
        let side = harness::SideQuestion {
            session,
            active: matches!(self.status, Status::Working | Status::Asking),
            last_reply: &self.last_reply,
            human: &opts.human,
            history: &self.side,
            question,
        };
        (chat.prepare)(&self.launch(paths, opts, &place, None), side).map(Some)
    }

    /// The person's recap from this member's model: one request with the
    /// records block, no history and no tool; None when its program has
    /// no such request.
    pub fn recap_request(&self, paths: &Paths, opts: &Options, records: &str) -> io::Result<Option<harness::SideRun>> {
        let Some(prepare) = Kind::of(self.model.as_deref().or(opts.model.as_deref())).features().recap else { return Ok(None) };
        let place = self.place_for(paths, &opts.human, opts.hub.as_deref());
        let api = match self.paid() {
            crate::store::Paid::Api => Some(true),
            crate::store::Paid::Plan => Some(false),
            _ => None,
        };
        prepare(&self.launch(paths, opts, &place, None), records, api).map(Some)
    }

    /// A side answer joins the side thread, which keeps the last `SIDE`.
    pub fn side_answer(&mut self, question: String, answer: String) {
        self.side.push((question, answer));
        let over = self.side.len().saturating_sub(SIDE);
        self.side.drain(..over);
    }

    /// How a Claude Code member pays, as its process's init and its `claude
    /// auth status` said; Unknown before its start.
    pub fn paid(&self) -> crate::store::Paid {
        self.init.as_ref().map_or(crate::store::Paid::Unknown, |i| i.paid(self.login))
    }

    /// Its init or login changed: a turn running that started paying
    /// otherwise is Mixed.
    pub fn paid_changed(&mut self) {
        if self.paid_from.is_some_and(|p| p != self.paid()) {
            self.paid_from = Some(crate::store::Paid::Mixed);
        }
    }

    /// Its turn runs: one that starts now keeps how it pays.
    pub fn works(&mut self) {
        if !matches!(self.status, Status::Working | Status::Asking) {
            self.paid_from = Some(self.paid());
            self.request_state = None;
        }
        self.status = Status::Working;
    }

    /// Stops the member for good: /kill. A later /spawn of the name brings
    /// it back.
    pub fn remove(&mut self) {
        self.kill();
        self.removed = true;
        self.queue.clear();
        // else its process's end queues it again for a later /spawn
        self.first = None;
        self.status = Status::Exited;
        (self.doing, self.doing_since) = (None, None);
        self.since = None;
    }

    pub fn kill(&mut self) {
        if let Some(mut p) = self.proc.take() {
            p.kill();
            self.ending = true;
        }
    }

    pub(crate) fn take_process(&mut self) -> Option<Box<dyn Harness>> {
        self.proc.take()
    }
}
/// A member's running program, to be asked something; none running is an
/// error.
fn running(proc: &mut Option<Box<dyn Harness>>) -> io::Result<&mut Box<dyn Harness>> {
    proc.as_mut().ok_or_else(|| io::Error::other("not running"))
}

/// A TodoWrite's plan in a line: how many of its items are done of all,
/// and the one in progress as Claude Code words it at work ("2/5 · Running
/// the tests"); None once every item is done, or for no items.
pub fn plan(input: &Value) -> Option<String> {
    let todos = input["todos"].as_array().filter(|t| !t.is_empty())?;
    let done = todos.iter().filter(|t| t["status"] == "completed").count();
    if done == todos.len() {
        return None;
    }
    let count = format!("{done}/{}", todos.len());
    Some(match todos.iter().find(|t| t["status"] == "in_progress") {
        Some(t) => format!("{count} · {}", t["activeForm"].as_str().or(t["content"].as_str()).unwrap_or_default()),
        None => count,
    })
}

/// One line for a tool call: what it touches, without the worktree prefix.
/// Tern's tool icon and target presentation. No argument or display text is stored here.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolStyle {
    Unknown,
    Mcp,
    Collab,
    MoveLines,
    Command,
    Read,
    Write,
    Edit,
    Grep,
    Glob,
    WebSearch,
    WebFetch,
    Task,
    Todo,
    List,
    Image,
    Skill,
    Search,
    Find,
    Eval,
    Python,
    Lsp,
    Proc,
    Memory,
}

impl ToolStyle {
    pub(crate) fn for_call(name: &str, input: &Value) -> Self {
        if name == "call_mcp_tool" && input["ServerName"] == "collab" {
            return if input["ToolName"] == "move_lines" { Self::MoveLines } else { Self::Collab };
        }
        Self::from_name(name)
    }

    pub(crate) fn from_name(name: &str) -> Self {
        use ToolStyle::*;
        match name {
            "Bash" | "bash" | "shell" | "run_command" | "Run a command" => Command,
            "Read" | "read" | "read_file" | "view_file" | "Read a file" => Read,
            "Write" | "write" | "write_file" | "Write a file" => Write,
            "Edit"
            | "edit"
            | "MultiEdit"
            | "NotebookEdit"
            | "edit_file"
            | "apply_patch"
            | "Change files"
            | "Edit a file"
            | "Edit a file in several places"
            | "Edit a notebook" => Edit,
            "Grep" | "grep" | "grep_search" | "Search file contents" => Grep,
            "Glob" | "glob" | "find_by_name" | "glob_search" | "Find files" => Glob,
            "WebSearch" | "search_web" | "Search the web" => WebSearch,
            "WebFetch" | "read_url_content" | "Fetch a web page" | "web" | "fetch" | "browser" => WebFetch,
            "Task" | "task" | "Agent" | "Start a subagent" | "define_subagent" | "invoke_subagent" | "manage_subagents" => Task,
            "TodoWrite" | "todo" | "update_steps" | "Update the task list" => Todo,
            "list_directory" | "ls" | "List a directory" => List,
            "view_image" | "image" => Image,
            "Skill" | "skill" => Skill,
            "ToolSearch" | "search" => Search,
            "find" => Find,
            "eval" => Eval,
            "python" => Python,
            "lsp" | "LSP" => Lsp,
            "proc" => Proc,
            "memory" => Memory,
            "mcp__collab__move_lines" | "collab · move_lines" => MoveLines,
            "collab" => Collab,
            "call_mcp_tool" | "list_resources" | "read_resource" | "Call an MCP tool" | "List MCP resources" | "Read an MCP resource" => Mcp,
            // Direct Collab tools have one component after the prefix. A forwarded tool has a server and a tool.
            name if name.strip_prefix("mcp__collab__").is_some_and(|tail| !tail.contains("__")) => Collab,
            name if name.starts_with("collab · ") => Collab,
            name if name.starts_with("mcp__") || name.contains(" · ") => Mcp,
            _ => Unknown,
        }
    }

    /// Match the headings in old transcript entries, which have no tool identity.
    pub(crate) fn from_heading(name: &str, line: &str) -> Self {
        if line.strip_prefix("Move ").and_then(|s| s.split_once(" lines:")).is_some_and(|(n, _)| n.bytes().all(|b| b.is_ascii_digit())) {
            return Self::MoveLines;
        }
        const COLLAB: &[&str] = &[
            "Return task ",
            "Drop task ",
            "Claim task ",
            "Finish task ",
            "Approve task ",
            "Approve plan ",
            "Send back task ",
            "Send back plan ",
            "Add task:",
            "Change acceptance criteria for task ",
            "Post ",
            "Search group history:",
            "Read group history",
            "Enter plan mode",
            "Merge approved branch",
            "Restart collab:",
            "Record task ",
            "Name session:",
            "Poll group:",
            "Vote in poll ",
            "Use collab tool",
        ];
        if COLLAB.iter().any(|prefix| line.starts_with(prefix)) {
            Self::Collab
        } else if line.strip_prefix(name).is_some_and(|rest| rest.starts_with(" · ")) {
            Self::Mcp
        } else {
            Self::from_name(name)
        }
    }

    pub(crate) fn name(self, label: &str) -> std::borrow::Cow<'_, str> {
        use ToolStyle::*;
        match self {
            Unknown | Mcp => {
                let label = if label.bytes().any(|b| b.is_ascii_uppercase()) || !label.is_ascii() {
                    std::borrow::Cow::Owned(label.to_lowercase())
                } else {
                    std::borrow::Cow::Borrowed(label)
                };
                // The label is not an icon name, even when an MCP server is called "web".
                if !matches!(Self::from_name(&label), Unknown | Mcp) {
                    return "mcp".into();
                }
                return label;
            }
            Collab | MoveLines => "collab",
            Command => "bash",
            Read => "read",
            Write => "write",
            Edit => "edit",
            Grep => "grep",
            Glob => "glob",
            WebSearch | WebFetch => "web",
            Task => "task",
            Todo => "todo",
            List => "ls",
            Image => "image",
            Skill => "skill",
            Search => "search",
            Find => "find",
            Eval => "eval",
            Python => "python",
            Lsp => "lsp",
            Proc => "proc",
            Memory => "memory",
        }
        .into()
    }

    pub(crate) fn target_kind(self) -> &'static str {
        use ToolStyle::*;
        match self {
            Command => "command",
            Read | Write | Edit | Image => "path",
            Grep | Glob => "pattern",
            WebSearch => "query",
            _ => "text",
        }
    }

    pub(crate) fn writes(self) -> bool {
        matches!(self, Self::Write | Self::Edit | Self::MoveLines)
    }
}

pub fn summary(name: &str, input: &Value, dir: &Path) -> String {
    let field = |k: &str| input[k].as_str().unwrap_or_default();
    let path = |k: &str| {
        let p = field(k);
        Path::new(p).strip_prefix(dir).map_or(p.to_owned(), |r| r.display().to_string())
    };
    let what = match name {
        name if name.starts_with("mcp__collab__") => return collab_summary(&name[13..], input),
        "Bash" => heredoc_arg(field("command")).unwrap_or_else(|| field("command").to_owned()),
        "Read" | "view_image" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => path("file_path"),
        "Grep" | "Glob" => field("pattern").to_owned(),
        "WebFetch" => field("url").to_owned(),
        "WebSearch" => field("query").to_owned(),
        "Task" | "Agent" => field("description").to_owned(),
        // the plan's item in hand: "Running the tests"
        "TodoWrite" => input["todos"]
            .as_array()
            .and_then(|t| t.iter().find(|t| t["status"] == "in_progress"))
            .and_then(|t| t["activeForm"].as_str().or(t["content"].as_str()))
            .unwrap_or_default()
            .to_owned(),
        _ => {
            if let Some(heading) = harness::external_tool_summary(name, input, dir) {
                return heading;
            }
            let mut s = input.to_string();
            if s == "{}" {
                s.clear();
            }
            s
        }
    };
    let what = what.lines().next().unwrap_or_default();
    let label = if name == "view_image" { "Read" } else { name };
    if what.is_empty() { label.to_owned() } else { format!("{label} {what}") }
}

/// One readable line for a collab call on the permission card and status.
fn collab_summary(name: &str, input: &Value) -> String {
    let id = input["id"].as_i64().map(|n| n.to_string()).unwrap_or_default();
    let one = |key: &str| input[key].as_str().unwrap_or_default().lines().next().unwrap_or_default().to_owned();
    match name {
        "drop" => format!("{} task {id}: {}", if input["reopen"] == true { "Return" } else { "Drop" }, one("note")),
        "claim" => format!("Claim task {id}"),
        "done" => format!("Finish task {id}: {}", one("note")),
        "review" => format!(
            "{} {} {id}: {}",
            if input["approve"] == true { "Approve" } else { "Send back" },
            if input["plan"] == true { "plan" } else { "task" },
            one("note")
        ),
        "task" => format!("Add task: {}", one("title")),
        "task_accept" => format!("Change acceptance criteria for task {id}"),
        "post" if input["to"].as_str().is_some_and(|to| !to.is_empty()) => format!("Post to {}: {}", one("to"), one("body")),
        "post" => format!("Post {}: {}", one("kind"), one("body")),
        "query" => format!("Search group history: {}", one("sql")),
        "read" => "Read group history".into(),
        "plan_mode" => "Enter plan mode".into(),
        "ready" => "Merge approved branch".into(),
        "restart" => format!("Restart collab: {}", one("reason")),
        "metric" => format!("Record task {} metric {}: {} {}", input["task"], one("name"), input["value"], one("unit")),
        "title" => format!("Name session: {}", one("title")),
        // the paths and the range, not the guard lines
        "move_lines" => {
            let (first, last) = (input["first"].as_u64().unwrap_or_default(), input["last"].as_u64().unwrap_or_default());
            // a range the model got wrong still draws; the engine refuses it
            let count = last.saturating_add(1).saturating_sub(first);
            // " → " starts a refusal's reason on a tool line (tool_line)
            format!("Move {count} lines: {}:{first}–{last} to {}", one("source"), one("target"))
        }
        "poll" => format!("Poll group: {}", one("question")),
        "vote" => {
            format!("Vote in poll {id} for {}: {}", input["option"].as_str().map(str::to_owned).unwrap_or_else(|| input["option"].to_string()), one("reason"))
        }
        _ => "Use collab tool".into(),
    }
}

/// A command that passes a heredoc as an argument as one line, the
/// heredoc's first line in its place: `git commit -m "$(cat <<'EOF'⏎Fix
/// it⏎⏎Why.⏎EOF⏎)" && git log` reads `git commit -m "Fix it" && git log`.
fn heredoc_arg(cmd: &str) -> Option<String> {
    let mut lines = cmd.lines();
    let (pre, tag) = lines.next()?.split_once("\"$(cat <<")?;
    let tag = tag.trim().trim_start_matches('-').trim_matches(['\'', '"']);
    let text = lines.next()?;
    if text.trim() == tag {
        return None;
    }
    let after = lines.skip_while(|l| l.trim() != tag).nth(1)?;
    let after = after.trim_start().strip_prefix(")\"")?;
    Some(format!("{pre}\"{text}\"{after}"))
}

/// Calls the stream leaves out: collab's own tools, whose effect shows in
/// the group stream already, and Claude Code loading tool definitions.
pub fn is_quiet_tool(name: &str) -> bool {
    // a Move Lines call changes files: it shows as an edit does
    (name.starts_with("mcp__collab__") && name != "mcp__collab__move_lines") || matches!(name, "ToolSearch" | "AskUserQuestion")
}

/// Whether `name` is a member's name as the TUI handles it.
pub fn find(agents: &[Agent], name: &str) -> Option<usize> {
    agents.iter().position(|a| a.name == name)
}

#[cfg(test)]
mod tests;
