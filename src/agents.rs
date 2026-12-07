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

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::codex;
use crate::paths::Paths;

/// The permission rules the person allowed always, in the group's data
/// directory, one a line as `--allowedTools` takes them ("Bash(cargo
/// test:*)"): every member starts with them, so an "always" outlives the
/// member's session and holds for the whole group.
pub const ALLOWED: &str = "allowed";

/// Claude Code's switch for the claude.ai connectors (Claude Docs, Gmail...),
/// off in a member unless the person set it: the MCP servers of the project
/// and the user's own config still load.
const NO_CONNECTORS: (&str, &str) = ("ENABLE_CLAUDEAI_MCP_SERVERS", "false");

/// The built-in tools a member starts with: what its work uses. Each tool's
/// definition is in every call's prefix; Claude Code's full set made it 30k
/// tokens, this with skill descriptions cut 18k, skills kept (task 725,
/// semih #6978, #6982). collab's own tools come from its server, not this.
const TOOLS: &str = "Bash,Read,Edit,Write,EnterPlanMode,ExitPlanMode,ToolSearch,WebSearch,WebFetch,AskUserQuestion,TaskStop,Skill";

/// The person's own list in `COLLAB_TOOLS` (`set`) over [`TOOLS`];
/// `default` is Claude Code's full set, no `--tools` at all.
fn tools(set: Option<&str>) -> Option<&str> {
    match set {
        Some("default") => None,
        Some(t) => Some(t),
        None => Some(TOOLS),
    }
}

/// The /compact collab sends, with what its summary keeps: what is lost is
/// read again after it, at a cost (semih's token report, #6753).
const COMPACT: &str = "/compact Keep: the tasks you hold or review (ids, titles, state), your branch and what on it is not merged, \
review findings not yet fixed, decisions the group made, and the files and line ranges you were working in. \
Drop tool output already acted on.";

/// How many turns' contexts a member keeps, for the Spend sheet's line.
pub const CONTEXTS: usize = 200;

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
    out
}

/// Claude Code's suggestions for a request, with an allow rule added when
/// they have none (an edit's only switches the session to acceptEdits, some
/// commands' are empty), so that always is always a rule the group keeps:
/// the exact command for Bash, the tool otherwise. A command of several
/// lines gets none: `allowed` keeps a rule a line, so its lines would come
/// back as rules of their own.
fn with_rule(suggestions: Value, tool: &str, input: &Value) -> Value {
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
    std::fs::read_to_string(paths.data.join(ALLOWED))
        .map(|t| t.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('-')).map(str::to_owned).collect())
        .unwrap_or_default()
}

