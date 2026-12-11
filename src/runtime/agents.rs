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
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

pub use crate::harness::claude::btw_result;
use crate::harness::{self, Answer, Harness, Kind};
use crate::platform::paths::Paths;
use crate::runtime::hub::Hub;

/// Permission choices the person saved for the group, one per line.
pub const ALLOWED: &str = "allowed";
const AGY_COMMANDS: &str = "collab:antigravity:run_command";

/// The group's permission mode out of plan mode: the one collab was
/// started with, else auto.
fn base_mode(opts: &Options) -> &str {
    opts.permission_mode.as_deref().unwrap_or("auto")
}

pub(crate) fn antigravity_commands_allowed(data: &Path) -> bool {
    std::fs::read_to_string(data.join(ALLOWED)).is_ok_and(|text| text.lines().any(|line| line.trim() == AGY_COMMANDS))
}

pub(crate) fn allow_antigravity_commands(paths: &Paths) -> io::Result<()> {
    keep_permissions(paths, [AGY_COMMANDS])
}

/// How many turns' contexts a member keeps, for the Spend sheet's line.
pub const CONTEXTS: usize = 200;

/// The display text for one measured request, reused until its age changes.
pub(crate) struct CacheLine {
    pub sample: (u64, u64, i64),
    pub minutes: i64,
    pub text: String,
}

/// The allow rules Claude Code suggests with a permission request, as
/// `--allowedTools` takes them.
pub fn allow_rules(suggestions: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for s in suggestions.as_array().into_iter().flatten().filter(|s| s["type"] == "addRules" && s["behavior"] == "allow") {
        for r in s["rules"].as_array().into_iter().flatten() {
            let Some(tool) = r["toolName"].as_str() else { continue };
            out.push(match r["ruleContent"].as_str() {
                Some(c) => format!("{tool}({c})"),
                None => tool.to_owned(),
            });
        }
    }
    out.retain(|rule| !rule.trim_start().starts_with("collab:"));
    out
}

/// Claude Code's suggestions for a request, with an allow rule added when
/// they have none (an edit's only switches the session to acceptEdits, some
/// commands' are empty), so that always is always a rule the group keeps:
/// the exact command for Bash, the tool otherwise. A command of several
/// lines gets none: `allowed` keeps a rule a line, so its lines would come
/// back as rules of their own.
pub(crate) fn with_rule(suggestions: Value, tool: &str, input: &Value) -> Value {
    if !allow_rules(&suggestions).is_empty() {
        return suggestions;
    }
    let rule = match input["command"].as_str() {
        Some(c) if tool == "Bash" && c.contains(['\n', '\r']) => return suggestions,
        Some(c) if tool == "Bash" => json!({"toolName": tool, "ruleContent": c}),
        _ => json!({"toolName": tool}),
    };
    let mut all = suggestions.as_array().cloned().unwrap_or_default();
    all.push(json!({"type": "addRules", "rules": [rule], "behavior": "allow", "destination": "session"}));
    Value::Array(all)
}

/// The group's kept rules. Each goes to claude's argv after --allowedTools:
/// a line starting with - would be a flag there, so it is not one.
pub fn allowed(paths: &Paths) -> Vec<String> {
    let mut rules = kept_permissions(paths);
    rules.retain(|rule| !rule.starts_with("collab:"));
    rules
}

fn kept_permissions(paths: &Paths) -> Vec<String> {
    std::fs::read_to_string(paths.data.join(ALLOWED))
        .map(|t| t.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('-')).map(str::to_owned).collect())
        .unwrap_or_default()
}

/// Keeps `rules` among the group's, each once; one with a line break is
/// not kept, as its lines would read as rules of their own.
pub fn keep_allowed(paths: &Paths, rules: &[String]) -> io::Result<()> {
    keep_permissions(paths, rules.iter().map(String::as_str).filter(|rule| !rule.trim_start().starts_with("collab:")))
}

