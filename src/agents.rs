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
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::harness::{self, Answer, Harness, Kind};
use crate::platform::paths::Paths;
use crate::runtime::hub::{Hub, MemberActivity, MemberState};
use crate::runtime::member::{Init, Job, RequestState};

mod calls;
mod launch;
mod settings;
mod turns;

pub(crate) use calls::ToolStyle;
pub use calls::{is_quiet_tool, plan, summary};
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
    /// ACP may end a compaction without reporting any token counts.
    pub compaction_usage_reported: bool,
    /// Dollars spent in the sessions it left.
    cost_before: f64,
    /// Dollars its session reported: a process that resumes or forks a
    /// session counts from that session's start, earlier processes' spend
    /// included.
    cost_now: f64,
    /// The active harness's reported USD, separate from historical task accounting.
    /// `known_usd` is what a screen shows of it.
    pub(crate) reported_usd: Option<f64>,
    /// Its Claude Code uses an API address that is not Anthropic's, as its
    /// process started or, before that, as its next one will.
    pub(crate) other_address: bool,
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
            compaction_usage_reported: false,
            cost_before: 0.0,
            cost_now: 0.0,
            reported_usd: None,
            other_address: false,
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

    /// Whether the price of its tokens is not known: Claude Code counts
    /// another address's at Claude's prices.
    pub(crate) fn price_unknown(&self) -> bool {
        self.other_address && self.harness == Kind::Claude
    }

    /// Its reported USD, none when they are not its price.
    pub(crate) fn known_usd(&self) -> Option<f64> {
        self.reported_usd.filter(|_| !self.price_unknown())
    }

    /// What its turns are kept under in `turns.provider`.
    pub(crate) fn provider(&self) -> Option<&str> {
        if self.price_unknown() { Some(crate::store::CLAUDE_OTHER) } else { self.turn_provider.as_deref().or(self.harness.provider()) }
    }

    /// Whether `tokens` is the sum of its kept turns.
    pub(crate) fn sums_turns(&self) -> bool {
        self.harness.features().turns_usage || self.price_unknown()
    }

    /// What it spent in the sessions it left, kept with each turn.
    pub fn base(&self) -> f64 {
        self.cost_before
    }

    /// Rejoins the old session after a new first write did not settle.
    /// A cost from the new session stays in the total, not in the old session.
    pub(crate) fn restore_session_cost(&mut self, base: f64) {
        if self.cost_before != base {
            (self.cost_before, self.cost_now) = (base + self.cost_now, self.cost_before - base);
        }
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
    /// auth status` said; Unknown before its start and at another address.
    pub fn paid(&self) -> crate::store::Paid {
        self.init.as_ref().filter(|_| !self.price_unknown()).map_or(crate::store::Paid::Unknown, |i| i.paid(self.login))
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

/// Whether `name` is a member's name as the TUI handles it.
pub fn find(agents: &[Agent], name: &str) -> Option<usize> {
    agents.iter().position(|a| a.name == name)
}

#[cfg(test)]
mod tests;
