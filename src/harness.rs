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

//! The programs a member runs, each behind `Harness`: collab asks every
//! member the same, and a new program is one more module.
//! What each says back is read into `AgentEvent`s, which the rest of
//! collab reads alone.

pub mod acp;
pub mod antigravity;
pub mod claude;
pub mod http;
pub mod openai;
pub mod provider;
pub mod sign_in;

use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

use serde_json::Value;

use crate::platform::paths::Paths;
use crate::runtime::agents::AgentEvent;

/// What a member's program starts with: who and where it is, and how it
/// goes on.
pub struct Launch<'a> {
    pub name: &'a str,
    pub dir: &'a Path,
    pub paths: &'a Paths,
    /// The member's model, else the group's.
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    /// Its session or thread, to go on with.
    pub session: Option<&'a str>,
    /// The outside session it continues, as a copy.
    pub origin: Option<&'a str>,
    /// /rewind: the reply its copy of the session ends at.
    pub rewind_at: Option<&'a str>,
    /// Where it works and who the user is, after its brief.
    pub place: &'a str,
    /// Its permission mode.
    pub mode: &'a str,
    /// Its mode out of plan mode changes its own tree without asking
    /// (auto or acceptEdits), for a program whose modes cannot say so.
    pub edits: bool,
    /// The group's name, for its session's title.
    pub group: Option<&'a str>,
    /// The group's hub, for a member in collab's own process (OpenAI).
    pub hub: Option<&'a std::sync::Arc<crate::runtime::hub::Hub>>,
}

/// A member's program, started.
pub struct Started {
    pub proc: Box<dyn Harness>,
    /// What of its system prompt its session keeps, to compare when it
    /// resumes; none for a program that keeps nothing to compare.
    pub prompt: Option<String>,
    /// It goes on with its session.
    pub resuming: bool,
}

/// Which program runs a member, by its model's company.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Claude,
    /// A pick kept from the codex wrapper: it starts not, and collab moves
    /// it to OpenAI at its start.
    Wrapper,
    /// OpenAI's models run by collab itself, no program.
    OpenAi,
    /// Google models run in Antigravity's ACP process.
    Antigravity,
}

/// The codex wrapper's picks, read only to move them to OpenAI. Its prefix
/// is collab's own, never shown nor typed: the old picks file's "openai/X"
/// is read as "codex/X".
const WRAPPER: Features = Features {
    prefix: "codex/",
    icon: "provider:openai",
    models: &[],
    listed: None,
    versions: &[],
    bare_aliases: false,
    diff_by_command: true,
    auto_compact: true,
    plan_price: None,
    plan_mode_tool: false,
    context: false,
    context_total_only: None,
    rewind: false,
    jobs: false,
    suggestions: false,
    side_chat: None,
};

impl Kind {
    pub const ALL: [Self; 4] = [Self::Claude, Self::Wrapper, Self::OpenAi, Self::Antigravity];

    pub fn features(self) -> &'static Features {
        match self {
            Self::Claude => &claude::FEATURES,
            Self::Wrapper => &WRAPPER,
            Self::OpenAi => &openai::member::FEATURES,
            Self::Antigravity => &antigravity::FEATURES,
        }
    }

    /// The platform identifier stored on a turn; None for the retired wrapper.
    pub const fn provider(self) -> Option<&'static str> {
        match self {
            Self::Claude => Some("claude"),
            Self::Wrapper => None,
            Self::OpenAi => Some("openai"),
            Self::Antigravity => Some("antigravity"),
        }
    }

    /// What runs `model`, by its company: "openai/…" (or its old alias)
    /// collab, "codex/…" the wrapper, which starts not; any
    /// other, "anthropic/…" or a bare "opus", Claude Code.
    pub fn of(model: Option<&str>) -> Kind {
        match model {
            Some(m) if m.starts_with(crate::store::openai_migration::OLD_MODEL) => Kind::OpenAi,
            Some(m) => Self::ALL.into_iter().find(|k| m.starts_with(k.features().prefix)).unwrap_or_default(),
            None => Kind::Claude,
        }
    }
}