fn keep_permissions<'a>(paths: &Paths, rules: impl IntoIterator<Item = &'a str>) -> io::Result<()> {
    let mut all = kept_permissions(paths);
    let before = all.len();
    for r in rules {
        if !r.contains(['\n', '\r']) && !all.iter().any(|line| line == r) {
            all.push(r.to_owned());
        }
    }
    if all.len() == before {
        return Ok(());
    }
    std::fs::write(paths.data.join(ALLOWED), all.join("\n") + "\n")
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

#[derive(Clone, Copy, Debug)]
pub enum ApiAttempt {
    Begin,
    Commit,
    Discard(Option<Instant>),
}

pub enum AgentEvent {
    Text(String),
    /// A piece of text as it is written; the whole of it comes as `Text`.
    Delta(String),
    ApiAttempt(ApiAttempt),
    /// What it thought before it acted, as the model sums it up.
    Thinking(String),
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        id: String,
        is_error: bool,
        text: String,
    },
    Ask {
        request_id: String,
        tool: String,
        input: Value,
        suggestions: Value,
    },
    /// A command that passed the group's rules. The person can allow later
    /// commands from this provider that also pass the rules.
    GroupCommandAsk {
        request_id: String,
        tool: String,
        input: Value,
    },
    /// An edit of a file of the person's that collab's rule asks of the
    /// person (`rules::asked`), with the rule's refusal: a card that allows
    /// this one call, or refuses it with `rule`.
    RuleAsk {
        request_id: String,
        tool: String,
        input: Value,
        rule: String,
    },
    /// A call of an MCP tool, pinned before the card: `tool` as the model
    /// calls it, `input` the arguments sent, and where they go, as fixed
    /// for this call: `server` at `address`, its tool `name`.
    McpAsk {
        request_id: String,
        tool: String,
        input: Value,
        server: String,
        address: String,
        name: String,
    },
    AskWithdrawn {
        request_id: String,
    },
    /// The tokens the member's context holds, after one of its replies, and
    /// how long the prompt cache it wrote lasts (none if it wrote none).
    Context(u64, Option<Duration>),
    /// The model's context size in tokens, as a turn starts: the share of
    /// it the context holds shows before the turn ends.
    Window(u64),
    /// What its requests used, since the last of these: how many, and
    /// their input (cache reads and writes in it), cached and output
    /// tokens, as an OpenAI member's openai_requests rows count them.
    /// Its turn's end keeps the sum with the turn.
    Used([u64; 4]),
    /// The requests of the turn whose openai_requests row could not be
    /// kept, so Spend and task cost miss them: how many, and why the last
    /// could not. Once a turn, before its end.
    Unrecorded(u32, String),
    /// `window`: the model's context size in tokens, 0 if not given;
    /// `error`: what a failed turn ended on ("API Error: 529 …"), its first line.
    TurnEnd {
        is_error: bool,
        cost: f64,
        window: u64,
        error: String,
    },
    /// The process's session id, to continue it if the process ends.
    Session(String),
    /// The session id and its directory, as the Antigravity probe proved.
    SessionAt(String, PathBuf),
    /// The member needs a sign-in, and why. Reply on success; drop on cancel.
    LoginNeeded(crate::harness::sign_in::Provider, crate::harness::sign_in::Need, std::sync::mpsc::Sender<()>),
    /// The session it was to continue is gone, and its program went on in
    /// a new one (a Codex thread; Claude Code ends over it instead): why,
    /// when known.
    SessionGone(String),
    /// A credential transition needs a summary before it can continue.
    CredentialTransition(String),
    /// A provider started with or without repository launch settings.
    ProjectSettings(Option<crate::trust::Blocked>),
    /// What the process said of itself as it started.
    Init(Init),
    /// How a Claude Code process's login pays, as `claude auth status`
    /// said beside it, and that process's end flag: set, the
    /// answer is an ended process's and changes nothing.
    Login(crate::store::Paid, std::sync::Arc<std::sync::atomic::AtomicBool>),
    /// The uuid of a message of its own, the last of which a rewind goes
    /// back to.
    Reply(String),
    /// The account's usage limits, as its last call left them: the
    /// group's, every member runs on one account.
    Limits(Vec<Limit>),
    /// The model it switched to (/model), as Claude Code names it.
    Model(String),
    /// Claude Code refused to stop a background task (stop_task): why.
    StopRefused(String),
    /// A compaction began (true) or ended (false), as an OpenAI member
    /// says it: each start has its end, whatever came of it.
    Compacting(bool),
    /// The ACP session does not advertise the command. No turn was sent.
    CompactUnavailable,
    /// An OpenAI member's request is sent again after its stream said
    /// nothing (true); the resend's first output or end (false).
    Resending(bool),
    /// Its context was compacted: on its own when full (or asked), and the
    /// tokens it held before and after (0 when not given).
    Compacted {
        auto: bool,
        before: u64,
        after: u64,
    },
    /// The shells it runs in the background now (Bash's run_in_background),
    /// each its id and what it does: the whole list, every time it changes.
    Jobs(Vec<(String, String)>),
    /// A subagent the Agent call `id` runs in the background is at work:
    /// what it does now, its last tool and how many calls it made.
    SubAgent {
        id: String,
        doing: String,
        last: String,
        calls: u64,
    },
    /// A step of the subagent the Agent call `parent` runs: one of its tool
    /// calls (ToolUse), their results (ToolResult) or its words (Text).
    Step {
        parent: String,
        event: Box<AgentEvent>,
    },
    /// That subagent ended: its report, or why it failed.
    SubAgentDone {
        id: String,
        is_error: bool,
        report: String,
    },
    /// After its turn, what Claude Code thinks its user would write next
    /// (--prompt-suggestions).
    Suggestion(String),
    /// A process ended before it could accept a user turn. Do not retry.
    LaunchFailed(String),
    Exited,
}

/// What a process says of itself as it starts: its model, Claude Code's
/// version, its permission mode and its MCP servers with their status
/// ("connected", "failed", …); and how Claude Code pays, its
/// `apiKeySource`: "none" on a subscription, else the key's source
/// ("ANTHROPIC_API_KEY", …), its name alone.
#[derive(Clone, Default)]
pub struct Init {
    pub model: String,
    pub version: String,
    pub mode: String,
    pub servers: Vec<(String, String)>,
    pub key_source: String,
}

impl Init {
    /// How the process pays: Api by the key sources Claude Code 2.1.340
    /// names; with "none", an OAuth login, as `login` (its `claude auth
    /// status`) says: a subscription's or the Console's API.
    /// A legacy, an unknown or no source is Unknown.
    pub fn paid(&self, login: crate::store::Paid) -> crate::store::Paid {
        match self.key_source.as_str() {
            "ANTHROPIC_API_KEY" | "apiKeyHelper" | "/login managed key" => crate::store::Paid::Api,
            "none" => login,
            _ => crate::store::Paid::Unknown,
        }
    }
}

/// One usage limit's window ("five_hour", "seven_day", …): the share of it
/// used, 0 to 1, when it resets (unix seconds) and its status ("allowed",
/// "allowed_warning", "rejected").
#[derive(Clone, Debug, PartialEq)]
pub struct Limit {
    pub name: String,
    pub used: f64,
    pub resets: i64,
    pub status: String,
}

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