/// Keeps `rules` among the group's, each once; one with a line break is
/// not kept, as its lines would read as rules of their own.
pub fn keep_allowed(paths: &Paths, rules: &[String]) -> io::Result<()> {
    let mut all = allowed(paths);
    let before = all.len();
    for r in rules {
        if !r.contains(['\n', '\r']) && !all.contains(r) {
            all.push(r.clone());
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

pub enum AgentEvent {
    Text(String),
    /// A piece of text as it is written; the whole of it comes as `Text`.
    Delta(String),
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
    AskWithdrawn {
        request_id: String,
    },
    /// The tokens the member's context holds, after one of its replies, and
    /// how long the prompt cache it wrote lasts (none if it wrote none).
    Context(u64, Option<Duration>),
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
    /// What the process said of itself as it started.
    Init(Init),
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
    Exited,
}

/// Claude Code's request to switch a running process to `model`; none:
/// its own default.
fn set_model(model: Option<&str>) -> Value {
    json!({"type": "control_request", "request_id": "model", "request": {"subtype": "set_model", "model": model.unwrap_or("default")}})
}

/// Claude Code's request to set a running process's effort; none: its own
/// default.
fn set_effort(effort: Option<&str>) -> Value {
    json!({"type": "control_request", "request_id": "effort", "request": {"subtype": "apply_flag_settings", "settings": {"effortLevel": effort}}})
}

/// Claude Code's request to stop the background task `id`.
fn stop_task(id: &str) -> Value {
    json!({"type": "control_request", "request_id": "stop_task", "request": {"subtype": "stop_task", "task_id": id}})
}

/// What a process says of itself as it starts: its model, Claude Code's
/// version, its permission mode and its MCP servers with their status
/// ("connected", "failed", …).
#[derive(Clone, Default)]
pub struct Init {
    pub model: String,
    pub version: String,
    pub mode: String,
    pub servers: Vec<(String, String)>,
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

/// What a member runs: Claude Code, or OpenAI's codex.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Harness {
    #[default]
    Claude,
    Codex,
}

impl Harness {
    /// What runs `model`, by its company: "openai/gpt-…" codex; any other,
    /// "anthropic/…" or a bare "opus", Claude Code (semih #7321).
    pub fn of(model: Option<&str>) -> Harness {
        match model {
            Some(m) if m.starts_with("openai/") => Harness::Codex,
            _ => Harness::Claude,
        }
    }
}

pub struct Agent {
    pub name: String,
    pub dir: PathBuf,
    pub status: Status,
    /// The tool the current turn runs, for the status line.
    pub doing: Option<String>,
    /// When the current turn began.
    pub since: Option<Instant>,
    /// The tokens its context holds, and the model's context size (0 until a
    /// turn ends).
    pub context: u64,
    pub window: u64,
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
    /// Dollars spent in the sessions it left.
    cost_before: f64,
    /// Dollars its session reported: a process that resumes or forks a
    /// session counts from that session's start, earlier processes' spend
    /// included.
    cost_now: f64,
    /// Carried on from a turn kept with no base: what its session spent
    /// before is in `cost_before` already, so its first report adds nothing.
    base_unknown: bool,
    proc: Option<Proc>,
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
    pub joining: bool,
    /// Whether its next message, collab's own word, carries its read too
    /// (a restart's wake), or else asks for one.
    pub read_due: bool,
    /// Whether the brief still has to ride on the next message: a continued
    /// session may keep the system prompt it began with.
    brief_due: bool,
    brief_note: String,
    /// A /compact waits for the turn running to end.
    compact_due: bool,
    /// Its turn is a /compact: neither its end nor a merge on the way
    /// compacts it again.
    pub compacting: bool,
    /// The session it continues began with another system prompt or tool
    /// list than this process's, which a resumed session keeps until a
    /// compaction takes this one (Fable via semih #7099 §1.3).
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
    /// What its process runs, as its model said when it started.
    pub harness: Harness,
}

struct Proc {
    child: Child,
    input: Input,
}

/// Where a process's input goes: Claude Code's stdin, stream-json; codex
/// app-server's JSON-RPC, which its reader thread shares.
enum Input {
    Claude(ChildStdin),
    Codex(Arc<Mutex<codex::Rpc>>),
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
            joining: false,
            read_due: false,
            brief_due: false,
            compact_due: false,
            compacting: false,
            prompt_stale: false,
            prompt: String::new(),
            context_due: false,
            context_asked: false,
            stopped: false,
            planning: false,
            harness: Harness::Claude,
            removed: false,
            calls: HashMap::new(),
            repeat: None,
            over: Vec::new(),
            brief_note: String::new(),
            name: name.to_owned(),
            dir,
            status: Status::NotStarted,
            doing: None,
            since: None,
            context: 0,
            window: 0,
            contexts: Vec::new(),
            cache: None,
            jobs: Vec::new(),
            plan: None,
            init: None,
            queue: Vec::new(),
            cost_before: 0.0,
            cost_now: 0.0,
            base_unknown: false,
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
            Status::Idle if self.joining => {
                self.queue.push((about, text));
                Ok(())
            }
            Status::NotStarted | Status::Exited => {
                self.start(paths, opts, ix, tx)?;
                if about > 0 || self.read_due {
                    self.queue.push((about, text));
                    self.joining = true;
                    return Ok(());
                }
                if self.resuming {
                    self.first = Some(text.clone());
                }
                self.send_user(&text)
            }
            Status::Idle => self.send_user(&text),
        }
    }

    /// After a turn: sends what was queued meanwhile, as one message,
    /// leaving out what the member already read in the group (up to `seen`)
    /// during that turn: a turn about it would only say there is nothing new.
    /// A message's wake goes with the member's read (`read`, None when it
    /// cannot be had), as `woken` makes it.
    pub fn flush(&mut self, seen: i64, read: impl FnOnce() -> Option<String>) -> io::Result<()> {
        if self.status != Status::Idle {
            return Ok(());
        }
        // the compaction first; what was queued goes after its turn
        if std::mem::take(&mut self.compact_due) {
            return self.compact();
        }
        if std::mem::take(&mut self.context_due) {
            return self.ask_context();
        }
        let mut fresh = std::mem::take(&mut self.queue);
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
        self.send_user(&text)
    }

    /// Compacts its context, keeping what its work goes on from: now if it
    /// is idle, else once its turn ends. A member not running has nothing to
    /// compact, and one compacting now nothing more: a second would only
    /// summarize the summary.
    pub fn compact(&mut self) -> io::Result<()> {
        if self.compacting {
            return Ok(());
        }
        match self.status {
            Status::Working | Status::Asking => {
                self.compact_due = true;
                Ok(())
            }
            Status::Idle => {
                match self.harness {
                    // Claude Code's command, alone in its message: the brief waits
                    Harness::Claude => self.write(&json!({"type": "user", "message": {"role": "user", "content": COMPACT}}))?,
                    // a turn of its own, which ends as any does
                    Harness::Codex => self.rpc("thread/compact/start", json!({}))?,
                }
                self.status = Status::Working;
                self.compacting = true;
                self.since.get_or_insert_with(Instant::now);
                Ok(())
            }
            Status::NotStarted | Status::Exited => Ok(()),
        }
    }

    /// Whether a /context it was asked waits for its reply.
    pub fn context_waits(&self) -> bool {
        self.context_due || self.context_asked
    }

    /// Asks Claude Code what fills its context: now if it is idle, else once
    /// its turn ends (not again when that turn is the /context). A member
    /// not running has no context.
    pub fn ask_context(&mut self) -> io::Result<()> {
        if self.harness == Harness::Codex && self.proc.is_some() {
            return Err(io::Error::other("/context is Claude Code's: a Codex member has none"));
        }
        match self.status {
            Status::Working | Status::Asking => {
                self.context_due = !self.context_asked;
                Ok(())
            }
            Status::Idle => {
                // a local command: no model call, its table is the reply
                self.write(&json!({"type": "user", "message": {"role": "user", "content": "/context"}}))?;
                self.status = Status::Working;
                self.context_asked = true;
                self.since.get_or_insert_with(Instant::now);
                Ok(())
            }
            Status::NotStarted | Status::Exited => Ok(()),
        }
    }

    fn send_user(&mut self, text: &str) -> io::Result<()> {
        let text = if self.brief_due { format!("{}\n\n{text}", self.brief_note) } else { text.to_owned() };
        match self.harness {
            Harness::Claude => self.write(&json!({"type": "user", "message": {"role": "user", "content": text}}))?,
            // its model and effort go with each turn; plan mode too, and its
            // end once the plan is approved
            Harness::Codex => {
                let mut turn = json!({
                    "input": [{"type": "text", "text": text}],
                    "collaborationMode": if self.planning { "plan" } else { "default" },
                });
                if let Some(m) = self.model.as_deref().and_then(|m| m.strip_prefix("openai/")) {
                    turn["model"] = m.into();
                }
                if let Some(e) = &self.effort {
                    turn["effort"] = e.as_str().into();
                }
                self.rpc("turn/start", turn)?;
            }
        }
        self.brief_due = false;
        self.status = Status::Working;
        self.doing = None;
        self.since.get_or_insert_with(Instant::now);
        Ok(())
    }

    /// Its own model from now (none: collab's `default`, else Claude
    /// Code's): a running process switches at once, its next turn on it;
    /// a stopped one starts on it.
    pub fn set_model(&mut self, model: Option<String>, default: Option<&str>) -> io::Result<()> {
        // another company's model runs in another program: its conversation
        // cannot go with it, so the member starts a new one there
        let moves = self.proc.is_some() && Harness::of(model.as_deref().or(default)) != self.harness;
        if moves && matches!(self.status, Status::Working | Status::Asking) {
            return Err(io::Error::other(format!("@{} is at work: move it to another company's model once its turn ends", self.name)));
        }
        self.model = model;
        // a new model reads none of the old one's cache
        self.cache = None;
        if moves {
            self.kill();
            self.session = None;
            // its next message starts the other program
            self.status = Status::Exited;
        }
        if self.proc.is_none() {
            // its last process's model is not the one it starts on next
            if let Some(init) = &mut self.init {
                init.model.clear();
            }
            return Ok(());
        }
        match self.harness {
            Harness::Claude => self.write(&set_model(self.model.as_deref().or(default))),
            // its next turn carries it
            Harness::Codex => Ok(()),
        }
    }

    /// Its own effort from now (none: Claude Code's default): a running
    /// process switches at once, a stopped one starts on it. Its cache
    /// stays: the model is the same.
    pub fn set_effort(&mut self, effort: Option<String>) -> io::Result<()> {
        self.effort = effort;
        // a Codex member's next turn carries it
        if self.proc.is_none() || self.harness == Harness::Codex {
            return Ok(());
        }
        self.write(&set_effort(self.effort.as_deref()))
    }

    /// Stops the shell `id` it runs in the background; its next
    /// background_tasks_changed leaves it out. A Codex member runs none.
    pub fn stop_job(&mut self, id: &str) -> io::Result<()> {
        match self.harness {
            Harness::Claude => self.write(&stop_task(id)),
            Harness::Codex => Ok(()),
        }
    }

    pub fn interrupt(&mut self) -> io::Result<()> {
        if matches!(self.status, Status::Working | Status::Asking) {
            match self.harness {
                Harness::Claude => self.write(&json!({"type": "control_request", "request_id": "stop", "request": {"subtype": "interrupt"}}))?,
                Harness::Codex => self.rpc("turn/interrupt", json!({}))?,
            }
            self.stopped = true;
        }
        Ok(())
    }

    /// Its permission mode: plan while its plan waits, else auto, where
    /// Claude Code's classifier allows what is safe and the user answers
    /// only the rest, or the one collab was started with.
    fn mode<'a>(&self, opts: &'a Options) -> &'a str {
        if self.planning { "plan" } else { opts.permission_mode.as_deref().unwrap_or("auto") }
    }

    /// Its plan approved: out of plan mode, a running process at once.
    pub fn leave_plan(&mut self, opts: &Options) -> io::Result<()> {
        self.planning = false;
        // a Codex member's next turn leaves plan mode
        if self.proc.is_none() || self.harness == Harness::Codex {
            return Ok(());
        }
        let mode = self.mode(opts);
        self.write(&json!({"type": "control_request", "request_id": "mode", "request": {"subtype": "set_permission_mode", "mode": mode}}))
    }

    /// Refuses a permission request with `message`, which it reads.
    pub fn refuse(&mut self, request_id: &str, message: &str) -> io::Result<()> {
        if self.harness == Harness::Codex {
            // its plan's Ask is no request: nothing waits for the answer
            if request_id.starts_with(codex::PLAN_ASK) {
                return Ok(());
            }
            return self.decide(request_id, "decline");
        }
        self.write(&json!({"type": "control_response", "response": {"subtype": "success", "request_id": request_id, "response": {"behavior": "deny", "message": message}}}))
    }

    /// Answers a permission request. `always` also applies Claude Code's
    /// suggested rules for the rest of the session; the group keeps them
    /// (see `ALLOWED`).
    pub fn answer(&mut self, request_id: &str, input: &Value, suggestions: &Value, allow: bool, always: bool) -> io::Result<()> {
        if self.harness == Harness::Codex {
            let decision = match (allow, always) {
                (false, _) => "decline",
                (true, false) => "accept",
                (true, true) => "acceptForSession",
            };
            return self.decide(request_id, decision);
        }
        let response = if allow {
            let mut r = json!({"behavior": "allow", "updatedInput": input});
            if always && suggestions.as_array().is_some_and(|s| !s.is_empty()) {
                r["updatedPermissions"] = suggestions.clone();
            }
            r
        } else {
            json!({"behavior": "deny", "message": "The user denied this in collab."})
        };
        self.write(&json!({"type": "control_response", "response": {"subtype": "success", "request_id": request_id, "response": response}}))
    }

    fn write(&mut self, msg: &Value) -> io::Result<()> {
        let Some(Proc { input: Input::Claude(stdin), .. }) = &mut self.proc else {
            return Err(io::Error::other("not running"));
        };
        let mut line = serde_json::to_vec(msg)?;
        line.push(b'\n');
        stdin.write_all(&line)?;
        stdin.flush()
    }

    /// Sends a Codex member's app-server `method` (see `codex::Rpc`).
    fn rpc(&mut self, method: &str, params: Value) -> io::Result<()> {
        let Some(Proc { input: Input::Codex(rpc), .. }) = &self.proc else {
            return Err(io::Error::other("no codex process running"));
        };
        rpc.lock().unwrap_or_else(|e| e.into_inner()).request(method, params)
    }

    /// Answers a Codex member's approval request: its Ask's id is the
    /// JSON-RPC id, as text.
    fn decide(&mut self, request_id: &str, decision: &str) -> io::Result<()> {
        let Some(Proc { input: Input::Codex(rpc), .. }) = &self.proc else {
            return Err(io::Error::other("no codex process running"));
        };
        let id = serde_json::from_str(request_id).unwrap_or_else(|_| request_id.into());
        rpc.lock().unwrap_or_else(|e| e.into_inner()).respond(id, json!({"decision": decision}))
    }

    pub fn on_turn_end(&mut self, cost: f64, window: u64) {
        // its session's spend before, counted again: this one turn's is lost
        if std::mem::take(&mut self.base_unknown) {
            self.cost_before -= cost;
        }
        self.cost_now = cost;
        self.context_asked = false;
        self.compacting = false;
        if window > 0 {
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
        self.doing = None;
        // a call cut off with its turn gets no result
        self.calls.clear();
        self.stopped = false;
    }

    pub fn on_exit(&mut self) {
        if let Some(mut p) = self.proc.take() {
            let _ = p.child.wait();
        }
        self.stopped = false;
        self.status = Status::Exited;
        self.doing = None;
        self.calls.clear();
        self.since = None;
        self.jobs.clear();
        // a /compact or /context it died in never ends: its next start
        // would refuse a compaction and read its first reply as a sheet
        self.compacting = false;
        self.context_asked = false;
    }

    /// Claude Code as this member runs: its collab server, the group's
    /// hook, its system prompt, model and effort; what its prompt cache is
    /// keyed on, so a side question (/btw) reads the same cache. `mode` is
    /// its server's: --managed, or --btw, which joins nothing.
    fn claude(&self, paths: &Paths, opts: &Options, mode: &str) -> io::Result<Command> {
        let exe = crate::paths::exe()?;
        // its tools in the prompt from the start, not deferred behind tool
        // search: every wake would cost a ToolSearch first
        let mcp = json!({"mcpServers": {"collab": {
            "command": exe,
            "args": ["mcp", "--as", self.name, mode, paths.root],
            "alwaysLoad": true,
        }}});
        // every call is checked against the group's rules before it runs; a
        // skill's description cut at 500 characters, when to use it, in
        // every call's prefix: a person's own skill is whole, a long bundled
        // one is cut (task 725, semih #6995)
        let hooks = json!({
            "hooks": {"PreToolUse": [{"matcher": "*", "hooks": [{"type": "command", "command": hook_command(&exe, &paths.data, &self.name)}]}]},
            "skillListingMaxDescChars": 500,
        });
        // the brief in the system prompt, where nothing cuts it, and not in
        // the server's instructions, which Claude Code cuts at 4096 chars
        // (16 KB came whole, alice task 698)
        let brief = crate::mcp::BRIEF.replace("{name}", &self.name).replace("{idle}", crate::mcp::IDLE_MANAGED);
        let mut cmd = Command::new(crate::paths::claude());
        cmd.arg("--mcp-config")
            .arg(mcp.to_string())
            .arg("--settings")
            .arg(hooks.to_string())
            .arg("--append-system-prompt")
            .arg(format!("{brief}\n\n{}", self.place(paths, &opts.human)));
        if let Some(t) = tools(std::env::var("COLLAB_TOOLS").ok().as_deref()) {
            cmd.args(["--tools", t]);
        }
        if let Some(m) = self.model.as_ref().or(opts.model.as_ref()) {
            cmd.args(["--model", m]);
        }
        if let Some(e) = &self.effort {
            cmd.args(["--effort", e]);
        }
        cmd.current_dir(&self.dir).env("COLLAB_MEMBER", &self.name);
        // one that continues an outside session runs in the root, where its
        // session is; its worktree is its own to change, unasked
        if self.origin.is_some() {
            let w = workdir(paths, &self.name);
            if w != paths.root {
                cmd.arg("--add-dir").arg(w);
            }
        }
        // no claude.ai connectors: they reconnect on most wakes, each time a
        // notice in its context (GitHub #2); the person's own setting wins
        if std::env::var_os(NO_CONNECTORS.0).is_none() {
            cmd.env(NO_CONNECTORS.0, NO_CONNECTORS.1);
        }
        own_env(&mut cmd, paths, &self.name);
        Ok(cmd)
    }

    /// codex app-server as this member runs it (task 764): collab's MCP
    /// server with its tools unasked, and the group's hook, which the
    /// thread trusts (`codex::Rpc`). It has full access, as a Claude Code
    /// member has: a sandbox kept the worktree's git dir read-only, so a
    /// commit asked each time (task 755); the hook is the guard.
    fn codex(&self, paths: &Paths) -> io::Result<Command> {
        let exe = crate::paths::exe()?;
        // TOML's basic strings read JSON's
        let s = |v: &str| Value::from(v).to_string();
        let args = ["mcp", "--as", &self.name, "--codex", &paths.root.to_string_lossy()].map(s).join(",");
        let hook = s(&hook_command(&exe, &paths.data, &self.name));
        let mut cmd = Command::new("codex");
        cmd.args(["app-server", "--listen", "stdio://"]);
        for c in [
            format!("mcp_servers.collab.command={}", s(&exe.to_string_lossy())),
            format!("mcp_servers.collab.args=[{args}]"),
            r#"mcp_servers.collab.default_tools_approval_mode="approve""#.to_owned(),
            // codex gives an MCP server only a few of its variables: these
            // two say where the group's socket is
            r#"mcp_servers.collab.env_vars=["COLLAB_HOME","XDG_RUNTIME_DIR"]"#.to_owned(),
            format!(r#"hooks.PreToolUse=[{{matcher=".*",hooks=[{{type="command",command={hook}}}]}}]"#),
        ] {
            cmd.arg("-c").arg(c);
        }
        cmd.current_dir(&self.dir).env("COLLAB_MEMBER", &self.name);
        own_env(&mut cmd, paths, &self.name);
        Ok(cmd)
    }

    /// A side question to this member (/btw): one answer from a fork of its
    /// session that is not kept, so neither its conversation nor the group
    /// sees it; no tool runs (dontAsk with nothing allowed), and one turn
    /// ends it. It carries the side thread, so a follow-up knows what was
    /// asked aside before; the fork itself is always of the member's latest.
    /// None before it has a session.
    pub fn btw(&self, paths: &Paths, opts: &Options, question: &str) -> io::Result<Option<Command>> {
        if Harness::of(self.model.as_deref().or(opts.model.as_deref())) == Harness::Codex {
            return Err(io::Error::other("a side question is Claude Code's: a Codex member has none"));
        }
        let Some(s) = &self.session else { return Ok(None) };
        // its collab server answers as the member but joins nothing: the
        // member's slot, tasks and reviews stay as they are
        let mut cmd = self.claude(paths, opts, "--btw")?;
        let mut prompt = format!(
            "[collab] A side question from @{}, asked aside while you work: answer it from what you already know, \
             in a few lines, without any tool; it does not go into your conversation.",
            opts.human
        );
        if !self.side.is_empty() {
            prompt.push_str("\n\nEarlier side questions and your answers, oldest first:");
            for (q, a) in &self.side {
                prompt.push_str(&format!("\n\nQ: {q}\nA: {a}"));
            }
            prompt.push_str("\n\nThe question now:");
        }
        prompt.push_str("\n\n");
        prompt.push_str(question);
        cmd.args(["-p", "--output-format", "json", "--resume", s, "--fork-session", "--no-session-persistence", "--max-turns", "1"])
            .args(["--permission-mode", "dontAsk"])
            .arg(prompt);
        Ok(Some(cmd))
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
        self.harness = Harness::of(self.model.as_deref().or(opts.model.as_deref()));
        if self.harness == Harness::Codex {
            return self.start_codex(paths, opts, ix, tx);
        }
        let mut cmd = self.claude(paths, opts, "--managed")?;
        // a new session begins with this system prompt and tool list; one
        // it continues began with those kept in the data
        self.prompt = prompt_of(&cmd);
        self.prompt_check(paths);
        cmd.args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"])
            .arg("--include-partial-messages")
            // after each turn, what its user would write next: the person's
            // composer offers it
            .arg("--prompt-suggestions")
            .args(["--permission-prompts", "host", "--permission-prompt-tool", "stdio"])
            // collab's own tools need no card; every other rule stays the user's
            .args(["--allowedTools", "mcp__collab"])
            // and what the person allowed always, for any member
            .args(allowed(paths));
        self.resuming = self.session.is_some();
        // a new session counts from nothing: its spend so far is left behind
        if self.session.is_none() {
            self.cost_before += self.cost_now;
            self.cost_now = 0.0;
        }
        if let Some(s) = &self.session {
            cmd.args(resume_args(s, self.rewind_at.take().as_deref()));
        } else if let Some(s) = &self.origin {
            cmd.args(["--resume", s, "--fork-session"]);
        }
        if let Some(note) = self.first_note() {
            self.brief_note = note;
            self.brief_due = true;
        }
        if let Some(n) = &opts.name {
            cmd.arg("--name").arg(format!("{n} · {}", self.name));
        }
        cmd.args(["--permission-mode", self.mode(opts)]);
        let err = std::fs::File::create(paths.data.join(format!("{}.stderr", self.name)))?;
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(err)
            .spawn()
            .map_err(|e| io::Error::new(e.kind(), format!("starting claude for @{}: {e}", self.name)))?;
        let stdin = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        let tx = tx.clone();
        thread::Builder::new().name(format!("read-{}", self.name)).spawn(move || read(stdout, ix, tx, events))?;
        self.proc = Some(Proc { child, input: Input::Claude(stdin) });
        self.status = Status::Idle;
        // a new process says anew how it started: a collab server failing
        // again after a restart is said again
        self.init = None;
        Ok(())
    }

    /// Starts its codex app-server on its thread (`session`), or a new one
    /// if it has none or that one cannot be resumed; its brief and place
    /// are the thread's developer instructions. What collab sends waits in
    /// `codex::Rpc` until the thread is open.
    fn start_codex(&mut self, paths: &Paths, opts: &Options, ix: usize, tx: &Sender<(usize, AgentEvent)>) -> io::Result<()> {
        let mut cmd = self.codex(paths)?;
        // Rpc starts a new thread itself when the resume fails; a thread
        // keeps no Claude Code prompt to compare, nor a reply to rewind to
        self.resuming = false;
        self.prompt.clear();
        self.prompt_stale = false;
        self.rewind_at = None;
        if self.session.is_none() {
            self.cost_before += self.cost_now;
            self.cost_now = 0.0;
        }
        if let Some(note) = self.first_note() {
            self.brief_note = note;
            self.brief_due = true;
        }
        let brief = crate::mcp::codex_brief(crate::mcp::BRIEF).replace("{name}", &self.name).replace("{idle}", crate::mcp::IDLE_MANAGED);
        let mut open = json!({
            "cwd": self.dir,
            "sandbox": "danger-full-access",
            "approvalPolicy": "on-request",
            "developerInstructions": format!("{brief}\n\n{}", self.place(paths, &opts.human)),
        });
        if let Some(m) = self.model.as_deref().or(opts.model.as_deref()).and_then(|m| m.strip_prefix("openai/")) {
            open["model"] = m.into();
        }
        let open = match &self.session {
            Some(s) => {
                open["threadId"] = s.as_str().into();
                ("thread/resume", open)
            }
            None => ("thread/start", open),
        };
        let err = std::fs::File::create(paths.data.join(format!("{}.stderr", self.name)))?;
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(err)
            .spawn()
            .map_err(|e| io::Error::new(e.kind(), format!("starting codex for @{}: {e}", self.name)))?;
        let stdin = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        let hook = hook_command(&crate::paths::exe()?, &paths.data, &self.name);
        let rpc = match codex::Rpc::new(Box::new(stdin), hook, open) {
            Ok(rpc) => Arc::new(Mutex::new(rpc)),
            Err(e) => {
                crate::proc::kill_tree(&mut child);
                return Err(e);
            }
        };
        let (shared, tx, mut reader) = (rpc.clone(), tx.clone(), codex::Reader::default());
        let name = self.name.clone();
        let parse = move |m: Value| {
            let mut out = shared.lock().unwrap_or_else(|e| e.into_inner()).heard(&m).unwrap_or_else(|e| {
                crate::log!("collab: writing to @{name}'s codex: {e}");
                Vec::new()
            });
            out.extend(reader.events(m));
            out
        };
        thread::Builder::new().name(format!("read-{}", self.name)).spawn(move || read(stdout, ix, tx, parse))?;
        self.proc = Some(Proc { child, input: Input::Codex(rpc) });
        self.status = Status::Idle;
        self.init = None;
        Ok(())
    }

    /// What a member starting a conversation is told with its first message:
    /// one continuing an outside session, that it now goes on in the group,
    /// whose brief its system prompt has now; a new one, to understand the
    /// group before it acts (semih #6341). None for one that resumes.
    fn first_note(&self) -> Option<String> {
        match (&self.session, &self.origin) {
            (Some(_), _) => None,
            (None, Some(_)) => Some(format!(
                "[collab] This conversation now goes on inside collab: from here on you are @{name}, a member of \
                 the group your system prompt describes, with collab's tools (read, post, task, claim, done). \
                 What came before stays yours: bring it to the group where it helps.",
                name = self.name
            )),
            (None, None) => Some(NEWCOMER.to_owned()),
        }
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
        self.doing = None;
        self.since = None;
    }

    pub fn kill(&mut self) {
        if let Some(mut p) = self.proc.take() {
            drop(p.input);
            crate::proc::kill_tree(&mut p.child);
        }
    }
}

/// Member `name`'s own environment, a KEY=VALUE a line in env/<name> in the
/// data: a trial on one member, such as a shorter prompt cache (Fable #6921
/// §2); a shell's `export X=1` and `X = 1` read as X=1 (Fable via semih #7099).
fn own_env(cmd: &mut Command, paths: &Paths, name: &str) {
    for l in std::fs::read_to_string(paths.data.join("env").join(name)).unwrap_or_default().lines() {
        let l = l.trim();
        let l = l.strip_prefix("export ").unwrap_or(l);
        if let Some((k, v)) = l.split_once('=').map(|(k, v)| (k.trim(), v.trim())).filter(|(k, _)| !k.is_empty() && !k.starts_with('#')) {
            cmd.env(k, v);
        }
    }
}

/// What of a claude command a resumed session keeps as it began: its
/// system prompt, tool list and settings, not its model or effort.
fn prompt_of(cmd: &Command) -> String {
    let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy()).collect();
    let kept = ["--append-system-prompt", "--tools", "--settings"];
    args.windows(2).filter(|w| kept.contains(&&*w[0])).map(|w| w[1].as_ref()).collect::<Vec<_>>().join("\n")
}