/// A model as collab runs it for OpenAI: the wrapper's "codex/X" and
/// the old OpenAI alias are "openai/X"; any other is itself.
pub fn openai_of(model: &str) -> std::borrow::Cow<'_, str> {
    match model.strip_prefix(WRAPPER.prefix).or_else(|| model.strip_prefix(crate::store::openai_migration::OLD_MODEL)) {
        Some(name) => format!("{}{name}", openai::member::FEATURES.prefix).into(),
        None => model.into(),
    }
}

/// A model as the old picks file kept it: its old alias is
/// "openai/X", and its "openai/X" the wrapper's, "codex/X".
pub fn of_old_picks(model: &str) -> String {
    match model.strip_prefix(openai::member::FEATURES.prefix) {
        Some(name) => format!("{}{name}", WRAPPER.prefix),
        None => openai_of(model).into_owned(),
    }
}

/// A model a service lists: its name as typed after the prefix, and the
/// name shown.
pub type Listed = (String, String);

/// Now, in unix ms: a turn's key in openai_requests.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// A call as Claude Code names it, so its card reads the same whichever
/// program made it: a shell command is Bash.
pub(crate) fn bash(command: &str) -> (String, Value) {
    ("Bash".into(), serde_json::json!({ "command": command }))
}

/// A file's change as Claude Code's Edit: each (old, new) text one edit,
/// two or more a MultiEdit; none, the file alone.
pub(crate) fn edit(path: &str, edits: &[(String, String)]) -> (String, Value) {
    match edits {
        [] => ("Edit".into(), serde_json::json!({ "file_path": path })),
        [(old, new)] => ("Edit".into(), serde_json::json!({ "file_path": path, "old_string": old, "new_string": new })),
        _ => {
            let edits: Vec<Value> = edits.iter().map(|(old, new)| serde_json::json!({ "old_string": old, "new_string": new })).collect();
            ("MultiEdit".into(), serde_json::json!({ "file_path": path, "edits": edits }))
        }
    }
}

/// A new file as Claude Code's Write.
pub(crate) fn write(path: &str, content: &str) -> (String, Value) {
    ("Write".into(), serde_json::json!({ "file_path": path, "content": content }))
}

/// An MCP server's tool as Claude Code names it: mcp__server__tool.
pub(crate) fn mcp(server: &str, tool: &str, args: Value) -> (String, Value) {
    (format!("mcp__{server}__{tool}"), args)
}

/// Model names and operations supplied by a member's program.
pub struct Features {
    pub prefix: &'static str,
    pub icon: &'static str,
    pub models: &'static [&'static str],
    /// The models its service lists for the account now, after `models`.
    pub listed: Option<fn() -> Vec<Listed>>,
    /// The version an alias of `models` runs on as the program last said:
    /// a picker's row names it until a member on it reports its own.
    pub versions: &'static [(&'static str, &'static str)],
    pub bare_aliases: bool,
    /// Its compaction keeps a wake's text whole: a review's diff comes as
    /// the command that shows it, not in the wake.
    pub diff_by_command: bool,
    /// Whether collab sends its own automatic compaction requests.
    pub auto_compact: bool,
    pub plan_price: Option<&'static str>,
    pub plan_mode_tool: bool,
    pub context: bool,
    /// Why the Context panel can show only the total, not a breakdown.
    pub context_total_only: Option<&'static str>,
    pub rewind: bool,
    pub jobs: bool,
    pub suggestions: bool,
    pub side_chat: Option<&'static SideChat>,
}

pub struct SideChat {
    pub prepare: fn(&Launch, SideQuestion) -> io::Result<SideRun>,
}

type SideExchange = Box<dyn FnOnce(&(dyn Fn() -> bool + Sync)) -> io::Result<SideAnswer> + Send>;

pub enum SideRun {
    Command(Command, fn(&[u8]) -> Option<SideAnswer>),
    Exchange(SideExchange),
}