/// A shell a member runs in the background.
pub struct Job {
    pub id: String,
    /// What it does, as the member described it.
    pub what: String,
    pub since: Instant,
    /// The file its output goes to, once the call that started it says.
    pub out: Option<PathBuf>,
}

/// How many side questions (/btw) a member's next one carries.
pub const SIDE: usize = 3;

pub struct Agent {
    pub name: String,
    pub dir: PathBuf,
    pub status: Status,
    pub project_blocked: Option<(Kind, crate::trust::Blocked)>,
    /// The tool the current turn runs, for the status line.
    pub doing: Option<String>,
    /// When what it does began, when that is not its turn: a compaction.
    /// Until it ends, no tool takes `doing`'s place.
    pub doing_since: Option<Instant>,
    pub api_attempt: Option<Instant>,
    pub api_wait: Option<(Instant, u64, String)>,
    /// When the current turn began.
    pub since: Option<Instant>,
    /// The tokens its context holds, and the model's context size (0 until a
    /// turn ends).
    pub context: u64,
    pub window: u64,
    /// The context size its own /context gave for the model it runs, 0 when
    /// none did: Claude Code compacts by it, where a turn's end gives the
    /// model's largest.
    pub told_window: u64,
    /// Its context at each turn's end since collab started, the last
    /// CONTEXTS of them: a compaction is a drop.
    pub contexts: Vec<u64>,
    /// Its prompt cache: when a reply last read or wrote it, and how long
    /// it lasts from then.
    pub cache: Option<(Instant, Duration)>,
    /// The shells it runs in the background; its process ending ends them.
    pub jobs: Vec<Job>,
    /// Its plan as its last TodoWrite left it: "2/5 · Running the tests",
    /// the item it works on after the count of those done.
    pub plan: Option<String>,
    /// What its process said of itself as it started.
    pub init: Option<Init>,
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
    /// Carried on from a turn kept with no base: what its session spent
    /// before is in `cost_before` already, so its first report adds nothing.
    base_unknown: bool,
    /// Of its dollars, what a Claude member spent on the API in all, from
    /// its turns kept since `turns.api` was added.
    pub api_spent: f64,
    /// How it paid as its turn now running started, Mixed after a change
    /// in it; none with no turn started.
    pub paid_from: Option<crate::store::Paid>,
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
    /// Its own effort (/effort); none: Claude Code's default.
    pub effort: Option<String>,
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
    /// A /context waits for the turn running to end.
    context_due: bool,
    /// Its turn is a /context the person asked for: its reply is read into
    /// the sheet, not the stream.
    pub context_asked: bool,
    /// Its turn was interrupted (/stop, a steer): its end is no failure.
    pub stopped: bool,
    /// Its plan from plan mode waits for its review and the user's
    /// approval: a process starts in plan mode until then.
    pub planning: bool,
    /// Its plan_mode call that waits for its result: only a call that
    /// succeeds puts it in plan mode.
    pub plan_call: Option<String>,
    /// Its process ended with no stop from collab or the person (a crash,
    /// a kill from outside): an error, not a stop.
    pub crashed: bool,
    /// The person signed out of its provider: it does nothing until they
    /// sign in again, and what comes for it waits.
    pub signed_out: bool,
    /// What its process runs, as its model said when it started.
    pub harness: Kind,
    /// The name it had until /rename: its next start tells it, once.
    pub renamed_from: Option<String>,
}

impl Agent {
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
            side: Vec::new(),
            resuming: false,
            first: None,
            joining: None,
            limited: false,
            asked: Vec::new(),
            read_due: false,
            brief_due: false,
            compact_due: false,
            compact_auto: false,
            clear_due: false,
            compacting: false,
            prompt_stale: false,
            prompt: String::new(),
            context_due: false,
            context_asked: false,
            stopped: false,
            planning: false,
            plan_call: None,
            crashed: false,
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
            project_blocked: None,
            doing: None,
            doing_since: None,
            api_attempt: None,
            api_wait: None,
            since: None,
            context: 0,
            window: 0,
            told_window: 0,
            contexts: Vec::new(),
            cache: None,
            jobs: Vec::new(),
            plan: None,
            init: None,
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
            base_unknown: false,
            api_spent: 0.0,
            paid_from: None,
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

