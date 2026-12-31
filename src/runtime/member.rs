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

//! Events providers send to the runtime and the app.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::Value;

mod partial;
pub(crate) mod permissions;
pub mod sign_in;

pub use partial::PartialCall;

/// A shell a member runs in the background.
pub struct Job {
    pub id: String,
    /// What it does, as the member described it.
    pub what: String,
    pub source: Option<JobSource>,
    /// Plain output for the Web detail, prepared when the reader updates it.
    pub web_log: String,
    pub since: Instant,
    /// A test run or CI watch can appear before it reports a count.
    pub show_progress: bool,
    /// The device and inode of the file that Claude Code writes its output to.
    pub log: Option<(u64, u64)>,
    /// A long run of the member's own shell call (`App::update_runs`), not a
    /// background job: it has no output here, and `/stop` is what ends it.
    pub run: bool,
}

impl Job {
    pub fn new(id: String, what: String) -> Self {
        Self { id, what, source: None, web_log: String::new(), since: Instant::now(), show_progress: false, log: None, run: false }
    }
}

pub struct NativeJob {
    pub id: String,
    pub label: String,
    pub source: JobSource,
}

pub struct JobSource {
    pub command: String,
    pub path: PathBuf,
    /// The session that its command leads.
    pub session: u32,
    /// The lock its command waits for or holds, when collab sees it.
    pub(crate) lock: Option<crate::platform::lock_job::LockWait>,
}