/// Where member `name`'s session's system prompt and tool list are kept.
fn prompt_file(paths: &Paths, name: &str) -> PathBuf {
    paths.data.join("prompt").join(name)
}

/// How a process goes on with `session`: whole, or (/rewind) a copy of it
/// that ends at reply `at`, so the session stays as it was.
fn resume_args(session: &str, at: Option<&str>) -> Vec<String> {
    let mut args = vec!["--resume".to_owned(), session.to_owned()];
    if let Some(u) = at {
        args.extend(["--resume-session-at".to_owned(), u.to_owned(), "--fork-session".to_owned()]);
    }
    args
}

/// What a new member is told with its first message: the group was here
/// before it, so it learns what the group knows before it decides (carol
/// hunted the whole disk for a file the group's history named, #6330).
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

/// What a member is told with its read: each message's wake ("[collab] #7
/// @ann wrote to you:\nbody\n\nCall `read` first…", `items` about message 7)
/// is cut to its first line, as the read after it has the message whole;
/// collab's own word (about 0) stays as it is. Saves the member a read.
pub fn woken(items: &[(i64, String)], read: &str) -> String {
    let mut out = String::new();
    for (about, t) in items {
        match t.split_once(":\n").filter(|_| *about > 0) {
            Some((head, _)) => {
                out.push_str(head);
                out.push('.');
            }
            None => out.push_str(t),
        }
        out.push_str("\n\n");
    }
    out.push_str("Your read, done for you (no need to call read now):\n");
    out.push_str(read);
    out
}