    /// Sends `text` as the member's next message: now if it is idle (starting
    /// its process if need be), else when its turn ends. A message's wake
    /// that starts the process waits for its collab server (`joining`).
    pub fn tell(&mut self, about: i64, text: String, paths: &Paths, opts: &Options, ix: usize, tx: &Sender<(usize, AgentEvent)>) -> io::Result<()> {
        match self.status {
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
                self.send_user(&text, suggest)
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
    pub fn flush(&mut self, seen: i64, read: impl FnOnce() -> Option<String>) -> io::Result<()> {
        if self.status != Status::Idle || self.joining.is_some() || self.limited {
            return Ok(());
        }
        // the compaction first; what was queued goes after its turn
        if std::mem::take(&mut self.compact_due) {
            return self.request_compaction();
        }
        if std::mem::take(&mut self.context_due) {
            return self.ask_context();
        }
        let mut fresh = std::mem::take(&mut self.queue);
        let suggest = self.asker(|id| fresh.iter().any(|(q, _)| *q == id), seen);
        // 0: collab's own word, about no message, always goes
        fresh.retain(|(id, _)| *id == 0 || *id > seen);
        if fresh.is_empty() {
            return Ok(());
        }
        let due = std::mem::take(&mut self.read_due);
        let text = match (due || fresh.iter().any(|(id, _)| *id > 0)).then(read).flatten() {
            Some(r) => woken(&fresh, &r),
            None => fresh.into_iter().map(|(_, t)| t).collect::<Vec<_>>().join("\n\n") + if due { READ_FIRST } else { "" },
        };
        self.send_user(&text, suggest)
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
                self.since.get_or_insert_with(Instant::now);
                // its turn is the compaction: said so, from any program
                (self.doing, self.doing_since) = (Some(COMPACTING.into()), Some(Instant::now()));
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
        self.context_due || self.context_asked
    }

    /// Asks Claude Code what fills its context: now if it is idle, else once
    /// its turn ends (not again when that turn is the /context). A member
    /// not running has no context.
    pub fn ask_context(&mut self) -> io::Result<()> {
        if !self.harness.features().context && self.proc.is_some() {
            return Err(io::Error::other("this member's program does not support /context"));
        }
        match self.status {
            Status::Working | Status::Asking => {
                self.context_due = !self.context_asked;
                Ok(())
            }
            Status::Idle => {
                running(&mut self.proc)?.ask_context()?;
                self.works();
                self.context_asked = true;
                self.since.get_or_insert_with(Instant::now);
                Ok(())
            }
            Status::NotStarted | Status::Exited => Ok(()),
        }
    }

    /// Sends `text` as its next turn; `suggest`, the person whose post it
    /// carries, makes that turn end with a guess at their next message.
    fn send_user(&mut self, text: &str, suggest: Option<String>) -> io::Result<()> {
        let briefed;
        let text = if self.brief_due {
            briefed = format!("{}\n\n{text}", self.brief_note);
            &briefed
        } else {
            text
        };
        let turn = harness::Turn { model: self.model.as_deref(), effort: self.effort.as_deref(), planning: self.planning, suggest: suggest.as_deref() };
        running(&mut self.proc)?.send(text, &turn)?;
        self.brief_due = false;
        self.works();
        (self.doing, self.doing_since) = (None, None);
        self.since.get_or_insert_with(Instant::now);
        Ok(())
    }

    /// Its own model from now (none: collab's `default`, else Claude
    /// Code's): a running process switches at once, its next turn on it;
    /// a stopped one starts on it.
    pub fn set_model(&mut self, model: Option<String>, default: Option<&str>) -> io::Result<()> {
        // another company's model runs in another program: its conversation
        // cannot go with it, so the member starts a new one there
        // so too for one not running: the other program cannot go on with
        // the session it kept
        let to = Kind::of(model.as_deref().or(default));
        let moves = to != Kind::of(self.model.as_deref().or(default));
        if moves && matches!(self.status, Status::Working | Status::Asking) {
            return Err(io::Error::other(format!("@{} is at work: move it to another company's model once its turn ends", self.name)));
        }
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
            // the old conversation's points to rewind to went with it
            self.turns.clear();
            self.last_reply.clear();
        }
        if self.proc.is_none() {
            // its last process's model is not the one it starts on next
            if let Some(init) = &mut self.init {
                init.model.clear();
            }
            return Ok(());
        }
        let mut model = self.model.as_deref().or(default);
        if to == Kind::Antigravity {
            model = model.and_then(|m| m.strip_prefix(to.features().prefix));
        }
        running(&mut self.proc)?.set_model(model)
    }

    /// Whether its session, a codex thread, goes on when it moves to `to`:
    /// the wrapper's to OpenAI, which reads it once from its rollout.
    /// An OpenAI session begun here is no codex thread.
    pub fn thread_moves(&self, to: Kind) -> bool {
        (self.harness, to) == (Kind::Wrapper, Kind::OpenAi) && self.session.as_deref().is_some_and(|s| !crate::store::openai_migration::is_openai_session(s))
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
        self.compact_due = false;
        self.context_due = false;
        self.turns.clear();
        self.last_reply.clear();
        true
    }

    /// Its own effort from now (none: Claude Code's default): a running
    /// process switches at once, a stopped one starts on it. Its cache
    /// stays: the model is the same.
    pub fn set_effort(&mut self, effort: Option<String>) -> io::Result<()> {
        self.effort = effort;
        match &mut self.proc {
            Some(p) => p.set_effort(self.effort.as_deref()),
            None => Ok(()),
        }
    }

    /// Stops the shell `id` it runs in the background; its next
    /// background_tasks_changed leaves it out. A Codex member runs none.
    pub fn stop_job(&mut self, id: &str) -> io::Result<()> {
        running(&mut self.proc)?.stop_job(id)
    }

    pub fn interrupt(&mut self) -> io::Result<()> {
        self.compact_due = false;
        if self.harness == Kind::Antigravity && self.joining.take().is_some() {
            // The first wake still waits for the MCP server. Do not let a
            // late join send it after /stop closed this startup.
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
        if self.harness == Kind::Antigravity { crate::harness::antigravity::mode(mode) } else { mode }
    }

    /// A successful Antigravity MCP call keeps its plan marker. ACP tool
    /// reports do not decide whether it entered plan mode.
    pub(crate) fn remember_antigravity_plan(&mut self, paths: &Paths) -> bool {
        if self.harness == Kind::Antigravity && !self.planning && crate::platform::paths::planning_file(&paths.data, &self.name).is_file() {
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

    pub fn on_turn_end(&mut self, cost: f64, window: u64) {
        // its session's spend before, counted again: this one turn's is lost
        if std::mem::take(&mut self.base_unknown) {
            self.cost_before -= cost;
        }
        self.cost_now = cost;
        self.context_asked = false;
        self.compacting = false;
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
        if self.status != Status::Exited {
            self.status = Status::Idle;
        }
        (self.doing, self.doing_since) = (None, None);
        // a call cut off with its turn gets no result
        self.calls.clear();
        self.stopped = false;
    }

    pub fn on_exit(&mut self) {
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
        self.jobs.clear();
        // a /compact or /context it died in never ends: its next start
        // would refuse a compaction and read its first reply as a sheet
        self.compacting = false;
        self.context_asked = false;
    }

    /// What its program starts with; `place` is its place's text, as
    /// `place` gives it.
    fn launch<'a>(&'a self, paths: &'a Paths, opts: &'a Options, place: &'a str, rewind_at: Option<&'a str>) -> harness::Launch<'a> {
        harness::Launch {
            name: &self.name,
            dir: &self.dir,
            paths,
            model: self.model.as_deref().or(opts.model.as_deref()),
            effort: self.effort.as_deref(),
            session: self.session.as_deref(),
            origin: self.origin.as_deref(),
            rewind_at,
            place,
            mode: self.mode(opts),
            edits: matches!(base_mode(opts), "auto" | "acceptEdits" | "accept-edits"),
            group: opts.name.as_deref(),
            hub: opts.hub.as_ref(),
        }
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
        let place = self.place(paths, &opts.human);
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

    /// A new session begins with this process's system prompt and tool
    /// list; one it continues began with those kept in the data, else with
    /// an outside session's.
    fn prompt_check(&mut self, paths: &Paths) {
        if self.session.is_none() && self.origin.is_none() {
            self.prompt_taken(paths);
        } else {
            self.prompt_stale = std::fs::read_to_string(prompt_file(paths, &self.name)).ok().as_deref() != Some(self.prompt.as_str());
        }
    }

    /// Its session has this process's system prompt and tool list now: a
    /// new session began with them, or a compaction took them.
    pub fn prompt_taken(&mut self, paths: &Paths) {
        self.prompt_stale = false;
        if self.prompt.is_empty() {
            return;
        }
        let file = prompt_file(paths, &self.name);
        let kept = file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&file, &self.prompt));
        if let Err(e) = kept {
            crate::log!("collab: keeping @{}'s prompt: {e}", self.name);
        }
    }

    /// A side answer joins the side thread, which keeps the last `SIDE`.
    pub fn side_answer(&mut self, question: String, answer: String) {
        self.side.push((question, answer));
        let over = self.side.len().saturating_sub(SIDE);
        self.side.drain(..over);
    }

    fn start(&mut self, paths: &Paths, opts: &Options, ix: usize, tx: &Sender<(usize, AgentEvent)>) -> io::Result<()> {
        self.harness = Kind::of(self.model.as_deref().or(opts.model.as_deref()));
        if self.project_blocked.is_some_and(|(provider, _)| provider != self.harness) {
            self.project_blocked = None;
        }
        self.remember_antigravity_plan(paths);
        // a unit test starts no real member: each was a paid Opus session
        // in /tmp, thousands a day
        if cfg!(test) {
            return Err(test_start(self.harness, &self.launch(paths, opts, "", self.rewind_at.as_deref())));
        }
        // a new session counts from nothing: its spend so far is left behind
        if self.session.is_none() {
            self.cost_before += self.cost_now;
            self.cost_now = 0.0;
        }
        if self.harness == Kind::Antigravity && self.planning {
            let file = crate::platform::paths::planning_file(&paths.data, &self.name);
            // A restart between removing the marker and recording approval
            // finds the plan still waiting. Restore its hook protection.
            if !file.is_file() {
                file.parent().map_or(Ok(()), std::fs::create_dir_all)?;
                std::fs::write(file, "")?;
            }
        }
        if let Some(note) = self.first_note() {
            self.brief_note = note;
            self.brief_due = true;
        }
        if self.renamed_from.take().is_some() {
            let _ = std::fs::remove_file(renamed_file(paths, &self.name));
        }
        let place = self.place(paths, &opts.human);
        let started = self.harness.start(&self.launch(paths, opts, &place, self.rewind_at.as_deref()), ix, tx)?;
        if self.harness == Kind::Antigravity {
            self.project_blocked = None;
        }
        self.rewind_at = None;
        self.resuming = started.resuming;
        match started.prompt {
            // a new session begins with this system prompt and tool list;
            // one it continues began with those kept in the data
            Some(p) => {
                self.prompt = p;
                self.prompt_check(paths);
            }
            None => {
                self.prompt.clear();
                self.prompt_stale = false;
            }
        }
        self.proc = Some(started.proc);
        self.status = Status::Idle;
        self.crashed = false;
        // a new process says anew how it started: a collab server failing
        // again after a restart is said again
        self.init = None;
        self.login = crate::store::Paid::Unknown;
        self.paid_from = None;
        Ok(())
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
        }
        self.status = Status::Working;
    }