pub enum JobResult {
    Stopped,
    Finished { outcome: JobOutcome, exit_code: Option<i32>, log: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobOutcome {
    Passed,
    Failed,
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
    /// Why its turn does not run in Claude Code's fast mode; none: it does.
    pub not_fast: Option<String>,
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

#[derive(Clone, Copy, Debug)]
pub enum ApiAttempt {
    Begin,
    Commit,
    Discard(Option<Instant>),
}

#[derive(Clone, Copy, Debug)]
pub enum RequestState {
    Response,
    FirstEvent,
    Progress,
    Retry { status: Option<u16>, next: usize, limit: usize, until: Instant },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TurnRetry {
    Never,
    /// A permanent refusal with a local, safe notification reason.
    Refused(&'static str),
    /// The ChatGPT plan is held until the person chooses Retry.
    PlanLimit,
    /// The harness has only a provider message, not a structured failure.
    ProviderText,
}

/// Temporary display events. They do not change the conversation or run a tool.
pub enum Preview {
    ThoughtDelta(String),
    /// A new attempt began: the last one's thought and unfinished calls go.
    Reset,
    /// A tool call the model is writing. Only Write previews carry text;
    /// the screen masks it before storing or displaying it.
    Call {
        id: String,
        tool: String,
        path: Option<String>,
        lines: usize,
        text: CallText,
    },
}

#[derive(Default)]
pub struct CallText {
    pub first: bool,
    pub text: String,
    pub end: bool,
}

/// How Claude Code's reply to /context starts.
pub(crate) const CONTEXT_HEADING: &str = "## Context Usage";

pub enum AgentEvent {
    Text(String),
    /// What a command of its program's own printed, as Claude Code's
    /// /context: not the model's words.
    CommandReply(String),
    Skills(Vec<(String, String)>),
    /// An MCP recovery notice written with this member's ACP prompt.
    McpNotice(String),
    /// A line for the person that the member's harness wrote, shown as it
    /// comes: what went wrong around the program and what to do.
    Notice(String),
    /// An OpenAI request will be retried after an interrupted stream.
    RequestRetry(String),
    /// The HTTP status the provider answered the turn's last request
    /// with. It comes just before the failed `TurnEnd`.
    FailStatus(u16),
    /// A piece of text as it is written; the whole of it comes as `Text`.
    Delta(String),
    Preview(Preview),
    ApiAttempt(ApiAttempt),
    RequestState(RequestState),
    /// What it thought before it acted, as the model sums it up.
    Thinking(String),
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    /// Display only: the files changed by one native patch.
    PatchRecorded {
        id: String,
        patch: RecordedPatch,
    },
    ToolResult {
        id: String,
        is_error: bool,
        text: String,
    },
    /// A completed provider tool. It did not run on this computer.
    RemoteTool {
        name: String,
        input: Value,
        timing: Option<(std::time::Instant, std::time::Instant)>,
    },
    /// `why`: the provider's own reason to ask, as it gave it (Claude
    /// Code's `decision_reason_type: decision_reason`); empty if none.
    Ask {
        request_id: String,
        tool: String,
        input: Value,
        suggestions: Value,
        why: String,
    },
    /// The tool call of the permission request `request_id` that follows:
    /// a denied request's call card says so.
    AskCall {
        request_id: String,
        call: String,
    },
    /// A patch approval. The tool names the first edit; the target lists all changes.
    FileChangeAsk {
        request_id: String,
        tool: String,
        input: Value,
        target: String,
    },
    /// A command that passed the group's rules. The person can allow later
    /// commands from this provider that also pass the rules.
    GroupCommandAsk {
        request_id: String,
        tool: String,
        input: Value,
    },
    /// Open a site origin, without the page address or the browser steps.
    BrowserAsk {
        request_id: String,
        origin: String,
    },
    /// Send `text` once to the group of the folder `project`.
    OutsideAsk {
        request_id: String,
        project: String,
        text: String,
        at: String,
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
    /// for this call: `server`, the card's line `target` of where the
    /// call goes (`mcp_tools::sent_at`, `sent_by`), its tool `name`.
    McpAsk {
        request_id: String,
        tool: String,
        input: Value,
        server: String,
        target: String,
        name: String,
        warning: bool,
    },
    /// An `Ask` of one of collab's own tools, not Move Lines, that Claude
    /// Code's plan mode made (`decision_reason_type` "mode"), its
    /// --allowedTools aside: collab may answer it with no card.
    ModeAsk(Box<AgentEvent>),
    AskWithdrawn {
        request_id: String,
    },
    /// A request the member's provider adapter refuses before a card,
    /// with `why`, which the member reads.
    Refused {
        request_id: String,
        why: String,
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
        cost: Option<f64>,
        window: u64,
        error: String,
        retry: TurnRetry,
    },
    /// The process's session id, to continue it if the process ends.
    Session(String),
    /// The session id and its directory, as the Antigravity probe proved.
    SessionAt(String, PathBuf),
    /// Claude acknowledged the saved first user message of a task conversation.
    TaskFirstMessage {
        session_id: String,
        message_id: String,
    },
    /// The member needs a sign-in, and why. Reply on success; drop on cancel.
    LoginNeeded(sign_in::Provider, sign_in::Need, std::sync::mpsc::Sender<()>),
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
    /// Its turn that ends did not run in Claude Code's fast mode, and why.
    NotFast(String),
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
    /// What its turns' use is kept under, as a turn or its session starts:
    /// an others member's endpoint, "others/<name>".
    Provider(String),
    /// Claude Code refused to stop a background task (stop_task): why.
    StopRefused(String),
    /// A saved Steer post was taken into the provider's turn.
    SteerTaken(i64),
    /// Stop withdrew this Steer post from the provider's queue.
    SteerCancelled(i64),
    /// The turn ended without this Steer post: it waits in the queue as
    /// any other.
    SteerReturned(i64),
    /// The next result ends a turn, but a written Steer post still waits.
    SteerContinues,
    /// A queued Steer post ended after the previous result, without a turn.
    SteerDrained,
    /// The provider refused to move a command after receiving the post.
    SteerRefused(u64),
    /// A CLI without queue cancellation started a post Stop had targeted.
    SteerStopAgain,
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
        summary: Option<String>,
    },
    /// Before `Compacted` if Claude kept messages outside the summary.
    /// The transcript boundary and summary UUIDs; none if not identified.
    ClaudeCompactionTail(Option<(String, String)>),
    /// New tools kept with a successful compaction.
    CompactedTools(Vec<String>),
    /// The shells it runs in the background now (Bash's run_in_background),
    /// each its id and what it does: the whole list, every time it changes.
    Jobs(Vec<(String, String)>),
    /// Native shells include their full command and output path.
    NativeJobs(Vec<NativeJob>),
    /// A native shell's end and the remaining shells, in one update.
    JobFinished {
        id: String,
        result: JobResult,
        jobs: Vec<NativeJob>,
    },
    /// A native member's background job ended: its end waits in the
    /// member's inbox until a turn takes it.
    JobEnded,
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
    /// The subagent of the Agent call with this id runs no more, and its
    /// process stays up. Its result is unknown; a report can still come.
    SubAgentLost(String),
    /// After its turn, what Claude Code thinks its user would write next
    /// (--prompt-suggestions).
    Suggestion(String),
    /// A process ended before it could accept a user turn. Do not retry.
    LaunchFailed(String),
    Exited,
}

/// Display data only. Never part of the model's tool result.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct RecordedPatch {
    pub files: Vec<RecordedFile>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub uncertain: bool,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct RecordedFile {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub hunks: Vec<RecordedHunk>,
    #[serde(skip)]
    wire: std::sync::OnceLock<(String, usize, usize)>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedHunk {
    pub old_start: u64,
    pub new_start: u64,
    pub lines: Vec<String>,
}

impl RecordedPatch {
    pub(crate) fn counts(&self) -> (usize, usize) {
        self.files.iter().fold((0, 0), |(add, del), file| {
            let (_, added, removed) = file.wire();
            (add + added, del + removed)
        })
    }
}

impl RecordedFile {
    pub(crate) fn new(path: String, hunks: Vec<RecordedHunk>) -> Self {
        Self { path, from: None, hunks, wire: Default::default() }
    }

    /// Keep one TSP string for a file instead of serializing each line on every frame.
    pub(crate) fn diff_text(&self) -> &str {
        &self.wire().0
    }

    fn wire(&self) -> &(String, usize, usize) {
        self.wire.get_or_init(|| {
            let mut text = String::new();
            if let Some(from) = &self.from {
                let header_path = |path: &str| path.replace('\r', "\\r").replace('\n', "\\n");
                let _ = writeln!(text, "rename from {}\nrename to {}", header_path(from), header_path(&self.path));
            }
            let (mut added, mut removed) = (0, 0);
            for h in &self.hunks {
                let old = h.lines.iter().filter(|l| !l.starts_with('+')).count();
                let new = h.lines.iter().filter(|l| !l.starts_with('-')).count();
                added += h.lines.len() - old;
                removed += h.lines.len() - new;
                let _ = writeln!(text, "@@ -{},{} +{},{} @@", h.old_start, old, h.new_start, new);
                for line in &h.lines {
                    text.push_str(line);
                    text.push('\n');
                }
            }
            (text, added, removed)
        })
    }
}