impl SideRun {
    /// Run until an answer, member interruption or group shutdown.
    pub fn run(self, closing: &AtomicBool, stop: &AtomicBool) -> io::Result<SideAnswer> {
        let cancelled = || closing.load(Ordering::Acquire) || stop.load(Ordering::Acquire);
        let interrupted = || io::Error::new(io::ErrorKind::Interrupted, "the side question was stopped");
        if cancelled() {
            return Err(interrupted());
        }
        match self {
            Self::Command(mut cmd, parse) => {
                let mut child = crate::platform::proc::spawn_group(cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()))?;
                let mut stdout = child.stdout.take().ok_or_else(|| io::Error::other("no stdout"))?;
                let read = std::thread::Builder::new().name("btw-out".into()).spawn(move || {
                    let mut out = Vec::new();
                    io::Read::read_to_end(&mut stdout, &mut out).map(|_| out)
                })?;
                // The command and its stdout both end, or the stop comes: a
                // process it left behind can hold the pipe after it exits.
                let mut status = None;
                let status = loop {
                    if status.is_none() {
                        status = child.try_wait()?;
                    }
                    if status.is_some() && read.is_finished() {
                        break status;
                    }
                    if cancelled() {
                        let _ = crate::platform::proc::kill_group(child.id());
                        let _ = child.wait();
                        break None;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                };
                // What it left behind ends with it, before its job is closed.
                if crate::platform::proc::group_left(child.id()) {
                    let _ = crate::platform::proc::kill_group(child.id());
                }
                crate::platform::proc::ended(child.id());
                let out = read.join().map_err(|_| io::Error::other("reading the answer panicked"))??;
                let status = status.ok_or_else(interrupted)?;
                parse(&out).ok_or_else(|| io::Error::other(format!("{} ended with {status}", cmd.get_program().to_string_lossy())))
            }
            Self::Exchange(run) => run(&cancelled),
        }
    }
}

pub struct SideQuestion<'a> {
    pub session: &'a str,
    pub active: bool,
    pub last_reply: &'a str,
    pub human: &'a str,
    pub history: &'a [(String, String)],
    pub question: &'a str,
}

pub(super) fn side_prompt(side: &SideQuestion) -> String {
    let SideQuestion { human, history, question, .. } = *side;
    let mut prompt = format!(
        "[collab] A side question from @{human}, asked aside while you work: answer it from what you already know, \
         in a few lines, without any tool; it does not go into your conversation."
    );
    if !history.is_empty() {
        prompt.push_str("\n\nEarlier side questions and your answers, oldest first:");
        for (q, a) in history {
            prompt.push_str(&format!("\n\nQ: {q}\nA: {a}"));
        }
        prompt.push_str("\n\nThe question now:");
    }
    prompt.push_str("\n\n");
    prompt.push_str(question);
    prompt
}

/// What asks a member for `human`'s next message, after its turn.
pub(super) fn suggest_prompt(human: &str) -> String {
    format!(
        "[collab] Do not answer this message and do not use a tool. Write the next message that @{human} will probably send to you. \
         Write it as @{human} writes, in the language of @{human}'s last message. Write one line of at most 12 words. \
         Write only that message. If you cannot tell, write nothing."
    )
}

#[derive(Debug)]
pub enum SideAnswer {
    /// `limits`: the plan's usage its answer said (an OpenAI member's)
    Text {
        text: String,
        cost: Option<f64>,
        cached: u64,
        limits: Vec<crate::runtime::agents::Limit>,
    },
    Empty(String),
}

impl Features {
    pub fn typed<'a>(&self, model: &'a str) -> &'a str {
        if self.bare_aliases { model.strip_prefix(self.prefix).unwrap_or(model) } else { model }
    }

    /// Whether `model` is one of its own: a suggested or listed one, else,
    /// with neither kept bare nor listed, any name after its prefix.
    pub fn accepts(&self, model: &str) -> bool {
        let Some(name) = (if self.bare_aliases { Some(self.typed(model)) } else { model.strip_prefix(self.prefix) }) else { return false };
        match self.listed {
            Some(l) => self.models.contains(&name) || l().iter().any(|(m, _)| m == name),
            None if self.bare_aliases => self.models.contains(&name),
            None => !name.is_empty(),
        }
    }
}

impl Kind {
    /// Starts member `l`'s program; its events come on `tx` as `ix`'s.
    pub fn start(self, l: &Launch, ix: usize, tx: &Sender<(usize, AgentEvent)>) -> io::Result<Started> {
        match self {
            Kind::Claude => claude::start(l, ix, tx),
            // the wrapper starts no more: its members run on OpenAI
            Kind::Wrapper => Err(io::Error::other(format!("@{} is on the codex wrapper, which collab no longer starts. Restart collab to move it.", l.name))),
            Kind::OpenAi => openai::member::start(l, ix, tx),
            Kind::Antigravity => antigravity::start(l, ix, tx),
        }
    }
}