    /// What a member starting a conversation is told with its first message:
    /// one continuing an outside session, that it now goes on in the group,
    /// whose brief its system prompt has now; a new one, to understand the
    /// group before it acts. A resumed Antigravity session gets the new tool.
    fn first_note(&self) -> Option<String> {
        let note = match (&self.session, &self.origin) {
            (Some(_), _) => self.renamed_from.as_ref().map(|old| {
                format!(
                    "[collab] The user renamed you: you were @{old}, from now on you are @{name}. Your branch, \
                     worktree, tasks and reviews go with you under your new name; what you posted before stays \
                     as @{old}.",
                    name = self.name
                )
            }),
            (None, Some(_)) => Some(format!(
                "[collab] This conversation now goes on inside collab: from here on you are @{name}, a member of \
                 the group your system prompt describes, with collab's tools (read, post, task, claim, done). \
                 What came before stays yours: bring it to the group where it helps.",
                name = self.name
            )),
            // one cleared with its plan waiting knows no plan of its own
            (None, None) if self.planning => Some(format!(
                "{NEWCOMER} A plan you posted before this conversation waits for its approval, and you are in plan \
                 mode until it is approved: `query` the group's messages of kind plan for it."
            )),
            (None, None) => Some(NEWCOMER.to_owned()),
        };
        if self.harness == Kind::Antigravity && self.session.is_some() {
            let plan = crate::harness::antigravity::PLAN_NOTE;
            return Some(note.map_or_else(|| plan.to_owned(), |note| format!("{note}\n\n{plan}")));
        }
        note
    }