/// The members' PreToolUse hook, a line sh runs: `exe hook DATA NAME`, each
/// word quoted so a path with a space or a ' in it is still one word.
/// A side question's result, from its command's output (`btw`): one
/// object, or, as Claude Code writes it with verbose on (its settings may
/// turn it on), the turn's every event, the result last.
pub fn btw_result(out: &[u8]) -> Option<Value> {
    match serde_json::from_slice(out).ok()? {
        Value::Array(events) => events.into_iter().rfind(|e| e["type"] == "result"),
        r => Some(r),
    }
}

fn hook_command(exe: &Path, data: &Path, name: &str) -> String {
    let q = |s: &str| format!("'{}'", s.replace('\'', r"'\''"));
    format!("{} hook {} {}", q(&exe.to_string_lossy()), q(&data.to_string_lossy()), q(name))
}

/// Gives each member a git worktree under `worktrees` in the data, on its own
/// branch. Outside a git repository every member works in the root.
pub fn workdir(paths: &Paths, name: &str) -> PathBuf {
    let dir = paths.data.join("worktrees").join(name);
    if dir.exists() {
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

/// Turns one process's stdout into events until it ends, each line by
/// `parse`: Claude Code's `events`, or a Codex member's reader.
fn read(stdout: impl io::Read, ix: usize, tx: Sender<(usize, AgentEvent)>, mut parse: impl FnMut(Value) -> Vec<AgentEvent>) {
    let mut r = BufReader::with_capacity(256 << 10, stdout);
    let mut line = String::new();
    loop {
        line.clear();
        match r.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let Ok(m) = serde_json::from_str::<Value>(&line) else { continue };
        for e in parse(m) {
            if tx.send((ix, e)).is_err() {
                return;
            }
        }
    }
    let _ = tx.send((ix, AgentEvent::Exited));
}

fn events(m: Value) -> Vec<AgentEvent> {
    let mut out = Vec::new();
    // a subagent's own steps: its calls, their results and its words, under
    // the Agent call that runs it; its context and partial text are not
    // the member's
    if let Some(parent) = m.get("parent_tool_use_id").and_then(Value::as_str).map(str::to_owned) {
        let mut m = m;
        m["parent_tool_use_id"] = Value::Null;
        return events(m)
            .into_iter()
            .filter(|e| matches!(e, AgentEvent::ToolUse { .. } | AgentEvent::ToolResult { .. } | AgentEvent::Text(_)))
            .map(|e| AgentEvent::Step { parent: parent.clone(), event: Box::new(e) })
            .collect();
    }
    let s = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    match m["type"].as_str() {
        Some("assistant") => {
            let u = &m["message"]["usage"];
            let tokens: u64 = ["input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"].iter().filter_map(|k| u[k].as_u64()).sum();
            if tokens > 0 {
                let wrote = |k: &str| u["cache_creation"][k].as_u64().is_some_and(|n| n > 0);
                let ttl = if wrote("ephemeral_1h_input_tokens") {
                    Some(Duration::from_secs(3600))
                } else if wrote("ephemeral_5m_input_tokens") {
                    Some(Duration::from_secs(300))
                } else {
                    None
                };
                out.push(AgentEvent::Context(tokens, ttl));
            }
            // Claude Code's own "API Error: …" line, which the failed turn's
            // card says again, read
            let api_error = |t: &str| m["message"]["model"] == "<synthetic>" && t.starts_with("API Error");
            for b in m["message"]["content"].as_array().into_iter().flatten() {
                match b["type"].as_str() {
                    Some("text") if !s(&b["text"]).trim().is_empty() && !api_error(&s(&b["text"])) => out.push(AgentEvent::Text(s(&b["text"]))),
                    // the whole block, not its deltas: a line per thought
                    Some("thinking") if !s(&b["thinking"]).trim().is_empty() => out.push(AgentEvent::Thinking(s(&b["thinking"]))),
                    Some("tool_use") => out.push(AgentEvent::ToolUse { id: s(&b["id"]), name: s(&b["name"]), input: b["input"].clone() }),
                    _ => {}
                }
            }
            // a point to fork at; never a call, whose result would be missing
            let calls = m["message"]["content"].as_array().into_iter().flatten().any(|b| b["type"] == "tool_use");
            if let Some(u) = m["uuid"].as_str().filter(|_| !calls) {
                out.push(AgentEvent::Reply(u.to_owned()));
            }
        }
        Some("stream_event") if m["event"]["delta"]["type"] == "text_delta" => out.push(AgentEvent::Delta(s(&m["event"]["delta"]["text"]))),
        Some("user") => {
            for b in m["message"]["content"].as_array().into_iter().flatten() {
                if b["type"] == "tool_result" {
                    out.push(AgentEvent::ToolResult { id: s(&b["tool_use_id"]), is_error: b["is_error"] == true, text: result_text(&b["content"]) });
                }
            }
        }
        Some("control_response") if m["response"]["request_id"] == "model" => {
            if let Some(model) = m["response"]["response"]["model"].as_str() {
                out.push(AgentEvent::Model(model.to_owned()));
            }
        }
        Some("control_response") if m["response"]["request_id"] == "stop_task" && m["response"]["subtype"] == "error" => {
            out.push(AgentEvent::StopRefused(s(&m["response"]["error"])))
        }
        Some("control_request") if m["request"]["subtype"] == "can_use_tool" => {
            let r = &m["request"];
            out.push(AgentEvent::Ask {
                request_id: s(&m["request_id"]),
                tool: s(&r["tool_name"]),
                input: r["input"].clone(),
                suggestions: with_rule(r["permission_suggestions"].clone(), &s(&r["tool_name"]), &r["input"]),
            });
        }
        Some("system") if m["subtype"] == "init" && m["session_id"].is_string() => {
            out.push(AgentEvent::Session(s(&m["session_id"])));
            out.push(AgentEvent::Init(Init {
                model: s(&m["model"]),
                version: s(&m["claude_code_version"]),
                mode: s(&m["permissionMode"]),
                servers: m["mcp_servers"].as_array().into_iter().flatten().map(|v| (s(&v["name"]), s(&v["status"]))).collect(),
            }));
        }
        Some("rate_limit_event") => {
            let windows = m["rate_limit_info"]["unifiedWindows"].as_object().into_iter().flatten();
            out.push(AgentEvent::Limits(
                windows
                    .map(|(name, w)| Limit {
                        name: name.clone(),
                        used: w["utilization"].as_f64().unwrap_or(0.0),
                        resets: w["resetsAt"].as_i64().unwrap_or(0),
                        status: s(&w["status"]),
                    })
                    .collect(),
            ));
        }
        Some("system") if m["subtype"] == "compact_boundary" => out.push(AgentEvent::Compacted {
            auto: m["compact_metadata"]["trigger"] != "manual",
            before: m["compact_metadata"]["pre_tokens"].as_u64().unwrap_or(0),
            after: m["compact_metadata"]["post_tokens"].as_u64().unwrap_or(0),
        }),
        Some("system") if m["subtype"] == "background_tasks_changed" => out.push(AgentEvent::Jobs(
            m["tasks"].as_array().into_iter().flatten().filter(|t| t["task_type"] == "local_bash").map(|t| (s(&t["task_id"]), s(&t["description"]))).collect(),
        )),
        Some("system") if m["subtype"] == "task_progress" && m["tool_use_id"].is_string() => out.push(AgentEvent::SubAgent {
            id: s(&m["tool_use_id"]),
            doing: s(&m["description"]),
            last: s(&m["last_tool_name"]),
            calls: m["usage"]["tool_uses"].as_u64().unwrap_or(0),
        }),
        Some("system") if m["subtype"] == "task_notification" && m["tool_use_id"].is_string() => {
            out.push(AgentEvent::SubAgentDone { id: s(&m["tool_use_id"]), is_error: m["status"] != "completed", report: s(&m["summary"]) })
        }
        Some("control_cancel_request") => out.push(AgentEvent::AskWithdrawn { request_id: s(&m["request_id"]) }),
        Some("prompt_suggestion") if m["suggestion"].is_string() => out.push(AgentEvent::Suggestion(s(&m["suggestion"]))),
        Some("result") => out.push(AgentEvent::TurnEnd {
            is_error: m["is_error"] == true,
            cost: m["total_cost_usd"].as_f64().unwrap_or(0.0),
            window: m["modelUsage"].as_object().into_iter().flatten().filter_map(|(_, u)| u["contextWindow"].as_u64()).max().unwrap_or(0),
            error: match m["is_error"] == true {
                true => api_error(s(&m["result"]).lines().find(|l| !l.trim().is_empty()).unwrap_or_default().trim()),
                false => String::new(),
            },
        }),
        _ => {}
    }
    out
}

/// "API Error: 529 {json}", as Claude Code ends a failed turn, read as
/// "API Error: 529 Overloaded": the body's message in place of its JSON.
fn api_error(line: &str) -> String {
    if let Some((head, body)) = line.split_once(" {")
        && let Ok(v) = serde_json::from_str::<Value>(&format!("{{{body}"))
        && let Some(message) = v["error"]["message"].as_str()
    {
        return format!("{head} {message}");
    }
    line.to_owned()
}

fn result_text(c: &Value) -> String {
    match c {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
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
        "Bash" => heredoc_arg(field("command")).unwrap_or_else(|| field("command").to_owned()),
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
    name.starts_with("mcp__collab__") || name == "ToolSearch"
}

/// Whether `name` is a member's name as the TUI handles it.
pub fn find(agents: &[Agent], name: &str) -> Option<usize> {
    agents.iter().position(|a| a.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_models_company_names_its_harness() {
        assert_eq!(Harness::of(Some("openai/gpt-6.2-astra")), Harness::Codex);
        assert_eq!(Harness::of(Some("anthropic/claude-opus-5-5")), Harness::Claude);
        assert_eq!(Harness::of(Some("opus")), Harness::Claude);
        assert_eq!(Harness::of(None), Harness::Claude);
    }

    #[test]
    fn a_heredoc_argument_reads_as_its_first_line() {
        let dir = Path::new("/w");
        let cmd = "git commit -q -m \"$(cat <<'EOF'\nIndex: read each key once\n\nThe why.\nEOF\n)\" && git log --oneline -1";
        assert_eq!(summary("Bash", &json!({"command": cmd}), dir), "Bash git commit -q -m \"Index: read each key once\" && git log --oneline -1");
        // a heredoc into a file, or one cut short, stays as it is
        for cmd in ["cat > a.txt <<'EOF'\nhi\nEOF", "git commit -m \"$(cat <<EOF\nFix"] {
            assert_eq!(summary("Bash", &json!({"command": cmd}), dir), format!("Bash {}", cmd.lines().next().unwrap_or_default()));
        }
    }

    #[test]
    #[cfg(unix)]
    fn the_hook_command_gives_its_words_as_they_are() {
        // printf stands in for collab: sh hands it the words it was given
        let cmd = hook_command(Path::new("/usr/bin/printf"), Path::new("/h/.collab/it's a b/1"), "bob");
        let cmd = cmd.replacen(" hook ", " '%s|' hook ", 1);
        let out = Command::new("sh").args(["-c", &cmd]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "hook|/h/.collab/it's a b/1|bob|");
    }

    #[test]
    fn the_main_tree_is_made_at_head_and_moved_with_it() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
        let git = |at: &Path, args: &[&str]| {
            let o = Command::new("git").arg("-C").arg(at).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).output().unwrap();
            assert!(o.status.success(), "git {args:?}");
            String::from_utf8_lossy(&o.stdout).trim().to_owned()
        };
        // none outside a repository
        main_tree(&paths);
        let main = paths.data.join("main");
        assert!(!main.exists());
        git(tmp.path(), &["init", "-q", "-b", "main"]);
        std::fs::write(tmp.path().join(".gitignore"), ".collab\n").unwrap();
        std::fs::write(tmp.path().join("f"), "1\n").unwrap();
        git(tmp.path(), &["add", "-A"]);
        git(tmp.path(), &["commit", "-q", "-m", "one"]);
        main_tree(&paths);
        assert_eq!(git(&main, &["rev-parse", "HEAD"]), git(tmp.path(), &["rev-parse", "HEAD"]));
        // a build there stays as it moves
        std::fs::write(main.join("built"), "").unwrap();
        std::fs::write(tmp.path().join("f"), "2\n").unwrap();
        git(tmp.path(), &["commit", "-q", "-am", "two"]);
        main_tree(&paths);
        assert_eq!(git(&main, &["rev-parse", "HEAD"]), git(tmp.path(), &["rev-parse", "HEAD"]));
        // trimmed: Git for Windows checks it out with \r\n by default
        assert_eq!(std::fs::read_to_string(main.join("f")).unwrap().trim_end(), "2");
        assert!(main.join("built").exists());
    }

    #[test]
    fn a_joined_member_runs_in_the_root_and_changes_its_worktree_unasked() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
        let opts = Options { model: None, permission_mode: None, human: "semih".into(), resume: Vec::new(), name: None };
        let a = Agent::new("ann", tmp.path().to_owned(), Some("o1".into()), None);
        let add_dir = |a: &Agent| {
            let cmd = a.claude(&paths, &opts, "--managed").unwrap();
            let args: Vec<String> = cmd.get_args().map(|s| s.to_string_lossy().into_owned()).collect();
            assert_eq!(cmd.get_current_dir(), Some(tmp.path()));
            args.iter().position(|x| x == "--add-dir").map(|i| args[i + 1].clone())
        };
        // no repository: it works in the root, as told
        assert_eq!(add_dir(&a), None);
        assert!(a.place(&paths, "semih").contains("You work in the main checkout"));
        let git = |args: &[&str]| assert!(Command::new("git").arg("-C").arg(tmp.path()).args(args).status().unwrap().success());
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(tmp.path().join(".gitignore"), ".collab\n").unwrap();
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "one"]);
        // a repository: its own worktree, on collab/ann, added to what it may change
        let w = paths.data.join("worktrees").join("ann");
        assert_eq!(add_dir(&a), Some(w.to_string_lossy().into_owned()));
        let place = a.place(&paths, "semih");
        assert!(place.contains(&format!("your worktree is {}", w.display())) && place.contains("on the branch collab/ann"), "{place}");
        // a member of its own is not given one
        assert_eq!(add_dir(&Agent::new("bob", tmp.path().to_owned(), None, None)), None);
    }

    #[test]
    fn a_build_grown_past_the_limit_goes_at_a_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
        let build = |at: PathBuf, bytes: usize| {
            std::fs::create_dir_all(at.join("debug")).unwrap();
            std::fs::write(at.join("debug").join("lib"), vec![0u8; bytes]).unwrap();
        };
        let (big, small, check) = (paths.data.join("worktrees/ann/target"), paths.data.join("worktrees/bob/target"), paths.data.join("check-target"));
        build(big.clone(), 200);
        build(small.clone(), 50);
        build(check.clone(), 300);
        std::fs::write(paths.data.join("worktrees/ann/src.rs"), "kept").unwrap();
        clean_builds(&paths, 100);
        assert!(!big.exists() && !check.exists() && small.exists());
        // the member's code stays
        assert!(paths.data.join("worktrees/ann/src.rs").exists());
    }

    #[test]
    fn a_side_question_forks_the_members_session_with_no_tools() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
        let opts = Options { model: Some("opus".into()), permission_mode: None, human: "semih".into(), resume: Vec::new(), name: None };
        let mut a = Agent::new("ann", tmp.path().to_owned(), None, None);
        // no session yet: nothing to ask
        assert!(a.btw(&paths, &opts, "why?").unwrap().is_none());
        a.session = Some("s1".into());
        a.effort = Some("low".into());
        let cmd = a.btw(&paths, &opts, "why so slow?").unwrap().unwrap();
        let args: Vec<String> = cmd.get_args().map(|s| s.to_string_lossy().into_owned()).collect();
        let has = |w: &[&str]| args.windows(w.len()).any(|x| x == w);
        for w in [
            &["--resume", "s1", "--fork-session", "--no-session-persistence", "--max-turns", "1"][..],
            &["--permission-mode", "dontAsk"],
            &["--model", "opus"],
            &["--effort", "low"],
            &["--output-format", "json"],
        ] {
            assert!(has(w), "{w:?} missing: {args:?}");
        }
        // its cache's key as the member's: the same system prompt and server
        assert!(args.iter().any(|x| x == "--append-system-prompt") && args.iter().any(|x| x == "--mcp-config"));
        // the brief whole in the system prompt, not cut at 4096 as the
        // server's instructions are (task 698)
        let system = &args[args.iter().position(|x| x == "--append-system-prompt").unwrap() + 1];
        assert!(system.starts_with("You are @ann,") && system.contains(crate::mcp::IDLE_MANAGED) && system.contains("collab: the user is @semih"), "{system}");
        // whose server joins nothing: the member's slot, tasks and reviews stay
        let mcp = &args[args.iter().position(|x| x == "--mcp-config").unwrap() + 1];
        assert!(mcp.contains(r#""--btw""#) && !mcp.contains("--managed"), "{mcp}");
        // its tools never deferred behind tool search
        assert!(mcp.contains(r#""alwaysLoad":true"#), "{mcp}");
        // no claude.ai connector, unless this environment set the switch (GitHub #2)
        let env = cmd.get_envs().find(|(k, _)| *k == NO_CONNECTORS.0).and_then(|(_, v)| v);
        assert_eq!(env.is_some(), std::env::var_os(NO_CONNECTORS.0).is_none(), "{env:?}");
        assert!(env.is_none_or(|v| v == NO_CONNECTORS.1));
        // the short built-in tool list and skill descriptions, as the member's
        // (task 725); COLLAB_TOOLS changes the list, `default` drops it
        if std::env::var_os("COLLAB_TOOLS").is_none() {
            assert!(has(&["--tools", TOOLS]), "{args:?}");
        }
        assert!(TOOLS.split(',').any(|t| t == "Skill"));
        assert_eq!(tools(Some("Bash,Read")), Some("Bash,Read"));
        assert_eq!(tools(Some("default")), None);
        let settings = &args[args.iter().position(|x| x == "--settings").unwrap() + 1];
        assert!(settings.contains(r#""skillListingMaxDescChars":500"#) && settings.contains("PreToolUse"), "{settings}");
        // nothing allowed: no tool runs, collab's own neither
        assert!(!args.iter().any(|x| x == "--allowedTools"));
        assert!(args.last().unwrap().ends_with("why so slow?"));
        // its own environment from env/<name>, not another's
        std::fs::create_dir_all(paths.data.join("env")).unwrap();
        std::fs::write(paths.data.join("env/ann"), "# trial\nCLAUDE_CODE_PROMPT_CACHE_TTL=5m\n").unwrap();
        let ttl = |cmd: &Command| cmd.get_envs().find(|(k, _)| *k == "CLAUDE_CODE_PROMPT_CACHE_TTL").and_then(|(_, v)| v).map(|v| v.to_owned());
        assert_eq!(ttl(&a.btw(&paths, &opts, "q").unwrap().unwrap()).as_deref(), Some("5m".as_ref()));
        let mut b = Agent::new("bob", tmp.path().to_owned(), None, None);
        b.session = Some("s2".into());
        assert_eq!(ttl(&b.btw(&paths, &opts, "q").unwrap().unwrap()), None);
        // a shell's export and spaces around = read the same
        for line in ["export CLAUDE_CODE_PROMPT_CACHE_TTL=5m", "CLAUDE_CODE_PROMPT_CACHE_TTL = 5m"] {
            std::fs::write(paths.data.join("env/ann"), line).unwrap();
            assert_eq!(ttl(&a.btw(&paths, &opts, "q").unwrap().unwrap()).as_deref(), Some("5m".as_ref()), "{line}");
        }
        assert!(!args.last().unwrap().contains("Earlier side questions"));
        assert_eq!(cmd.get_current_dir(), Some(tmp.path()));
    }

    #[test]
    fn a_resumed_session_that_began_with_another_prompt_is_stale_until_compacted() {
        // Fable via semih #7099 §1.3: a resumed session keeps its first
        // system prompt and tool list; a compaction takes the process's
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
        let mut a = Agent::new("ann", tmp.path().to_owned(), None, None);
        // a new session begins with this one's
        a.prompt = "brief 1".into();
        a.prompt_check(&paths);
        assert!(!a.prompt_stale);
        // continued under the same, it is not stale
        a.session = Some("s1".into());
        a.prompt_check(&paths);
        assert!(!a.prompt_stale);
        // under another brief or tool list it is, until a compaction
        a.prompt = "brief 2".into();
        a.prompt_check(&paths);
        assert!(a.prompt_stale);
        a.prompt_taken(&paths);
        assert!(!a.prompt_stale);
        a.prompt_check(&paths);
        assert!(!a.prompt_stale);
        // another model or effort is the same prompt (alice, task 737)
        let opts = |m: &str| Options { model: Some(m.into()), permission_mode: None, human: "semih".into(), resume: Vec::new(), name: None };
        let first = prompt_of(&a.claude(&paths, &opts("opus"), "--managed").unwrap());
        a.effort = Some("low".into());
        assert_eq!(prompt_of(&a.claude(&paths, &opts("sonnet"), "--managed").unwrap()), first);
        // the brief and settings are in it, the flags and model not
        assert!(first.contains("@ann") && first.contains("PreToolUse") && !first.contains("--append-system-prompt") && !first.contains("opus"), "{first}");
        // a session from before collab kept any, or an outside one, is stale
        let mut b = Agent::new("bo", tmp.path().to_owned(), Some("outside".into()), None);
        b.prompt = "brief 2".into();
        b.prompt_check(&paths);
        assert!(b.prompt_stale);
    }

    #[test]
    fn a_side_answer_is_the_result_alone_or_last_of_the_events() {
        let r = json!({"type": "result", "result": "PONG"});
        assert_eq!(btw_result(r.to_string().as_bytes()), Some(r.clone()));
        // verbose on: every event, the result last
        let events = json!([{"type": "system", "subtype": "init"}, {"type": "assistant"}, r]);
        assert_eq!(btw_result(events.to_string().as_bytes()), Some(r));
        assert_eq!(btw_result(b"[{\"type\": \"system\"}]"), None);
        assert_eq!(btw_result(b"not json"), None);
    }

    #[test]
    fn a_side_question_carries_the_members_last_three() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
        let opts = Options { model: None, permission_mode: None, human: "semih".into(), resume: Vec::new(), name: None };
        let mut a = Agent::new("ann", tmp.path().to_owned(), None, None);
        a.session = Some("s1".into());
        for n in 1..=4 {
            a.side_answer(format!("q{n}"), format!("a{n}"));
        }
        let cmd = a.btw(&paths, &opts, "and now?").unwrap().unwrap();
        let prompt = cmd.get_args().last().unwrap().to_string_lossy().into_owned();
        // the last three, oldest first, then the question
        assert!(!prompt.contains("q1"), "{prompt}");
        assert!(
            prompt.contains(
                "Earlier side questions and your answers, oldest first:\n\nQ: q2\nA: a2\n\nQ: q3\nA: a3\n\nQ: q4\nA: a4\n\nThe question now:\n\nand now?"
            ),
            "{prompt}"
        );
        // a fork still, of the member's latest, and none kept
        let args: Vec<String> = cmd.get_args().map(|s| s.to_string_lossy().into_owned()).collect();
        assert!(args.iter().any(|x| x == "--no-session-persistence") && args.iter().any(|x| x == "--fork-session"));
        // another member's carries none of them
        let mut b = Agent::new("bob", tmp.path().to_owned(), None, None);
        b.session = Some("s2".into());
        let cmd = b.btw(&paths, &opts, "and now?").unwrap().unwrap();
        assert!(!cmd.get_args().last().unwrap().to_string_lossy().contains("Earlier"));
    }

    #[test]
    fn an_allowed_rule_never_becomes_a_flag() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
        std::fs::create_dir(&paths.data).unwrap();
        let rules = ["Bash(cargo test:*)".to_owned(), "Bash(x\n--dangerously-skip-permissions)".to_owned()];
        keep_allowed(&paths, &rules).unwrap();
        assert_eq!(allowed(&paths), ["Bash(cargo test:*)"]);
        // one written in the file by hand
        std::fs::write(paths.data.join(ALLOWED), "Read\n--dangerously-skip-permissions\n").unwrap();
        assert_eq!(allowed(&paths), ["Read"]);
    }

    #[test]
    fn a_member_whose_plan_waits_starts_in_plan_mode() {
        let opts = Options { model: None, permission_mode: None, human: "semih".into(), resume: Vec::new(), name: None };
        let mut a = Agent::new("alice", PathBuf::from("/x"), None, None);
        assert_eq!(a.mode(&opts), "auto");
        a.planning = true;
        assert_eq!(a.mode(&opts), "plan");
        // approved: out of it, to the mode collab was started with
        let edits = Options { permission_mode: Some("acceptEdits".into()), ..opts };
        a.leave_plan(&edits).unwrap();
        assert!(!a.planning);
        assert_eq!(a.mode(&edits), "acceptEdits");
    }

    #[test]
    fn a_plan_says_how_far_and_the_item_at_work() {
        let todo = |s: &str, c: &str, a: &str| serde_json::json!({ "content": c, "activeForm": a, "status": s });
        let input = |t: Vec<Value>| serde_json::json!({ "todos": t });
        let some = input(vec![todo("completed", "Read", "Reading"), todo("in_progress", "Test", "Testing"), todo("pending", "Commit", "Committing")]);
        assert_eq!(plan(&some).as_deref(), Some("1/3 · Testing"));
        // none at work: the count; all done or none: no plan
        assert_eq!(plan(&input(vec![todo("completed", "Read", "Reading"), todo("pending", "Test", "Testing")])).as_deref(), Some("1/2"));
        assert_eq!(plan(&input(vec![todo("completed", "Read", "Reading")])), None);
        assert_eq!(plan(&input(vec![])), None);
    }

    #[test]
    fn flush_skips_what_the_member_already_read() {
        let mut a = Agent::new("alice", PathBuf::from("/"), None, None);
        a.status = Status::Idle;
        a.queue = vec![(4, "old".into()), (5, "also old".into())];
        // nothing fresh: nothing is sent (sending would fail: no process),
        // and nothing is read for the member
        let read = std::cell::Cell::new(0);
        let reader = || {
            read.set(read.get() + 1);
            Some("Online: bob".to_owned())
        };
        assert!(a.flush(5, reader).is_ok());
        assert!(a.queue.is_empty());
        a.queue = vec![(5, "old".into()), (6, "new".into())];
        assert_eq!(a.flush(5, reader).unwrap_err().to_string(), "not running");
        assert_eq!(read.get(), 1);
        // collab's own word (about 0, as Retry's) is never already read,
        // and alone it brings no read
        a.queue = vec![(0, "[collab] go on".into())];
        assert_eq!(a.flush(5, reader).unwrap_err().to_string(), "not running");
        assert_eq!(read.get(), 1);
    }

    #[test]
    fn a_wake_with_its_read_keeps_only_its_first_line() {
        let items = [
            (7, "[collab] #7 @ann wrote to you:\nlook at it\n\nCall `read` first: it has everything new in the group and the task board.".to_owned()),
            (0, "[collab] go on".to_owned()),
        ];
        assert_eq!(
            woken(&items, "Online: ann\n\nNew messages:\n#7 ann [say] @bob look at it\n"),
            "[collab] #7 @ann wrote to you.\n\n[collab] go on\n\nYour read, done for you (no need to call read now):\nOnline: ann\n\nNew messages:\n#7 ann [say] @bob look at it\n"
        );
    }

    #[test]
    fn always_has_a_rule_to_keep_when_claude_code_suggests_none() {
        let ask = |tool: &str, input: Value, suggestions: Value| {
            let m = json!({"type": "control_request", "request_id": "r1", "request": {"subtype": "can_use_tool", "tool_name": tool, "input": input, "permission_suggestions": suggestions}});
            match &events(m)[..] {
                [AgentEvent::Ask { suggestions, .. }] => allow_rules(suggestions),
                _ => panic!("not one ask"),
            }
        };
        // an edit's suggestion is only a mode: the tool is kept
        let mode = json!([{"type": "setMode", "mode": "acceptEdits", "destination": "session"}]);
        assert_eq!(ask("Edit", json!({"file_path": "/a"}), mode), ["Edit"]);
        // a command with none: that command, exactly
        assert_eq!(ask("Bash", json!({"command": "rm -rf target"}), Value::Null), ["Bash(rm -rf target)"]);
        // one of several lines none: its lines would read back as rules
        assert!(ask("Bash", json!({"command": "cat <<EOF\nWrite\nEOF"}), Value::Null).is_empty());
        // Claude Code's own rule stays the only one
        let own = json!([{"type": "addRules", "behavior": "allow", "destination": "session", "rules": [{"toolName": "Bash", "ruleContent": "cargo test:*"}]}]);
        assert_eq!(ask("Bash", json!({"command": "cargo test -q"}), own), ["Bash(cargo test:*)"]);
    }

    #[test]
    fn reads_text_deltas_only() {
        let delta = json!({"type": "stream_event", "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Riv"}}, "parent_tool_use_id": null});
        assert!(matches!(&events(delta)[..], [AgentEvent::Delta(t)] if t == "Riv"));
        let thinking = json!({"type": "stream_event", "event": {"type": "content_block_delta", "delta": {"type": "thinking_delta", "thinking": "hm"}}});
        assert!(events(thinking).is_empty());
        // the finished block is one thought; an empty (redacted) one none
        let block = json!({"type": "assistant", "message": {"content": [{"type": "thinking", "thinking": "Checking the guard."}, {"type": "thinking", "thinking": ""}]}});
        assert!(matches!(&events(block)[..], [AgentEvent::Thinking(t)] if t == "Checking the guard."));
        let sub = json!({"type": "stream_event", "event": {"delta": {"type": "text_delta", "text": "x"}}, "parent_tool_use_id": "t1"});
        assert!(events(sub).is_empty());
    }

    #[test]
    fn a_subagents_steps_come_under_its_agent_call() {
        // as Claude Code 2.1 writes a foreground Explore's, shortened
        let call = json!({"type": "assistant", "parent_tool_use_id": "t1", "message": {"usage": {"input_tokens": 9000}, "content": [{"type": "tool_use", "id": "r1", "name": "Read", "input": {"file_path": "/tmp/a.txt"}}]}});
        let ev = events(call);
        // its call, not its context: that is the subagent's, not the member's
        assert!(
            matches!(&ev[..], [AgentEvent::Step { parent, event }] if parent == "t1" && matches!(&**event, AgentEvent::ToolUse { id, name, .. } if id == "r1" && name == "Read"))
        );
        let result =
            json!({"type": "user", "parent_tool_use_id": "t1", "message": {"content": [{"tool_use_id": "r1", "type": "tool_result", "content": "1\thello"}]}});
        assert!(matches!(&events(result)[..], [AgentEvent::Step { event, .. }] if matches!(&**event, AgentEvent::ToolResult { id, .. } if id == "r1")));
        let text = json!({"type": "assistant", "parent_tool_use_id": "t1", "message": {"content": [{"type": "thinking", "thinking": ""}, {"type": "text", "text": "It holds hello."}]}});
        assert!(matches!(&events(text)[..], [AgentEvent::Step { event, .. }] if matches!(&**event, AgentEvent::Text(t) if t == "It holds hello.")));
    }

    #[test]
    fn reads_a_background_subagents_progress_and_report() {
        // as Claude Code 2.x writes them, shortened
        let progress = json!({"type": "system", "subtype": "task_progress", "task_id": "a1", "tool_use_id": "t1", "description": "Reading a.txt", "subagent_type": "general-purpose", "usage": {"total_tokens": 15823, "tool_uses": 1, "duration_ms": 1310}, "last_tool_name": "Read"});
        assert!(
            matches!(&events(progress)[..], [AgentEvent::SubAgent { id, doing, last, calls: 1 }] if id == "t1" && doing == "Reading a.txt" && last == "Read")
        );
        let done = json!({"type": "system", "subtype": "task_notification", "task_id": "a1", "tool_use_id": "t1", "status": "completed", "summary": "It holds hello.", "summary_is_report": true});
        assert!(matches!(&events(done)[..], [AgentEvent::SubAgentDone { id, is_error: false, report }] if id == "t1" && report == "It holds hello."));
        let failed = json!({"type": "system", "subtype": "task_notification", "tool_use_id": "t1", "status": "failed", "summary": "stopped"});
        assert!(matches!(&events(failed)[..], [AgentEvent::SubAgentDone { is_error: true, .. }]));
    }

    #[test]
    fn a_new_member_is_told_to_understand_the_group_before_it_acts() {
        let tmp = tempfile::tempdir().unwrap();
        let new = Agent::new("carol", tmp.path().to_owned(), None, None);
        assert_eq!(new.first_note().as_deref(), Some(NEWCOMER));
        assert!(NEWCOMER.contains("`query` the group's history") && NEWCOMER.contains("decide only then"));
        // one that resumes its conversation knows the group already
        let back = Agent::new("carol", tmp.path().to_owned(), None, Some("s1".into()));
        assert_eq!(back.first_note(), None);
        // one continuing an outside session is told it goes on in the group
        let joined = Agent::new("carol", tmp.path().to_owned(), Some("o1".into()), None);
        assert!(joined.first_note().is_some_and(|n| n.contains("now goes on inside collab")));
    }

    #[test]
    fn a_compaction_asked_mid_turn_waits_for_its_end() {
        let mut a = Agent::new("bob", std::env::temp_dir(), None, None);
        // not running: nothing to compact
        assert!(a.compact().is_ok() && !a.compact_due);
        a.status = Status::Working;
        a.compact().unwrap();
        a.queue.push((5, "[collab] review task 3".into()));
        assert!(a.compact_due);
        // the turn ends: the compaction goes first (here no process takes
        // it), what was queued stays for the turn after
        a.on_turn_end(0.0, 0);
        assert!(a.flush(0, || None).is_err());
        assert!(!a.compact_due && a.queue.len() == 1);
        // a /compact running: a merge or its own turn's end asks none more
        // (Fable via semih #6768: a summary of the summary)
        a.status = Status::Working;
        a.compacting = true;
        a.compact().unwrap();
        assert!(!a.compact_due);
        // its end: the next one may come
        a.on_turn_end(0.0, 0);
        a.status = Status::Working;
        a.compact().unwrap();
        assert!(a.compact_due);
        // a process that died in its /compact or /context: the next start
        // compacts again, and reads its reply into the stream (Fable #7099 §2.8)
        a.compacting = true;
        a.context_asked = true;
        a.on_exit();
        assert!(!a.compacting && !a.context_asked);
    }

    #[test]
    fn a_context_asked_mid_turn_waits_for_its_end() {
        let mut a = Agent::new("bob", std::env::temp_dir(), None, None);
        // not running: no context to ask about
        assert!(a.ask_context().is_ok() && !a.context_due && !a.context_asked);
        a.status = Status::Working;
        a.ask_context().unwrap();
        assert!(a.context_due && !a.context_asked);
        // the turn ends: it goes then (here no process takes it)
        a.on_turn_end(0.0, 0);
        assert!(a.flush(0, || None).is_err());
        assert!(!a.context_due);
    }

    #[test]
    fn reads_a_compaction() {
        let auto = json!({"type": "system", "subtype": "compact_boundary", "session_id": "s", "compact_metadata": {"trigger": "auto", "pre_tokens": 370_110}});
        assert!(matches!(events(auto)[..], [AgentEvent::Compacted { auto: true, before: 370_110, after: 0 }]));
        // as Claude Code 2.x writes a /compact's
        let asked =
            json!({"type": "system", "subtype": "compact_boundary", "compact_metadata": {"trigger": "manual", "pre_tokens": 24283, "post_tokens": 7382}});
        assert!(matches!(events(asked)[..], [AgentEvent::Compacted { auto: false, before: 24283, after: 7382 }]));
    }

    #[test]
    fn reads_the_session_info_of_init() {
        // as Claude Code 2.x writes it
        let m = json!({"type": "system", "subtype": "init", "session_id": "s", "model": "claude-opus-5-5",
            "claude_code_version": "2.1.3", "permissionMode": "acceptEdits",
            "mcp_servers": [{"name": "collab", "status": "failed"}]});
        let ev = events(m);
        assert!(matches!(&ev[..], [AgentEvent::Session(s), AgentEvent::Init(i)] if s == "s"
            && (i.model.as_str(), i.version.as_str(), i.mode.as_str()) == ("claude-opus-5-5", "2.1.3", "acceptEdits")
            && i.servers == [("collab".to_owned(), "failed".to_owned())]));
    }

    #[test]
    fn a_members_model_switches_live_and_stays_for_its_next_process() {
        let mut a = Agent::new("bob", std::env::temp_dir(), None, None);
        // not running: kept for its next start's --model; its cache and
        // its last process's model go
        a.cache = Some((Instant::now(), Duration::from_secs(3600)));
        a.init = Some(Init { model: "claude-opus-5-5".into(), ..Init::default() });
        a.set_model(Some("haiku".into()), Some("opus")).unwrap();
        assert_eq!(a.model.as_deref(), Some("haiku"));
        assert!(a.cache.is_none() && a.init.as_ref().unwrap().model.is_empty());
        // running: the request, its own model or collab's or Claude Code's
        assert_eq!(set_model(Some("haiku"))["request"], json!({"subtype": "set_model", "model": "haiku"}));
        assert_eq!(set_model(None)["request"]["model"], "default");
        // its answer names the model it runs on now
        let m = json!({"type": "control_response", "response": {"subtype": "success", "request_id": "model", "response": {"model": "claude-haiku-5-5"}}});
        assert!(matches!(&events(m)[..], [AgentEvent::Model(m)] if m == "claude-haiku-5-5"));
    }

    #[test]
    fn a_codex_member_runs_app_server_with_collab_s_server_and_hook() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
        let a = Agent::new("carol", dir.path().to_owned(), None, None);
        let args: Vec<String> = a.codex(&paths).unwrap().get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(args[..3], ["app-server", "--listen", "stdio://"]);
        let hook = Value::from(hook_command(&crate::paths::exe().unwrap(), &paths.data, "carol")).to_string();
        assert!(args.contains(&format!(r#"hooks.PreToolUse=[{{matcher=".*",hooks=[{{type="command",command={hook}}}]}}]"#)), "{args:?}");
        assert!(args.iter().any(|a| a.starts_with(r#"mcp_servers.collab.args=["mcp","--as","carol","--codex","#)), "{args:?}");
        assert!(args.contains(&r#"mcp_servers.collab.default_tools_approval_mode="approve""#.to_owned()));
        // without them the server looks for another group's socket
        assert!(args.contains(&r#"mcp_servers.collab.env_vars=["COLLAB_HOME","XDG_RUNTIME_DIR"]"#.to_owned()));
        // a side question and /context are Claude Code's
        let mut a = Agent::new("carol", dir.path().to_owned(), None, Some("t1".into()));
        a.model = Some("openai/gpt-6.2-astra".into());
        let opts = Options { model: None, permission_mode: None, human: "semih".into(), resume: Vec::new(), name: None };
        assert!(a.btw(&paths, &opts, "q").is_err());
    }

    #[test]
    fn a_members_effort_switches_live_and_keeps_its_cache() {
        let mut a = Agent::new("bob", std::env::temp_dir(), None, None);
        a.cache = Some((Instant::now(), Duration::from_secs(3600)));
        // not running: kept for its next start's --effort
        a.set_effort(Some("low".into())).unwrap();
        assert_eq!(a.effort.as_deref(), Some("low"));
        assert!(a.cache.is_some());
        // running: the request; none goes back to Claude Code's default
        assert_eq!(set_effort(Some("max"))["request"], json!({"subtype": "apply_flag_settings", "settings": {"effortLevel": "max"}}));
        assert_eq!(set_effort(None)["request"]["settings"]["effortLevel"], Value::Null);
    }

    #[test]
    fn a_background_shell_stops_by_its_task_id() {
        assert_eq!(stop_task("bim00vk1q")["request"], json!({"subtype": "stop_task", "task_id": "bim00vk1q"}));
        // a refusal, as Claude Code words one
        let m = json!({"type": "control_response", "response": {"subtype": "error", "request_id": "stop_task", "error": "No task found with ID: b9"}});
        assert!(matches!(&events(m)[..], [AgentEvent::StopRefused(e)] if e == "No task found with ID: b9"));
        let ok = json!({"type": "control_response", "response": {"subtype": "success", "request_id": "stop_task", "response": {}}});
        assert!(events(ok).is_empty());
    }

    #[test]
    fn a_rewind_forks_the_session_at_its_reply() {
        assert_eq!(resume_args("s", None), ["--resume", "s"]);
        assert_eq!(resume_args("s", Some("u")), ["--resume", "s", "--resume-session-at", "u", "--fork-session"]);
        // each reply of its own is a point to rewind to
        let m = json!({"type": "assistant", "uuid": "u1", "message": {"content": [{"type": "text", "text": "hi"}]}});
        assert!(matches!(&events(m)[..], [AgentEvent::Text(_), AgentEvent::Reply(u)] if u == "u1"));
        // a call's is not: its result would be missing
        let m = json!({"type": "assistant", "uuid": "u2", "message": {"content": [{"type": "tool_use", "id": "t", "name": "Bash", "input": {}}]}});
        assert!(!events(m).iter().any(|e| matches!(e, AgentEvent::Reply(_))));
    }

    #[test]
    fn reads_the_usage_limits() {
        // as Claude Code 2.x writes it after a call
        let m = json!({"type": "rate_limit_event", "rate_limit_info": {"status": "allowed", "resetsAt": 1796482800,
            "rateLimitType": "seven_day", "unifiedWindows": {"seven_day": {"utilization": 0.75, "resetsAt": 1796482800, "status": "allowed"}}},
            "uuid": "u", "session_id": "s"});
        let seven = Limit { name: "seven_day".into(), used: 0.75, resets: 1796482800, status: "allowed".into() };
        assert!(matches!(&events(m)[..], [AgentEvent::Limits(l)] if l[..] == [seven]));
    }

    #[test]
    fn reads_a_prompt_suggestion() {
        let m = json!({"type": "prompt_suggestion", "suggestion": "run the tests", "uuid": "u", "session_id": "s"});
        assert!(matches!(&events(m)[..], [AgentEvent::Suggestion(s)] if s == "run the tests"));
    }

    #[test]
    fn reads_the_background_shells() {
        // as Claude Code 2.x writes it: a subagent is no shell
        let some = json!({"type": "system", "subtype": "background_tasks_changed", "tasks": [
            {"task_id": "bim00vk1q", "run_id": "r", "task_type": "local_bash", "description": "Watch the tests"},
            {"task_id": "a9", "task_type": "local_agent", "description": "Review"}]});
        let [AgentEvent::Jobs(jobs)] = &events(some)[..] else { panic!("no jobs") };
        assert_eq!(jobs, &[("bim00vk1q".to_owned(), "Watch the tests".to_owned())]);
        let none = json!({"type": "system", "subtype": "background_tasks_changed", "tasks": []});
        assert!(matches!(&events(none)[..], [AgentEvent::Jobs(j)] if j.is_empty()));
    }

    #[test]
    fn reads_context_and_window() {
        let reply = json!({"type": "assistant", "message": {"content": [], "usage": {
            "input_tokens": 2, "cache_read_input_tokens": 140_000, "cache_creation_input_tokens": 998, "output_tokens": 50}}});
        assert!(matches!(events(reply)[..], [AgentEvent::Context(141_000, None)]));
        // the cache it wrote, and for how long
        let wrote = |k: &str| {
            json!({"type": "assistant", "message": {"content": [], "usage": {
                "input_tokens": 2, "cache_creation_input_tokens": 998, "cache_creation": {k: 998}}}})
        };
        assert!(matches!(events(wrote("ephemeral_1h_input_tokens"))[..], [AgentEvent::Context(1000, Some(d))] if d.as_secs() == 3600));
        assert!(matches!(events(wrote("ephemeral_5m_input_tokens"))[..], [AgentEvent::Context(1000, Some(d))] if d.as_secs() == 300));
        let end = json!({"type": "result", "total_cost_usd": 0.5, "modelUsage": {
            "claude-haiku": {"contextWindow": 200_000}, "claude-opus": {"contextWindow": 1_000_000}}});
        assert!(matches!(events(end)[..], [AgentEvent::TurnEnd { window: 1_000_000, .. }]));
        let bare = json!({"type": "result"});
        assert!(matches!(events(bare)[..], [AgentEvent::TurnEnd { window: 0, .. }]));
        // a failed turn says what it ended on, its first line; a good one nothing
        let failed = json!({"type": "result", "subtype": "success", "is_error": true, "result": "\nAPI Error: 529 Overloaded\n{\"type\":\"error\"}"});
        assert!(matches!(&events(failed)[..], [AgentEvent::TurnEnd { is_error: true, error, .. }] if error == "API Error: 529 Overloaded"));
        // its JSON body, on the same line, read as its message
        let body = json!({"type": "result", "is_error": true, "result": "API Error: 529 {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}"});
        assert!(matches!(&events(body)[..], [AgentEvent::TurnEnd { error, .. }] if error == "API Error: 529 Overloaded"));
        // Claude Code's own text of it is not the member's: the card says it
        let said = json!({"type": "assistant", "message": {"model": "<synthetic>", "content": [{"type": "text", "text": "API Error: 529 {}"}]}});
        assert!(events(said).is_empty());
        let good = json!({"type": "result", "is_error": false, "result": "Done."});
        assert!(matches!(&events(good)[..], [AgentEvent::TurnEnd { error, .. }] if error.is_empty()));
    }

    /// Each harness's stream read into events, as a member's reader thread
    /// does: the time and heap a line costs, before and after a change to
    /// the read path (semih #7517). `cargo test -q --release --lib
    /// parse_speed -- --ignored --nocapture`; under valgrind with
    /// PARSE_ROUNDS=100 for the allocations.
    #[test]
    #[ignore]
    fn parse_speed() {
        let rounds: usize = std::env::var("PARSE_ROUNDS").ok().and_then(|r| r.parse().ok()).unwrap_or(10_000);
        let claude = [
            json!({"type": "stream_event", "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Riv"}}, "parent_tool_use_id": null}),
            json!({"type": "assistant", "uuid": "u2", "message": {"usage": {"input_tokens": 9000}, "content": [{"type": "tool_use", "id": "r1", "name": "Read", "input": {"file_path": "/tmp/a.txt"}}]}}),
            json!({"type": "user", "message": {"content": [{"tool_use_id": "r1", "type": "tool_result", "content": "1\thello"}]}}),
            json!({"type": "assistant", "uuid": "u1", "message": {"content": [{"type": "text", "text": "It holds hello."}]}}),
            json!({"type": "result", "is_error": false, "result": "Done.", "total_cost_usd": 0.5}),
        ]
        .map(|l| l.to_string() + "\n")
        .concat();
        let codex = include_str!("../tests/codex/events.jsonl");
        for (name, lines, is_codex) in [("claude", claude.as_str(), false), ("codex", codex, true)] {
            let input = lines.repeat(rounds);
            let n = input.lines().count();
            let (tx, rx) = std::sync::mpsc::channel();
            let at = Instant::now();
            if is_codex {
                let mut r = codex::Reader::default();
                read(input.as_bytes(), 0, tx, move |m| r.events(m));
            } else {
                read(input.as_bytes(), 0, tx, events);
            }
            let took = at.elapsed();
            let got = rx.try_iter().count();
            println!("{name}: {n} lines, {got} events, {:.0} ns/line", took.as_nanos() as f64 / n as f64);
        }
    }
}