/// Runs `cmd` piped, its stderr to <name>.stderr in the data.
fn spawn(mut cmd: Command, l: &Launch, what: &str) -> io::Result<(Child, ChildStdin, ChildStdout)> {
    let err = std::fs::File::create(l.paths.data.join(format!("{}.stderr", l.name)))?;
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(err)
        .spawn()
        .map_err(|e| io::Error::new(e.kind(), format!("starting {what} for @{}: {e}", l.name)))?;
    let stdin = child.stdin.take().expect("piped");
    let stdout = child.stdout.take().expect("piped");
    Ok((child, stdin, stdout))
}

/// The group's hook as a shell runs it, each word quoted.
pub(crate) fn hook_command(exe: &Path, data: &Path, name: &str) -> String {
    let q = |s: &str| format!("'{}'", s.replace('\'', r"'\''"));
    format!("{} hook {} {}", q(&exe.to_string_lossy()), q(&data.to_string_lossy()), q(name))
}

/// Member `name`'s own environment, a KEY=VALUE a line in env/<name> in the
/// data: a trial on one member, such as a shorter prompt cache; a shell's `export X=1` and `X = 1` read as X=1.
pub(crate) fn own_env(cmd: &mut Command, paths: &Paths, name: &str) {
    for l in std::fs::read_to_string(paths.data.join("env").join(name)).unwrap_or_default().lines() {
        let l = l.trim();
        let l = l.strip_prefix("export ").unwrap_or(l);
        if let Some((k, v)) = l.split_once('=').map(|(k, v)| (k.trim(), v.trim())).filter(|(k, _)| !k.is_empty() && !k.starts_with('#')) {
            cmd.env(k, v);
        }
    }
}

/// What a turn runs with, for a program that takes it with each turn.
pub struct Turn<'a> {
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    /// Its plan waits for approval: the turn is in plan mode.
    pub planning: bool,
    /// The person whose message starts the turn: a member that makes its
    /// own suggestions guesses their next message after it.
    pub suggest: Option<&'a str>,
}

/// The person's answer to a permission request.
pub enum Answer<'a> {
    /// The call goes on as it was asked; `always` also allows it, with the
    /// program's suggested rules, for the rest of the session.
    Allow { input: &'a Value, suggestions: &'a Value, always: bool },
    /// It does not, and the member reads why.
    Deny(&'a str),
}

/// A member's running program, as collab drives it.
pub trait Harness: Send {
    /// A message of the group's or the person's, as a turn.
    fn send(&mut self, text: &str, turn: &Turn) -> io::Result<()>;
    /// Compacts its conversation, a turn of its own.
    fn compact(&mut self) -> io::Result<()>;
    /// Stops the turn running.
    fn interrupt(&mut self) -> io::Result<()>;
    /// Drops the suggestion it still makes after its turn; a program that
    /// makes it in its turn has none to drop.
    fn hush(&mut self) {}
    /// Its model from now; none: the program's own default.
    fn set_model(&mut self, model: Option<&str>) -> io::Result<()>;
    /// Its effort from now; none: the program's own default.
    fn set_effort(&mut self, effort: Option<&str>) -> io::Result<()>;
    /// Its permission mode from now: plan, or out of it.
    fn set_mode(&mut self, mode: &str) -> io::Result<()>;
    /// Answers its permission request `request_id`.
    fn answer(&mut self, request_id: &str, answer: Answer) -> io::Result<()>;
    /// Stops the shell `id` it runs in the background; a program that runs
    /// none has none to stop.
    fn stop_job(&mut self, _id: &str) -> io::Result<()> {
        Ok(())
    }
    /// Asks what fills its context, read as its turn's reply.
    fn ask_context(&mut self) -> io::Result<()> {
        Err(io::Error::other("this member's program cannot say what fills its context"))
    }
    /// Ends the process and what it started.
    fn kill(&mut self);
    /// Reaps the process or joins the member's worker. Returns true on success.
    fn wait(&mut self) -> bool;
}

/// Turns one process's stdout into events until it ends, each line by
/// `parse`: Claude Code's `events`.
pub fn read(stdout: impl io::Read, ix: usize, tx: Sender<(usize, AgentEvent)>, mut parse: impl FnMut(Value) -> Vec<AgentEvent>) {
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