    /// Where this member works, for its system prompt.
    fn place(&self, paths: &Paths, human: &str) -> String {
        let who = format!(
            "collab: the user is @{human} in the group; messages from collab start with [collab]. \
             The user watches your conversation and the group's messages in one stream: end a turn with \
             at most a short line, and never repeat what you posted to the group. "
        );
        // a member that continues an outside session runs where it began, the
        // root, and works in a worktree of its own like the others
        let joined = self.origin.as_ref().map(|_| workdir(paths, &self.name)).filter(|w| *w != paths.root);
        if self.origin.is_some() && joined.is_none() {
            return who
                + &format!(
                    "You work in the main checkout, {root}, where your conversation began. The other members \
                     work in git worktrees under {data}/worktrees/<name>, each on the branch \
                     collab/<name>: review their work there.",
                    root = paths.root.display(),
                    data = paths.data.display()
                );
        }
        let who = match &joined {
            Some(w) => who + &format!("Your conversation began in the main checkout, so your shell starts there: your worktree is {}. ", w.display()),
            None => who,
        };
        if self.dir == paths.root && joined.is_none() {
            return who
                + "Every member works in this same directory, so coordinate before editing a file \
                   another member may be editing.";
        }
        let base = Command::new("git")
            .arg("-C")
            .arg(&paths.root)
            .args(["rev-parse", "--abbrev-ref", "HEAD"])
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .filter(|b| !b.is_empty() && b != "HEAD")
            .map_or_else(String::new, |b| {
                format!(
                    " It was made from {b}, the main checkout's branch: compare with {b}. Before asking for \
                     review, rebase your branch on {b} and resolve any conflicts yourself; once a reviewer \
                     approves, call the `ready` tool: collab fast-forwards {b} to that commit."
                )
            });
        who + &format!(
            "You work in your own git worktree, on the branch collab/{name}.{base} Every member has one \
             next to yours: ../<name> is theirs. Commit finished work on your branch so the others can \
             review it, and read their work in their worktree. The main checkout is {root}: do not change \
             it unless the user asks. {data}/main is the main checkout's last commit, kept by collab: \
             build, measure or try the main branch there (a before, a review's compare), never change it. \
             Each merge moves it, even mid-build, and a pull made outside collab reaches it only at collab's next \
             merge or start: `git -C {data}/main log -1` shows where it is.",
            name = self.name,
            root = paths.root.display(),
            data = paths.data.display()
        )
    }

    /// Stops the member for good: /kill. A later /spawn of the name brings
    /// it back.
    pub fn remove(&mut self) {
        self.kill();
        self.removed = true;
        self.queue.clear();
        self.status = Status::Exited;
        (self.doing, self.doing_since) = (None, None);
        self.since = None;
    }

    pub fn kill(&mut self) {
        if let Some(mut p) = self.proc.take() {
            p.kill();
        }
    }

    pub(crate) fn take_process(&mut self) -> Option<Box<dyn Harness>> {
        self.proc.take()
    }
}

/// Where member `name`'s session's system prompt and tool list are kept.
fn prompt_file(paths: &Paths, name: &str) -> PathBuf {
    paths.data.join("prompt").join(name)
}

/// Where the name member `name` had until /rename is kept until it is
/// told: a restart before its next start does not lose it.
fn renamed_file(paths: &Paths, name: &str) -> PathBuf {
    paths.data.join("renamed").join(name)
}

/// Keeps that member `new` was `old`, for its next start to tell it.
pub fn keep_renamed(paths: &Paths, old: &str, new: &str) {
    let file = renamed_file(paths, new);
    let kept = file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&file, old));
    if let Err(e) = kept {
        crate::log!("collab: keeping @{new}'s old name: {e}");
    }
    // renamed again before it was told: only its last name is told
    let _ = std::fs::remove_file(renamed_file(paths, old));
}

/// The name member `name` had, if it was renamed and not told yet.
pub fn kept_renamed(paths: &Paths, name: &str) -> Option<String> {
    std::fs::read_to_string(renamed_file(paths, name)).ok().map(|n| n.trim().to_owned()).filter(|n| !n.is_empty())
}

/// What a member does while its context is compacted: its card, and the
/// others' `read`.
pub const COMPACTING: &str = "compacting";

/// What an OpenAI member does while a request goes again after its stream
/// said nothing.
pub const RESENDING: &str = "no reply · sent again";

/// What a new member is told with its first message: the group was here
/// before it, so it learns what the group knows before it decides (carol
/// hunted the whole disk for a file the group's history named).
pub const NEWCOMER: &str = "[collab] Your conversation starts here; the group's may be older. Understand before \
     you act: after `read`, `query` the group's history for what touches your work (what was decided, tried and \
     found, and where things are: a file, a path, a command), and decide only then. What the group already knows, \
     do not hunt for.";

/// The turn a Codex member's `plan_mode` call starts, in plan mode.
pub const PLAN_TURN: &str = "You are in plan mode now: read what the work touches, then write the plan. \
collab posts it, a member reviews it, the user approves it, and your next turn after the approval leaves plan mode.";

/// What collab's own word that should carry a member's read says when the
/// read cannot be had.
pub const READ_FIRST: &str = "\n\nCall `read` first: it has everything new in the group and the task board.";

/// Whom the user's message to no one is for, in an advisor's wake: its
/// first line, which collab writes, so no message's text can make it.
pub const FOR_PLAN: &str = "everyone, for you to plan";

/// What an advisor's wake for the user's message to no one adds, after the
/// message.
pub const PLAN_IT: &str = "\n\nPlan it and add its tasks; the writer claims them.";

/// What a member is told with its read: each message's wake ("[collab] #7
/// @ann wrote to you:\nbody\n\nCall `read` first…", `items` about message 7)
/// is cut to its first line, as the read after it has the message whole;
/// collab's own word (about 0) stays as it is; so does an advisor's
/// PLAN_IT, which the read does not have. Saves the member a read.
pub fn woken(items: &[(i64, String)], read: &str) -> String {
    let mut out = String::new();
    for (about, t) in items {
        match t.split_once(":\n").filter(|_| *about > 0) {
            Some((head, _)) => {
                out.push_str(head);
                out.push('.');
                if head.ends_with(FOR_PLAN) {
                    out.push_str(PLAN_IT);
                }
            }
            None => out.push_str(t),
        }
        out.push_str("\n\n");
    }
    out.push_str("Your read, done for you (no need to call read now):\n");
    out.push_str(read);
    out
}

/// A start a unit test asked for: (program, model, session).
#[cfg(test)]
pub(crate) type TestStart = (Kind, Option<String>, Option<String>);

#[cfg(test)]
thread_local! {
    /// Each start a unit test asked for.
    pub(crate) static STARTS: std::cell::RefCell<Vec<TestStart>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// A unit test's start: kept in `STARTS`, and refused.
#[cfg(test)]
fn test_start(kind: Kind, l: &harness::Launch) -> io::Error {
    STARTS.with_borrow_mut(|s| s.push((kind, l.model.map(str::to_owned), l.session.map(str::to_owned))));
    io::Error::other(format!("a unit test starts no {kind:?} member"))
}

#[cfg(not(test))]
fn test_start(_: Kind, _: &harness::Launch) -> io::Error {
    unreachable!("only a unit test refuses a start")
}

/// Gives each member a git worktree under `worktrees` in the data, on its own
/// branch. Outside a git repository every member works in the root.
pub fn workdir(paths: &Paths, name: &str) -> PathBuf {
    let dir = paths.data.join("worktrees").join(name);
    if dir.exists() {
        // a move the last run left half done, before the member runs
        if let Err(e) = crate::runtime::move_lines::recover_member(&paths.data, name) {
            crate::log!("collab: @{name}'s interrupted move_lines: {e}");
        }
        return dir;
    }
    let git = |args: &[&str]| {
        Command::new("git").arg("-C").arg(&paths.root).args(args).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
    };
    if !git(&["rev-parse", "--verify", "HEAD"]) {
        return paths.root.clone(); // no git, or no commit to branch from
    }
    let branch = format!("collab/{name}");
    let d = dir.to_string_lossy();
    if git(&["worktree", "add", "-b", &branch, &d]) || git(&["worktree", "add", &d, &branch]) {
        dir
    } else {
        crate::log!("collab: no worktree for @{name}; it works in the root");
        paths.root.clone()
    }
}

/// Moves member `old`'s branch, worktree and env file to `new`'s names
/// (/rename @old new); its uncommitted files go with the worktree. One
/// that works in the root has none to move. All or nothing: a step that
/// fails undoes those before it. The worktree it works in now.
pub fn rename_tree(paths: &Paths, old: &str, new: &str) -> Result<PathBuf, String> {
    let git = |args: &[&str]| {
        let out = Command::new("git").arg("-C").arg(&paths.root).args(args).stdout(Stdio::null()).stderr(Stdio::piped()).output();
        match out {
            Ok(o) if o.status.success() => Ok(()),
            Ok(o) => Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim())),
            Err(e) => Err(format!("git: {e}")),
        }
    };
    rename_free(paths, new)?;
    let trees = paths.data.join("worktrees");
    let (from, to) = (trees.join(old), trees.join(new));
    let env = paths.data.join("env");
    let (ob, nb) = (format!("collab/{old}"), format!("collab/{new}"));
    let moved = from.exists();
    if moved {
        git(&["branch", "-m", &ob, &nb])?;
        if let Err(e) = git(&["worktree", "move", &from.to_string_lossy(), &to.to_string_lossy()]) {
            let _ = git(&["branch", "-m", &nb, &ob]);
            return Err(e);
        }
    }
    if env.join(old).exists()
        && let Err(e) = std::fs::rename(env.join(old), env.join(new))
    {
        if moved {
            let _ = git(&["worktree", "move", &to.to_string_lossy(), &from.to_string_lossy()]);
            let _ = git(&["branch", "-m", &nb, &ob]);
        }
        return Err(format!("{}: {e}", env.join(old).display()));
    }
    Ok(if moved { to } else { paths.root.clone() })
}

/// Refused when a worktree or an env file is there under `new`'s name:
/// a rename would move onto it.
pub fn rename_free(paths: &Paths, new: &str) -> Result<(), String> {
    if let Some(there) = [paths.data.join("worktrees").join(new), paths.data.join("env").join(new)].into_iter().find(|p| p.exists()) {
        return Err(format!("{} is there already", there.display()));
    }
    // nor its branch: an undo would find one under both names
    let branch = format!("refs/heads/collab/{new}");
    let has =
        Command::new("git").arg("-C").arg(&paths.root).args(["rev-parse", "--verify", "--quiet", &branch]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    match has {
        Ok(s) if s.success() => Err(format!("branch collab/{new} is there already")),
        _ => Ok(()),
    }
}

/// Finishes what rename_tree began before collab stopped: each of the
/// branch, the worktree and the env file still under `old`'s name moves
/// to `new`'s; one there under both names is not this rename's to finish.
pub fn finish_tree(paths: &Paths, old: &str, new: &str) -> Result<(), String> {
    let git = |args: &[&str]| Command::new("git").arg("-C").arg(&paths.root).args(args).stdout(Stdio::null()).stderr(Stdio::piped()).output();
    let has = |b: &str| git(&["rev-parse", "--verify", "--quiet", &format!("refs/heads/{b}")]).is_ok_and(|o| o.status.success());
    let run = |args: &[&str]| match git(args) {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim())),
        Err(e) => Err(format!("git: {e}")),
    };
    let (ob, nb) = (format!("collab/{old}"), format!("collab/{new}"));
    let (trees, env) = (paths.data.join("worktrees"), paths.data.join("env"));
    let (from, to) = (trees.join(old), trees.join(new));
    let branch = (has(&ob), has(&nb));
    // nothing moves when one is
    for (both, what) in [
        (branch == (true, true), ob.clone()),
        (from.exists() && to.exists(), from.display().to_string()),
        (env.join(old).exists() && env.join(new).exists(), env.join(old).display().to_string()),
    ] {
        if both {
            return Err(format!("{what} is there under both @{old}'s and @{new}'s names"));
        }
    }
    if branch.0 {
        run(&["branch", "-m", &ob, &nb])?;
    }
    if from.exists() {
        run(&["worktree", "move", &from.to_string_lossy(), &to.to_string_lossy()])?;
    }
    if env.join(old).exists() {
        std::fs::rename(env.join(old), env.join(new)).map_err(|e| format!("{}: {e}", env.join(old).display()))?;
    }
    Ok(())
}

/// Puts `main` in the data, a detached worktree, at the main checkout's
/// HEAD: where members build, measure or try the main branch without a
/// build of their own. Made at start, moved on each merge; its untracked
/// files (a build) stay. Outside a git repository there is none.
pub fn main_tree(paths: &Paths) {
    let dir = paths.data.join("main");
    let git = |at: &Path, args: &[&str]| Command::new("git").arg("-C").arg(at).args(args).stderr(Stdio::null()).output().ok().filter(|o| o.status.success());
    let Some(head) = git(&paths.root, &["rev-parse", "--verify", "HEAD"]) else {
        return;
    };
    let head = String::from_utf8_lossy(&head.stdout).trim().to_owned();
    let moved = if dir.exists() {
        git(&dir, &["checkout", "--quiet", "--force", "--detach", &head])
    } else {
        git(&paths.root, &["worktree", "add", "--quiet", "--detach", &dir.to_string_lossy(), &head])
    };
    if moved.is_none() {
        crate::log!("collab: {} could not be put at {head}", dir.display());
    }
}

/// How big a build may grow before a restart removes it.
pub const BUILD_LIMIT: u64 = 10 << 30;

/// Removes the builds in the data that grew past `limit` bytes: each
/// member's `target`, main's and the check's. Members never clean them,
/// so each grew to tens of gigabytes; at a restart none of them runs,
/// and the next build makes it again.
pub fn clean_builds(paths: &Paths, limit: u64) {
    let mut builds = vec![paths.data.join("main").join("target"), paths.data.join("check-target")];
    if let Ok(dirs) = std::fs::read_dir(paths.data.join("worktrees")) {
        builds.extend(dirs.flatten().map(|d| d.path().join("target")));
    }
    for dir in builds {
        let size = size(&dir);
        if size > limit {
            match std::fs::remove_dir_all(&dir) {
                Ok(()) => crate::log!("collab: removed {} ({} GB)", dir.display(), size >> 30),
                Err(e) => crate::log!("collab: could not remove {}: {e}", dir.display()),
            }
        }
    }
}

/// The bytes of the files under `path`, its links not followed.
fn size(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return 0 };
    if !meta.is_dir() {
        return meta.len();
    }
    std::fs::read_dir(path).map_or(0, |dirs| dirs.flatten().map(|d| size(&d.path())).sum())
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
pub fn summary(name: &str, input: &Value, dir: &Path) -> String {
    let field = |k: &str| input[k].as_str().unwrap_or_default();
    let path = |k: &str| {
        let p = field(k);
        Path::new(p).strip_prefix(dir).map_or(p.to_owned(), |r| r.display().to_string())
    };
    let what = match name {
        name if name.starts_with("mcp__collab__") => return collab_summary(&name[13..], input),
        "Bash" => heredoc_arg(field("command")).unwrap_or_else(|| field("command").to_owned()),
        // an OpenAI member's patch asked: each file it changes
        "Write" | "Edit" | "MultiEdit" if input["changes"].is_array() => {
            input["changes"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")
        }
        "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => path("file_path"),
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
            if let Some(heading) = harness::antigravity::tool_summary(name, input, dir) {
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
    if what.is_empty() { name.to_owned() } else { format!("{name} {what}") }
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
    (name.starts_with("mcp__collab__") && name != "mcp__collab__move_lines") || name == "ToolSearch"
}

/// Whether `name` is a member's name as the TUI handles it.
pub fn find(agents: &[Agent], name: &str) -> Option<usize> {
    agents.iter().position(|a| a.name == name)
}

#[cfg(test)]
mod tests;
