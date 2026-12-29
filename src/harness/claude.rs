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

//! A Claude Code member: `claude -p` in stream-json, its messages a JSON
//! line each on its stdin.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write as _;
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Answer, Harness, Launch, McpAsk, Started, Turn, hook_command, own_env, read};
use crate::runtime::forward;
use crate::runtime::hub::Hub;
use crate::runtime::member::{
    AgentEvent, CONTEXT_HEADING, Init, Limit, PartialCall, Preview, RequestState, TurnRetry,
    permissions::{allowed, with_rule},
};
use crate::runtime::move_lines;
use crate::runtime::worktree::{prompt_file, workdir_for};
use crate::store::Paid;
use crate::trust::{self, Blocked, Snapshot};

mod first_turn;
mod search;
pub(crate) mod session_env;
pub(crate) mod sessions;
mod steer;
mod tasks;

pub use first_turn::{FirstDelivery, FirstTurn};

const SKILL_INVENTORY: &str = "collab-skill-inventory";

/// What `claude auth status` says, run as `cmd` (Claude Code's program, its
/// directory and environment set), at most 8 KB of it; None when the
/// program is not there. Past `deadline` or on `stop` it is ended.
pub(crate) fn auth_status(mut cmd: Command, deadline: Instant, stop: &AtomicBool) -> io::Result<Option<String>> {
    // stopped before it starts: no command runs
    if stop.load(Ordering::Relaxed) {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "Claude status check stopped"));
    }
    // A file cannot block waiting for an inherited stdout pipe to close.
    let mut stdout = tempfile::tempfile()?;
    cmd.args(["auth", "status"]).stdin(Stdio::null()).stderr(Stdio::null()).stdout(stdout.try_clone()?);
    let mut child = match crate::platform::proc::spawn_tied(&mut cmd) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    let pid = child.id();
    let result = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if stop.load(Ordering::Relaxed) || left.is_zero() {
            break Err(io::Error::new(io::ErrorKind::Interrupted, "Claude status check stopped"));
        }
        match child.try_wait() {
            // Signed-out status can have a nonzero exit code and valid JSON.
            Ok(Some(_)) => break Ok(()),
            Ok(None) => std::thread::sleep(left.min(Duration::from_millis(10))),
            Err(e) => break Err(e),
        }
    };
    let _ = crate::platform::proc::kill_group(pid);
    let _ = child.wait();
    crate::platform::proc::ended(pid);
    result?;
    stdout.rewind()?;
    let mut text = String::new();
    stdout.take(8192).read_to_string(&mut text)?;
    Ok(Some(text))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaudeStatus {
    Ready,
    Missing,
    SignInRequired,
    Unknown,
}

/// Local Claude Code status. Run on a worker, not the UI thread. Set `stop`
/// and join the worker when leaving setup so no child is left behind.
pub fn probe_claude(stop: &AtomicBool) -> ClaudeStatus {
    let key = std::env::var_os("ANTHROPIC_API_KEY").is_some_and(|k| !k.is_empty());
    probe(&crate::platform::paths::claude(), key, Duration::from_secs(2), stop)
}

pub(crate) fn probe(exe: &Path, key: bool, timeout: Duration, stop: &AtomicBool) -> ClaudeStatus {
    if stop.load(Ordering::Relaxed) {
        return ClaudeStatus::Unknown;
    }
    match auth_status(Command::new(exe), Instant::now() + timeout, stop) {
        Ok(Some(status)) => signed(Some(&status), key),
        Ok(None) => ClaudeStatus::Missing,
        Err(_) => ClaudeStatus::Unknown,
    }
}

/// An installed Claude Code's status by `claude auth status`'s output;
/// `key`: ANTHROPIC_API_KEY is set, which it runs on signed out.
pub(crate) fn signed(auth: Option<&str>, key: bool) -> ClaudeStatus {
    match (claude_auth(auth), key) {
        (Some((true, _)), _) | (_, true) => ClaudeStatus::Ready,
        (Some((false, _)), false) => ClaudeStatus::SignInRequired,
        (None, false) => ClaudeStatus::Unknown,
    }
}

pub(crate) fn claude_auth(auth: Option<&str>) -> Option<(bool, Option<String>)> {
    let json: serde_json::Value = serde_json::from_str(auth?).ok()?;
    Some((json["loggedIn"].as_bool()?, json["authMethod"].as_str().map(str::to_owned)))
}

/// Claude Code's switch for the claude.ai connectors (Claude Docs, Gmail...),
/// off in a member unless the person set it: the MCP servers of the project
/// and the user's own config still load.
pub(crate) const NO_CONNECTORS: (&str, &str) = ("ENABLE_CLAUDEAI_MCP_SERVERS", "false");
const USER_SETTINGS: [&str; 2] = ["--setting-sources", "user"];

/// The built-in tools a member starts with: what its work uses. Each tool's
/// definition is in every call's prefix; Claude Code's full set made it 30k
/// tokens, this with skill descriptions cut 18k, skills kept.
/// collab's own tools come from its server, not this.
pub(crate) const TOOLS: &str = "Bash,Read,Edit,Write,EnterPlanMode,ExitPlanMode,ToolSearch,WebSearch,WebFetch,AskUserQuestion,TaskStop,Skill";

// Keep each older list until those conversations are cleared. The suffix of
// the set a conversation began with is stored in collab's prompt attestation,
// not sent to the model; its server flag picks the same list. Oldest first:
// `ask` added the ask tool, `ask asks` the asks table in query's description,
// `ask asks refusals` the refusals table there, and `task edits` the task
// edits and retries.
const TOOL_SETS: [(&str, &str); 17] = [
    ("\ncollab tool set: ask", "--ask"),
    ("\ncollab tool set: ask asks", "--asks"),
    ("\ncollab tool set: ask asks refusals", "--refusals"),
    ("\ncollab tool set: ask asks refusals task edits", "--task-edits"),
    ("\ncollab tool set: ask asks refusals task edits compare shots", "--compare-shots"),
    ("\ncollab tool set: ask asks refusals task edits compare shots hold reply", "--hold-reply"),
    ("\ncollab tool set: ask asks refusals task edits compare shots hold reply quick", "--quick"),
    ("\ncollab tool set: ask asks refusals task edits compare shots hold reply quick browser", "--browser"),
    ("\ncollab tool set: ask asks refusals task edits compare shots hold reply quick browser interact", "--interact"),
    ("\ncollab tool set: ask asks refusals task edits compare shots hold reply quick browser interact visual", "--visual"),
    ("\ncollab tool set: ask asks refusals task edits compare shots hold reply quick browser interact visual site", "--site"),
    ("\ncollab tool set: ask asks refusals task edits compare shots hold reply quick outside", "--quick-outside"),
    ("\ncollab tool set: ask asks refusals task edits compare shots hold reply quick browser interact visual site outside", "--site-outside"),
    ("\ncollab tool set: ask asks refusals task edits compare shots hold reply quick follows", "--quick-follows"),
    ("\ncollab tool set: ask asks refusals task edits compare shots hold reply quick outside follows", "--quick-outside-follows"),
    ("\ncollab tool set: ask asks refusals task edits compare shots hold reply quick browser interact visual follows", "--visual-follows"),
    ("\ncollab tool set: ask asks refusals task edits compare shots hold reply quick browser interact visual site outside follows", "--site-outside-follows"),
];

/// A new conversation's tool set.
fn newest_set() -> Option<(&'static str, &'static str)> {
    let name = crate::runtime::mcp::Query::newest().name();
    TOOL_SETS.into_iter().find(|(_, flag)| flag.strip_prefix("--") == Some(name))
}

/// The tool set `l`'s conversation began with: none before the ask tool,
/// else its suffix and server flag; a new conversation takes the newest.
fn tool_set(l: &Launch, kept: &str) -> Option<(&'static str, &'static str)> {
    if l.origin.is_some() {
        return None;
    }
    if l.session.is_none() {
        return newest_set();
    }
    TOOL_SETS.into_iter().find(|(suffix, _)| kept.ends_with(suffix))
}

/// The person's own list in `COLLAB_TOOLS` (`set`) over [`TOOLS`];
/// `default` is Claude Code's full set, no `--tools` at all.
pub(crate) fn tools(set: Option<&str>) -> Option<&str> {
    match set {
        Some("default") => None,
        Some(t) => Some(t),
        None => Some(TOOLS),
    }
}

pub(crate) fn brief(name: &str, personal_command: bool, watched: bool) -> String {
    member_brief(name, personal_command, watched, false)
}

fn member_brief(name: &str, personal_command: bool, watched: bool, search: bool) -> String {
    use crate::runtime::mcp::{Brief, Idle, JOINED, long_runs};
    let tools = if search {
        search::BRIEF
    } else {
        "Asked for what a Claude Code tool you lack does (a subagent, a monitor): say collab \
starts members with a short list, and `COLLAB_TOOLS=default collab` gives the full set."
    };
    let claude_code = format!("{tools} {}", long_runs(watched, false));
    Brief { moves: true, idle: Idle::EndTurn(&claude_code), ..JOINED }.render(name, personal_command)
}

/// Claude Code as member `l` runs: its collab server, the group's hook,
/// its system prompt, model and effort; what its prompt cache is keyed on,
/// so a side question (/btw) reads the same cache. `server` is its
/// server's mode: --managed, or --btw, which joins nothing. With it, what
/// a resumed session keeps as it began: its settings, system prompt and
/// tool list, not its model, effort or what is only shown.
pub(crate) fn command(l: &Launch, server: &str) -> io::Result<(Command, String, Option<Blocked>, Option<String>)> {
    let exe = crate::platform::run::get().cli()?;
    let kept = l.session.and_then(|_| std::fs::read_to_string(prompt_file(l.paths, l.name)).ok()).unwrap_or_default();
    let set = tool_set(l, &kept);
    let questions = set.is_some();
    let begins = l.session.is_none() && l.origin.is_none() && server != "--btw";
    let search_version =
        set.and_then(|_| if begins { search::wanted(&l.paths.data, l.name).then_some(search::Version::V2) } else { search::version_in(&kept) });
    let search = search_version.is_some();
    let mut args = vec![json!("mcp"), json!("--as"), json!(l.name), json!(server)];
    if let Some((_, flag)) = set {
        args.push(json!(flag));
    }
    args.push(json!(l.paths.root));
    // its tools in the prompt from the start, not deferred behind tool
    // search: every wake would cost a ToolSearch first
    let mcp = json!({"mcpServers": {"collab": {
        "command": exe,
        "args": args,
        "alwaysLoad": true,
    }}});
    // every call is checked against the group's rules before it runs, and
    // a side question's fork runs none; a skill's description cut at 500
    // characters, when to use it, in every call's prefix: a person's own
    // skill is whole, a long bundled one is cut
    let hook = if let Some(version) = search_version.filter(|_| server != "--btw") {
        let tree = crate::platform::paths::canonical(l.dir)?;
        let flag = if version == search::Version::V1 { "--search-v1-worktree" } else { "--search-worktree" };
        json!({"type":"command", "command":exe, "args":[json!("hook"),json!(l.paths.data),json!(l.name),json!(flag),json!(tree)],
            "onFailure":"block"})
    } else {
        let mut hook = hook_command(exe, &l.paths.data, l.name);
        if server == "--btw" {
            hook.push_str(" --btw");
        }
        json!({"type": "command", "command": hook})
    };
    let hooks = json!({
        "hooks": {"PreToolUse": [{"matcher": "*", "hooks": [hook]}]},
        "skillListingMaxDescChars": 500,
    });
    // the brief in the system prompt, where nothing cuts it, and not in
    // the server's instructions, which Claude Code cuts at 4096 chars
    // (16 KB came whole)
    let personal_command = begins || kept.contains(crate::runtime::mcp::PERSONAL_COMMAND);
    // a session that continues keeps its text, also when the watch is
    // turned off after it began
    let watched = if begins { super::runs_watched(&l.paths.data, l.name) } else { kept.contains(crate::runtime::mcp::WATCH_CI) };
    let brief = if search { member_brief(l.name, personal_command, watched, true) } else { brief(l.name, personal_command, watched) };
    let system = format!("{brief}\n\n{}", l.place);
    let asked = std::env::var("COLLAB_TOOLS").ok();
    let tools = tools(asked.as_deref());
    let fresh_tools;
    let tools = if questions && let Some(list) = tools {
        let mut chosen = list.split(',').filter(|name| name.trim() != "AskUserQuestion").collect::<Vec<_>>();
        if let Some(version) = search_version {
            search::add_tools(&mut chosen, version);
        }
        fresh_tools = chosen.join(",");
        Some(fresh_tools.as_str())
    } else {
        tools
    };
    let mut prompt = format!("{hooks}\n{system}");
    if let Some(t) = tools {
        prompt.push('\n');
        prompt.push_str(t);
    }
    // thinking as summaries, which come empty without it; only shown, the
    // requests stay the same (cache read whole), so not in the prompt
    let mut settings = hooks;
    settings["showThinkingSummaries"] = json!(true);
    if search && server != "--btw" {
        settings["disableAllHooks"] = json!(false);
    }
    // nor is the speed, which the person switches: only the request's
    // `speed` field changes with it
    if l.speed == Some(super::Speed::Fast) {
        settings["fastMode"] = json!(true);
    }
    let mut cmd = Command::new(executable());
    cmd.arg("--mcp-config").arg(mcp.to_string()).arg("--settings").arg(settings.to_string()).arg("--append-system-prompt").arg(&system);
    // Claude Code keeps the outside session's system prompt until compaction.
    let first_note_brief = (server == "--managed" && l.session.is_none() && l.origin.is_some()).then_some(system);
    if let Some(t) = tools {
        cmd.args(["--tools", t]);
    }
    if questions {
        cmd.args(["--disallowedTools", "AskUserQuestion"]);
    }
    if search {
        cmd.arg("--agents").arg(search::definition().to_string());
    }
    if let Some(m) = l.model {
        cmd.args(["--model", m]);
    }
    if let Some(e) = l.effort {
        cmd.args(["--effort", e]);
    }
    // one that continues an outside session runs in the root, where its
    // session is; its worktree is its own to change, unasked
    let extra = l.origin.map(|_| workdir_for(l.paths, l.name, l.hub.map(Arc::as_ref))).filter(|w| w != &l.paths.root);
    if let Some(extra) = &extra {
        cmd.arg("--add-dir").arg(extra);
    }
    let blocked = match trust::decide(l.paths, trust_sources(&l.paths.root, l.dir, extra.as_deref())) {
        Ok(keys) => {
            for key in keys {
                let _ = write!(prompt, "\nproject settings: {key}");
            }
            None
        }
        Err(reason) => {
            cmd.args(USER_SETTINGS);
            prompt.push_str("\nproject settings: off");
            Some(reason)
        }
    };
    if let Some(version) = search_version {
        prompt.push_str(version.attestation());
    }
    if let Some((suffix, _)) = set {
        prompt.push_str(suffix);
    }
    place(&mut cmd, l);
    if search {
        cmd.env("CLAUDE_CODE_SUBAGENT_MODEL", "haiku");
    }
    Ok((cmd, prompt, blocked, first_note_brief))
}

/// The same source selection for a member, the startup screen, and doctor.
/// A linked worktree can load its main checkout's local settings. Claude
/// Code does not stop its `.mcp.json` search at the Git root.
pub fn trust_sources(root: &Path, cwd: &Path, extra: Option<&Path>) -> io::Result<Vec<Snapshot>> {
    trust_sources_stoppable(root, cwd, extra, &|| false)
}

pub(crate) fn trust_sources_stoppable(root: &Path, cwd: &Path, extra: Option<&Path>, stopped: &dyn Fn() -> bool) -> io::Result<Vec<Snapshot>> {
    use crate::platform::paths::canonical;
    const SETTINGS: &[&str] = &[".mcp.json", ".claude/settings.json", ".claude/settings.local.json"];
    // skills, subagents and commands run the hooks of their front matter
    // (a project skill's under -p in an untrusted folder too)
    const DEFINITIONS: [(&str, trust::Layout); 3] =
        [(".claude/skills", trust::Layout::Named("SKILL.md")), (".claude/agents", trust::Layout::Markdown), (".claude/commands", trust::Layout::Markdown)];
    // a session loads the skills nested in its own directories as well,
    // once it works on files beside them
    let launchers = |dir: &Path, own: bool| -> io::Result<Vec<PathBuf>> {
        let mut names: Vec<PathBuf> = SETTINGS.iter().map(PathBuf::from).collect();
        for (tree, layout) in DEFINITIONS {
            names.extend(trust::definitions(dir, Path::new(tree), layout, "hooks")?);
        }
        if own {
            for tree in trust::nested_stoppable(dir, ".claude/skills", stopped)? {
                names.extend(trust::definitions(dir, &tree, trust::Layout::Named("SKILL.md"), "hooks")?);
            }
        }
        Ok(names)
    };
    let root = canonical(root)?;
    let cwd = canonical(cwd)?;
    let extra = extra.map(canonical).transpose()?;
    let mut local = BTreeSet::from([root.as_path(), cwd.as_path()]);
    local.extend(extra.as_deref());
    let main = trust::checkout(&cwd)?;
    let checkout = main.as_deref().filter(|path| !local.contains(path));
    let above: BTreeSet<_> = std::iter::once(cwd.as_path()).chain(extra.as_deref()).flat_map(|dir| dir.ancestors().skip(1)).collect();
    let mut snapshots = Vec::new();
    for dir in &local {
        let own = *dir == cwd || Some(*dir) == extra.as_deref();
        snapshots.extend(trust::scan(dir, &launchers(dir, own)?, false)?);
    }
    if let Some(dir) = checkout {
        snapshots.extend(trust::scan(dir, &launchers(dir, false)?, !dir.starts_with(&root))?);
    }
    for dir in above {
        if !local.contains(dir) && Some(dir) != checkout {
            snapshots.extend(trust::scan(dir, &[".mcp.json"], !dir.starts_with(&root))?);
        }
    }
    Ok(snapshots)
}

/// Where and with what environment Claude Code runs as member `l`: its
/// own process and the `claude auth status` beside it alike.
fn place(cmd: &mut Command, l: &Launch) {
    cmd.current_dir(l.dir).env("COLLAB_MEMBER", l.name);
    // no claude.ai connectors: they reconnect on most wakes, each time a
    // notice in its context (GitHub #2); the person's own setting wins
    if std::env::var_os(NO_CONNECTORS.0).is_none() {
        cmd.env(NO_CONNECTORS.0, NO_CONNECTORS.1);
    }
    own_env(cmd, l.paths, l.name);
}

/// How long `claude auth status` may take before its answer is unknown;
/// it took 39 ms locally (Claude Code 2.1.340).
const LOGIN_WAIT: Duration = Duration::from_secs(5);

/// How Claude Code pays with an init's "none" key source, from `claude auth
/// status --json`. Claude Code 2.1.340 as recorded: a subscription's login
/// is `authMethod` "claude.ai" and names its `subscriptionType`; a Console
/// (API) OAuth login is "oauth_token" and names none. Only `loggedIn`,
/// `authMethod`, `apiProvider` and `subscriptionType` are read: the output
/// also names the account. Anything else, a pairing not recorded too, is
/// Unknown.
pub(crate) fn login(out: &[u8]) -> Paid {
    let Ok(v) = serde_json::from_slice::<Value>(out) else { return Paid::Unknown };
    if v["loggedIn"] != true || v["apiProvider"] != "firstParty" {
        return Paid::Unknown;
    }
    let plan = matches!(&v["subscriptionType"], Value::String(s) if !s.is_empty());
    match (v["authMethod"].as_str(), &v["subscriptionType"]) {
        (Some("claude.ai" | "oauth_token"), _) if plan => Paid::Plan,
        (Some("oauth_token"), Value::Null) => Paid::Api,
        _ => Paid::Unknown,
    }
}

/// Runs `cmd auth status` beside a member's new process, once for the
/// process: its answer comes on `tx` as AgentEvent::Login with `ended`, the
/// process's flag. The member's stream does not wait for it; it is Unknown
/// until then. After LOGIN_WAIT, or once `ended` is set (the process is
/// stopped or killed), the command is ended and nothing is sent.
fn ask_login(cmd: Command, name: &str, ix: usize, tx: &Sender<(usize, AgentEvent)>, ended: Arc<AtomicBool>) -> io::Result<()> {
    let tx = tx.clone();
    thread::Builder::new().name(format!("login-{name}")).spawn(move || {
        let deadline = std::time::Instant::now() + LOGIN_WAIT;
        let out = auth_status(cmd, deadline, &ended);
        if ended.load(Ordering::Relaxed) {
            return;
        }
        let paid = out.ok().flatten().map_or(Paid::Unknown, |o| login(o.as_bytes()));
        let _ = tx.send((ix, AgentEvent::Login(paid, ended)));
    })?;
    Ok(())
}

/// The member's process as it starts, and what of it its session keeps.
pub(crate) fn member(l: &Launch) -> io::Result<(Command, String, Option<Blocked>, Option<String>)> {
    member_with_first(l, None)
}

fn member_with_first(l: &Launch, first: Option<&FirstTurn>) -> io::Result<(Command, String, Option<Blocked>, Option<String>)> {
    // a new session begins with this system prompt and tool list; one
    // it continues began with those kept in the data
    let (mut cmd, prompt, blocked, first_note_brief) = command(l, "--managed")?;
    cmd.args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"])
        .arg("--include-partial-messages")
        .arg("--replay-user-messages")
        // after each turn, what its user would write next: the person's
        // composer offers it
        .arg("--prompt-suggestions")
        .args(["--permission-prompts", "host", "--permission-prompt-tool", "stdio"])
        // collab's own tools need no card; every other rule stays the user's
        .args(["--allowedTools", "mcp__collab"])
        // and what the person allowed always, for any member
        .args(allowed(l.paths));
    if let Some(s) = l.session {
        cmd.args(resume_args(s, l.rewind_at));
    } else if let Some(s) = l.origin {
        cmd.args(["--resume", s, "--fork-session"]);
    } else if let Some(first) = first {
        cmd.args(["--session-id", first.session_id()]);
    }
    if let Some(n) = l.group {
        cmd.arg("--name").arg(format!("{n} · {}", l.name));
    }
    cmd.args(["--permission-mode", l.mode]);
    Ok((cmd, prompt, blocked, first_note_brief))
}

/// Starts Claude Code for member `l`, stream-json both ways, its
/// permission requests asked of collab.
pub fn start(l: &Launch, ix: usize, tx: &Sender<(usize, AgentEvent)>) -> io::Result<Started> {
    start_inner(l, ix, tx, None)
}

pub(crate) fn start_task(l: &Launch, ix: usize, tx: &Sender<(usize, AgentEvent)>, first: &FirstTurn, before_write: BeforeFirstWrite) -> io::Result<Started> {
    let folder = FirstTurn::folder(l.paths, l.name, l.dir)?;
    start_inner(l, ix, tx, Some((first, before_write, folder)))
}

fn start_inner(l: &Launch, ix: usize, tx: &Sender<(usize, AgentEvent)>, first: Option<(&FirstTurn, BeforeFirstWrite, PathBuf)>) -> io::Result<Started> {
    // its session's env files, shortened while no process of it runs
    let env = l.session.and_then(|s| session_env::dir(l.paths, l.name, l.dir, s));
    if let Some(dir) = &env
        && let Some(n) = session_env::tidy(dir).filter(|n| *n > session_env::LARGE)
    {
        let _ = tx.send((ix, AgentEvent::Notice(session_env::large(l.name, dir, n))));
    }
    let (cmd, prompt, blocked, first_note_brief) = match &first {
        Some((first, ..)) => member_with_first(l, Some(first))?,
        None => member(l)?,
    };
    let gone = Arc::<AtomicBool>::default();
    // before it can connect
    if let Some(hub) = l.hub {
        hub.set_program(l.name, gone.clone());
    }
    let (child, stdin, stdout) = super::spawn(cmd, l, "claude")?;
    let _ = tx.send((ix, AgentEvent::ProjectSettings(blocked)));
    let moves = l.hub.map(|hub| hub.moves.clone()).unwrap_or_default();
    let forward = l.hub.map(|hub| hub.personal_mcp.clone()).unwrap_or_default();
    let mut proc = Claude::with_state(child, stdin, l.name, moves.clone(), forward.clone())?;
    proc.gone = gone;
    proc.quick_tasks = TOOL_SETS[6..].iter().any(|(suffix, _)| prompt.ends_with(suffix));
    let mut status = Command::new(executable());
    if blocked.is_some() {
        // Do not report an auth source from project settings the member is
        // not using. Even without running a helper, `auth status` reads it.
        status.args(USER_SETTINGS);
    }
    place(&mut status, l);
    // without its answer the member's route is Unknown, as before it came
    let _ = ask_login(status, l.name, ix, tx, proc.ended.clone());
    let tx = tx.clone();
    let (name, mcp) = (l.name.to_owned(), l.hub.and_then(|h| h.mcp()).map(std::path::Path::to_owned));
    proc.mcp = mcp.clone().map(|dir| McpNotice { dir, ix, tx: tx.clone() });
    let parse = events_for(moves, forward, name, mcp, env, search::version_in(&prompt).is_some());
    match first {
        Some((first, before_write, folder)) => {
            proc.first = Some((first.message_id().to_owned(), before_write));
            let saved = move |first: &FirstTurn| matches!(sessions::first_delivery(&folder, first), Ok(FirstDelivery::Present));
            proc.listen(stdout, ix, tx, first.clone().observe(parse, saved))?;
        }
        None => proc.listen(stdout, ix, tx, parse)?,
    }
    proc.write(&json!({"type":"control_request", "request_id":SKILL_INVENTORY, "request":{"subtype":"initialize"}})).inspect_err(|_| proc.kill())?;
    Ok(Started { proc: Box::new(proc), prompt: Some(prompt), first_note_brief, resuming: l.session.is_some() })
}

#[cfg(test)]
thread_local! {
    pub(crate) static FAKE_EXECUTABLE: std::cell::OnceCell<PathBuf> = const { std::cell::OnceCell::new() };
}

fn executable() -> PathBuf {
    #[cfg(test)]
    if let Some(path) = FAKE_EXECUTABLE.with(|cell| cell.get().cloned()) {
        return path;
    }
    crate::platform::paths::claude()
}

// A child can close stdout immediately before its normal exit. Do not wait
// for a child that closed the stream but kept running past this grace.
const EXIT_GRACE: Duration = Duration::from_millis(250);

fn finish_output(child: &Mutex<Child>, gone: &AtomicBool, grace: Duration) -> bool {
    let deadline = Instant::now() + grace;
    loop {
        {
            let mut child = child.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if matches!(child.try_wait(), Ok(Some(_))) {
                gone.store(true, Ordering::Relaxed);
                return false;
            }
            if Instant::now() >= deadline {
                crate::platform::proc::kill_tree(&mut child);
                gone.store(true, Ordering::Relaxed);
                return true;
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// The events of member `name`'s process, its lines one by one. A Bash
/// call whose shell did not start for its command line's size: the person
/// hears it once a process, with `env`, its session's env files.
#[cfg(test)]
pub(crate) fn process_events(name: String, mcp: Option<std::path::PathBuf>, env: Option<std::path::PathBuf>) -> impl FnMut(Value) -> Vec<AgentEvent> {
    events_for(Arc::default(), Arc::default(), name, mcp, env, false)
}

#[cfg(test)]
pub(crate) fn process_search_events(name: String) -> impl FnMut(Value) -> Vec<AgentEvent> {
    events_for(Arc::default(), Arc::default(), name, None, None, true)
}

fn events_for(
    moves: Arc<move_lines::State>,
    forward: Arc<forward::State>,
    name: String,
    mcp: Option<std::path::PathBuf>,
    env: Option<std::path::PathBuf>,
    search_enabled: bool,
) -> impl FnMut(Value) -> Vec<AgentEvent> {
    let mut told = false;
    // the Bash calls with no result yet
    let mut bash: Vec<String> = Vec::new();
    let mut held = None;
    let mut partials = Partials::default();
    let mut descriptions = BTreeMap::new();
    // One assistant line per content block. Take the parsed IDs without
    // copying them. Keep the set's capacity between turns.
    let mut requests = HashSet::new();
    let mut tasks = tasks::Tasks::default();
    let mut search = search_enabled.then(search::Usage::default);
    move |m| {
        with_summary(&mut held, m, |mut m| {
            // a lookup costs: the line's type is read once for both
            let kind = m["type"].as_str();
            let first = match kind {
                Some("stream_event") => partials.read(&m),
                Some("control_request") => ask_call(&m),
                Some("control_response") if m["response"]["request_id"] == SKILL_INVENTORY => {
                    descriptions = m["response"]["response"]["commands"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|cmd| {
                            let name = cmd["name"].as_str()?;
                            let description = cmd["menuDescription"].as_str().or_else(|| cmd["description"].as_str()).unwrap_or_default();
                            Some((name.to_owned(), description.to_owned()))
                        })
                        .collect();
                    return Vec::new();
                }
                // initialize lists application commands as well. Only init identifies skills.
                Some("system") if m["subtype"] == "init" && m["parent_tool_use_id"].is_null() => m["skills"].as_array().map(|names| {
                    AgentEvent::Skills(
                        names
                            .iter()
                            .filter_map(Value::as_str)
                            .filter(|name| super::native::skills::valid_name(name))
                            .map(|name| (name.to_owned(), descriptions.get(name).cloned().unwrap_or_default()))
                            .collect(),
                    )
                }),
                _ => None,
            };
            let mut out = match kind {
                Some("result") if m["parent_tool_use_id"].is_null() => {
                    let measurement = if let Some(search) = &mut search {
                        if search.repeated(&m) {
                            return Vec::new();
                        }
                        Some((search.window(&m), search.take(&m)))
                    } else {
                        None
                    };
                    let count = requests.len() as u64;
                    requests.clear();
                    let mut out = events_with_requests(m, count);
                    if let Some((window, used)) = measurement
                        && let Some(AgentEvent::TurnEnd { window: w, .. }) = out.last_mut()
                    {
                        *w = window;
                        if let Some(used) = used {
                            out.insert(out.len() - 1, AgentEvent::SubAgentUsed(used));
                        }
                    }
                    out
                }
                Some("system") => {
                    let lost = tasks.read(&mut m);
                    if let Some(search) = &mut search {
                        search.system(&m);
                        search.lost |= !lost.is_empty();
                    }
                    let mut out = member_events(&moves, &forward, &name, mcp.as_deref(), m);
                    out.extend(lost);
                    out
                }
                _ => {
                    if kind == Some("assistant")
                        && m["parent_tool_use_id"].is_null()
                        && m["isReplay"] != true
                        && m["message"]["model"] != "<synthetic>"
                        && let Some(id) = m.get_mut("message").and_then(|message| message.get_mut("id"))
                    {
                        if let Value::String(id) = id
                            && !id.is_empty()
                        {
                            requests.insert(std::mem::take(id));
                        }
                        if let Some(search) = &mut search {
                            search.main_model(&m);
                        }
                    }
                    member_events(&moves, &forward, &name, mcp.as_deref(), m)
                }
            };
            // a piece's one event takes one event's room
            match first {
                Some(e) if out.is_empty() => out = vec![e],
                Some(e) => out.insert(0, e),
                None => {}
            }
            if told {
                return out;
            }
            let mut refused = false;
            for e in &out {
                match e {
                    AgentEvent::ToolUse { id, name, .. } if name == "Bash" => bash.push(id.clone()),
                    AgentEvent::ToolResult { id, is_error, text } => {
                        if let Some(i) = bash.iter().position(|b| b == id) {
                            bash.swap_remove(i);
                            refused |= session_env::too_long(*is_error, text);
                        }
                    }
                    // Background tasks have their own task IDs. These IDs only
                    // match command start failures reported during the turn.
                    AgentEvent::TurnEnd { .. } => bash.clear(),
                    _ => {}
                }
            }
            if refused {
                told = true;
                out.push(AgentEvent::Notice(session_env::not_started(&name, env.as_deref())));
            }
            out
        })
    }
}

/// The tool calls the model writes in the message streamed now, by their
/// block's index. Each one's card shows what is whole of its input.
#[derive(Default)]
struct Partials(Vec<(u64, String, String, PartialCall)>);

impl Partials {
    /// The preview stream line `m` gives, if any. A subagent's calls show
    /// in its sheet once whole, not here. Each piece of a call comes as a
    /// line: only the fields it needs are looked up.
    fn read(&mut self, m: &Value) -> Option<AgentEvent> {
        let event = &m["event"];
        let mine = || m["parent_tool_use_id"].is_null();
        match event["type"].as_str()? {
            "message_start" if mine() => {
                self.0.clear();
                None
            }
            "content_block_start" if event["content_block"]["type"] == "tool_use" && mine() => {
                let (block, index) = (&event["content_block"], event["index"].as_u64()?);
                let (id, tool) = (block["id"].as_str().filter(|id| !id.is_empty())?, block["name"].as_str()?);
                self.0.retain(|(i, ..)| *i != index);
                let mut call = PartialCall::new(tool);
                let event = call.preview(id, tool.into(), true);
                self.0.push((index, id.to_owned(), tool.to_owned(), call));
                Some(event)
            }
            "content_block_delta" => {
                let delta = &event["delta"];
                if delta["type"] != "input_json_delta" || self.0.is_empty() || !mine() {
                    return None;
                }
                let index = event["index"].as_u64();
                let (_, id, tool, call) = self.0.iter_mut().find(|(i, ..)| Some(*i) == index)?;
                if !call.feed(delta["partial_json"].as_str().unwrap_or_default()) {
                    return Some(AgentEvent::RequestState(RequestState::Progress));
                }
                Some(call.preview(id, tool.clone(), false))
            }
            "content_block_stop" if !self.0.is_empty() && mine() => {
                let index = event["index"].as_u64();
                self.0.retain(|(i, ..)| Some(*i) != index);
                None
            }
            _ => None,
        }
    }
}

/// The call a permission request `m`, a control request, is for, where
/// Claude Code names it.
fn ask_call(m: &Value) -> Option<AgentEvent> {
    let r = &m["request"];
    if r["subtype"] != "can_use_tool" {
        return None;
    }
    let call = r["tool_use_id"].as_str()?.to_owned();
    Some(AgentEvent::AskCall { request_id: m["request_id"].as_str()?.to_owned(), call })
}

/// Claude Code's synthetic message after a compaction: this preamble, then
/// `Summary:`, the summary, and last a pointer to the whole transcript.
const SUMMARY_PREAMBLE: &str = "This session is being continued from a previous conversation";
const SUMMARY_END: &str = "\n\nIf you need specific details from before compaction";

/// Line `m` through `parse`. A compaction's end waits for the next line,
/// which may be its summary: it goes out first, with the summary or none.
/// Nothing else waits. `Value::Null`: the output ended.
fn with_summary(held: &mut Option<(AgentEvent, Value)>, m: Value, parse: impl FnOnce(Value) -> Vec<AgentEvent>) -> Vec<AgentEvent> {
    let released = held.take().map(|(mut e, session)| {
        if let AgentEvent::Compacted { summary, .. } = &mut e {
            *summary = compact_summary(&m, &session);
        }
        e
    });
    if m.is_null() {
        return released.into_iter().collect();
    }
    let session = (m["type"] == "system" && m["subtype"] == "compact_boundary").then(|| m["session_id"].clone());
    let mut out = parse(m);
    if let Some(session) = session
        && let Some(i) = out.iter().position(|e| matches!(e, AgentEvent::Compacted { .. }))
    {
        *held = Some((out.remove(i), session));
    }
    if let Some(e) = released {
        out.insert(0, e);
    }
    out
}

/// The summary on line `m`, if it is the synthetic message of the main
/// conversation of `session` that follows its compaction.
fn compact_summary(m: &Value, session: &Value) -> Option<String> {
    let main = m["parent_tool_use_id"].is_null() && session.is_string() && m["session_id"] == *session;
    if m["type"] != "user" || m["isSynthetic"] != true || m["isReplay"] == true || !main {
        return None;
    }
    let (_, rest) = m["message"]["content"].as_str()?.strip_prefix(SUMMARY_PREAMBLE)?.split_once("\nSummary:\n")?;
    // the summary may quote the pointer an earlier compaction left
    let summary = rest.rfind(SUMMARY_END).map_or(rest, |i| &rest[..i]).trim();
    Some(summary.to_owned()).filter(|s| !s.is_empty())
}

/// A side question's process (/btw) on `l.session`: a fork of it that is
/// not kept, one turn, no tool (dontAsk with nothing allowed).
fn btw(l: &Launch, side: super::SideQuestion) -> io::Result<super::SideRun> {
    let prompt = super::side_prompt(&side);
    let session = side.session;
    // its collab server answers as the member but joins nothing: the
    // member's slot, tasks and reviews stay as they are
    let (mut cmd, ..) = command(l, "--btw")?;
    cmd.args(["-p", "--output-format", "json", "--resume", session, "--fork-session", "--no-session-persistence", "--max-turns", "1"])
        .args(["--permission-mode", "dontAsk"])
        .arg(prompt);
    Ok(super::SideRun::Command(cmd, side_answer))
}

/// The person's recap as member `l`: one `claude -p` request, its usage
/// kept under `store::RECAP` with its route (`api`, as the member pays).
/// A refused login is PermissionDenied, so no recap goes on its own after
/// it.
fn recap(l: &Launch, records: &str, api: Option<bool>) -> io::Result<super::SideRun> {
    Ok(recap_run(recap_command(l, super::RECAP_PROMPT, records), l.paths.dsn.clone(), api))
}

/// `cmd`, the recap's request, run: its usage kept in the database `dsn`,
/// an empty answer's too.
fn recap_run(mut cmd: Command, dsn: String, api: Option<bool>) -> super::SideRun {
    super::SideRun::Exchange(Box::new(move |cancelled| {
        let (out, _) = crate::platform::proc::run_command(cmd.stderr(std::process::Stdio::null()), cancelled)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::Interrupted, "the recap was stopped"))?;
        let (answer, spent) = recap_answer(&out);
        if let Some((cost, used)) = spent {
            let kept =
                stoolap::Database::open(&dsn).and_then(crate::store::Session::new).and_then(|s| s.add_recap(cost, used, api, super::Kind::Claude.provider()));
            if let Err(e) = kept {
                crate::log!("collab: the recap's usage was not kept: {e}");
            }
        }
        match answer {
            Ok(text) => Ok(super::SideAnswer::Text { text, cost: spent.map(|s| s.0), cached: spent.map_or(0, |s| s.1[2]), limits: Vec::new() }),
            Err(true) => Err(io::Error::new(io::ErrorKind::PermissionDenied, "Claude Code refused the login")),
            Err(false) => Err(io::Error::other("Claude Code gave no recap")),
        }
    }))
}

/// The recap's one request as member `l` (`claude -p`): `system` its
/// instructions in place of Claude Code's, `records` the message. No tool,
/// MCP server, settings file or kept session, at the member's model and the
/// lowest effort. It runs in the temporary folder, not the member's: the
/// request names its folder, and nothing of the repository goes with it.
/// It is not tried again: Claude Code 2.1.345 tries a 401 again eleven
/// times in 186 s, past the recap's wait; with no retry it answers in 1 s.
fn recap_command(l: &Launch, system: &str, records: &str) -> Command {
    let mut cmd = Command::new(crate::platform::paths::claude());
    cmd.args(["-p", "--output-format", "json", "--tools", "", "--no-session-persistence", "--setting-sources", ""]).args([
        "--strict-mcp-config",
        "--max-turns",
        "1",
        "--effort",
        "low",
        "--permission-mode",
        "dontAsk",
    ]);
    if let Some(m) = l.model {
        cmd.args(["--model", m]);
    }
    cmd.arg("--system-prompt").arg(system).arg(records);
    cmd.current_dir(std::env::temp_dir());
    own_env(&mut cmd, l.paths, l.name);
    cmd.env("CLAUDE_CODE_MAX_RETRIES", "0");
    cmd
}

/// A request's cost and usage (requests, input, cached, output).
type Spent = (f64, [u64; 4]);

/// What a recap's request gave: its text, else whether the login was
/// refused: a 401 or 403, or Claude Code 2.1.345's "Not logged in" with no
/// status. And its cost and usage (requests, input, cached, output) when
/// it used any, with or without a text.
fn recap_answer(out: &[u8]) -> (Result<String, bool>, Option<Spent>) {
    let Some(r) = btw_result(out) else { return (Err(false), None) };
    let refused = || matches!(r["api_error_status"].as_u64(), Some(401 | 403)) || r["result"].as_str().is_some_and(|t| t.starts_with("Not logged in"));
    let text = r["result"].as_str().filter(|t| r["is_error"] != true && !t.trim().is_empty()).map(str::to_owned).ok_or_else(refused);
    let u = &r["usage"];
    let n = |k: &str| u[k].as_u64().unwrap_or_default();
    let input = n("input_tokens") + n("cache_creation_input_tokens") + n("cache_read_input_tokens");
    let (cost, used) = (r["total_cost_usd"].as_f64().unwrap_or_default(), [1, input, n("cache_read_input_tokens"), n("output_tokens")]);
    (text, (cost > 0.0 || used[1..].iter().any(|&v| v > 0)).then_some((cost, used)))
}

/// How a process goes on with `session`: whole, or (/rewind) a copy of it
/// that ends at reply `at`, so the session stays as it was.
pub(crate) fn resume_args(session: &str, at: Option<&str>) -> Vec<String> {
    let mut args = vec!["--resume".to_owned(), session.to_owned()];
    if let Some(u) = at {
        args.extend(["--resume-session-at".to_owned(), u.to_owned(), "--fork-session".to_owned()]);
    }
    args
}

/// The models with a fast mode in Claude Code, for a refusal before a turn:
/// https://code.claude.com/docs/en/fast-mode, read December 23, 2026.
/// Claude Code takes the setting on any other and answers at the standard
/// speed, so a turn's own `fast_mode_state` has the last word.
const FAST_MODELS: [&str; 3] = ["claude-fable-5-2", "claude-opus-5-5", "claude-opus-5"];

/// `Features::speed`.
fn speed(model: &str, speed: super::Speed, api: bool, context: u64) -> Result<String, super::NoSpeed> {
    if speed == super::Speed::Ultrafast {
        return Err(super::NoSpeed::No("Claude Code has no ultrafast mode. Use /fast.".into()));
    }
    // a window's or a dated name of the model: "[1m]", "-20261001"
    let same =
        |rest: &str| rest.is_empty() || rest.starts_with('[') || rest.strip_prefix('-').is_some_and(|d| d.len() == 8 && d.bytes().all(|b| b.is_ascii_digit()));
    if !FAST_MODELS.iter().any(|known| model.strip_prefix(known).is_some_and(same)) {
        return Err(super::NoSpeed::No(format!("{model} has no fast mode in Claude Code. Switch to fable with /model first.")));
    }
    let mut cost =
        if api { "fast turns are billed at the fast price" } else { "on a Claude plan, fast turns are billed to usage credits, not the plan" }.to_owned();
    // cut as the member's card cuts it, so both say one number
    let _ = match context {
        0 => write!(cost, ", and any context it has is written to the cache again at the fast price"),
        1..1000 => write!(cost, ", and about {context} tokens of context are written to the cache again at the fast price"),
        _ => write!(cost, ", and about {}K tokens of context are written to the cache again at the fast price", context / 1000),
    };
    Ok(cost)
}

/// The first version of each model family that keeps the prompt cache when
/// the effort changes in a conversation:
/// https://platform.claude.com/docs/en/build-with-claude/effort-per-message,
/// read December 23, 2026.
const EFFORT_KEEPS_CACHE: [(&str, (u32, u32)); 4] = [("fable", (5, 1)), ("opus", (5, 5)), ("sonnet", (5, 5)), ("haiku", (5, 5))];

/// `Features::effort_change`: by the family and the version in the name
/// ("claude-opus-5-6[1m]"). A name with no version it knows does not.
fn effort_keeps_cache(model: &str) -> bool {
    let mut parts = model.split('[').next().unwrap_or_default().split('-');
    let (Some("claude"), Some(family)) = (parts.next(), parts.next()) else { return false };
    // a date is no version: "claude-opus-5-20250101"
    let mut number = || parts.next().filter(|p| p.len() <= 2).and_then(|p| p.parse().ok());
    let Some(major) = number() else { return false };
    let version = (major, number().unwrap_or(0));
    EFFORT_KEEPS_CACHE.iter().any(|&(f, from)| f == family && version >= from)
}

/// Why a turn did not run in fast mode, as its record `m` says; none: it
/// did. `fast_mode_disabled_reason` comes with some of them.
fn not_fast(m: &Value) -> Option<String> {
    let state = m["fast_mode_state"].as_str().unwrap_or("not reported");
    (state != "on").then(|| m["fast_mode_disabled_reason"].as_str().unwrap_or(state).to_owned())
}

pub(super) const FEATURES: super::Features = super::Features {
    prefix: "anthropic/",
    icon: "provider:anthropic",
    models: &["opus", "sonnet", "haiku", "fable"],
    listed: None,
    versions: &[("opus", "claude-opus-5-6"), ("sonnet", "claude-sonnet-5-6"), ("haiku", "claude-haiku-5-5"), ("fable", "claude-fable-5-2")],
    bare_aliases: true,
    diff_by_command: false,
    auto_compact: true,
    plan_price: None,
    plan_mode_tool: false,
    context: true,
    context_total_only: None,
    rewind: true,
    jobs: true,
    steer_jobs: true,
    suggestions: true,
    side_chat: Some(&super::SideChat { prepare: btw }),
    recap: Some(recap),
    records_requests: false,
    idle_compaction: true,
    plan_marker: None,
    mode: None,
    bare_model: false,
    prompt_attested: true,
    stop_ends_start: false,
    trust_blocks_start: false,
    lost_session: Some("No conversation found"),
    mcp_news: super::McpNews::OnInit,
    move_lines_asks: true,
    always_allow: true,
    billing: super::Billing::Login,
    turn_tokens: false,
    turns_usage: false,
    efforts: None,
    default_effort: None,
    speed: Some(speed),
    effort_change: Some(|model, _| if effort_keeps_cache(model) { super::EffortChange::KeepsCache } else { super::EffortChange::LosesCache }),
    catalog_ids: false,
};

pub fn btw_result(out: &[u8]) -> Option<Value> {
    match serde_json::from_slice(out).ok()? {
        Value::Array(events) => events.into_iter().rfind(|e| e["type"] == "result"),
        r => Some(r),
    }
}

pub(crate) fn side_answer(out: &[u8]) -> Option<super::SideAnswer> {
    let mut r = btw_result(out)?;
    Some(match r.get_mut("result").map(Value::take).unwrap_or_default() {
        Value::String(text) if r["is_error"] != true && !text.trim().is_empty() => super::SideAnswer::Text {
            text,
            cost: Some(r["total_cost_usd"].as_f64().unwrap_or_default()),
            cached: r["usage"]["cache_read_input_tokens"].as_u64().unwrap_or_default(),
            limits: Vec::new(),
        },
        _ => super::SideAnswer::Empty(r["subtype"].as_str().unwrap_or("no answer").into()),
    })
}

/// The /compact collab sends, with what its summary keeps: what is lost is
/// read again after it, at a cost. An earlier user message stays out: the
/// group's messages table keeps it, and a summary that repeats each one
/// grows at each compaction.
const COMPACT: &str = "/compact List the tasks you own or review with their IDs, titles, and states. \
Name your branch and its unmerged work. List review findings that are not fixed. \
Give each group decision, each standing decision and each limit that the user set one line with its message ID. \
List the files and line ranges you worked on. List the scratch directories and result or measurement files you created and still need. \
Give each absolute path with one line on what it holds. List the questions that you asked and that have no answer, by message ID. \
Drop tool output you already used. \
In the user messages section, list only the messages that came after the previous summary, if there is one. \
Collab's messages table keeps each earlier message, and read with before shows it. \
Do not copy a message from collab: name only what it asked of you.";

/// Local approval notices for a Claude Code process.
struct McpNotice {
    dir: std::path::PathBuf,
    ix: usize,
    tx: Sender<(usize, AgentEvent)>,
}

/// A Claude Code member's running process.
pub struct Claude {
    child: Arc<Mutex<Child>>,
    /// Closed first as it is killed.
    stdin: Option<Arc<Writer>>,
    /// The member's name: its Move Lines answers are kept as its own.
    name: String,
    quick_tasks: bool,
    first: Option<(String, BeforeFirstWrite)>,
    moves: Arc<move_lines::State>,
    forward: Arc<forward::State>,
    /// Set as the process is stopped, killed or dropped: its login check
    /// ends, and an answer of it still queued changes nothing.
    ended: Arc<AtomicBool>,
    /// Set as it is killed or dropped: a /stop's late kill leaves its pid.
    gone: Arc<AtomicBool>,
    stop: Arc<Mutex<StopTurn>>,
    /// How long a /stop waits for the turn to finish.
    grace: Duration,
    /// Local approval notices, never provider permissions.
    mcp: Option<McpNotice>,
}

const STOP_GRACE: Duration = Duration::from_secs(10);

#[derive(Default)]
struct StopTurn {
    generation: u64,
    active: bool,
    waiter: Option<Sender<StopSignal>>,
    forced: Option<String>,
    steer: steer::State,
}

enum StopSignal {
    Ended,
    WriteFailed,
}

impl StopTurn {
    fn end(&mut self) {
        self.active = false;
        if let Some(waiter) = self.waiter.take() {
            let _ = waiter.send(StopSignal::Ended);
        }
    }

    fn waits_for(&self, generation: u64) -> bool {
        self.generation == generation && self.waiter.is_some()
    }
}

fn force_stop(child: &Mutex<Child>, gone: &AtomicBool, stop: &Mutex<StopTurn>, generation: u64, reason: &str) {
    let mut child = child.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut stop = stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if !stop.waits_for(generation) || gone.load(Ordering::Relaxed) || matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    stop.forced = Some(super::output_error(reason));
    stop.end();
    drop(stop);
    // The stdout reader reaps the child and reports the notice before Exited.
    crate::platform::proc::kill_tree_of(child.id());
    let _ = child.kill();
}

/// What follows a line's write, told whether it was written.
type After = Box<dyn FnOnce(bool) + Send>;
/// Store the write attempt and prefix the ordinary wake with the task record.
pub type BeforeFirstWrite = Box<dyn FnOnce(&str) -> io::Result<String> + Send>;
type Line = (Vec<u8>, Option<After>, Option<crate::runtime::hub::QuestionWake>);

/// Claude Code's stdin, written on a thread of its own and in order: a
/// process that reads no more input holds no screen.
struct Writer {
    lines: Sender<Line>,
    /// A write failed: the process reads no more, and no later line goes.
    broken: Arc<AtomicBool>,
}

impl Writer {
    fn new(mut stdin: ChildStdin) -> io::Result<Writer> {
        let (lines, queued) = std::sync::mpsc::channel::<Line>();
        let broken = Arc::new(AtomicBool::new(false));
        let failed = broken.clone();
        spawn_io("claude stdin".into(), move || {
            for (line, after, wake) in queued {
                let wrote = !failed.load(Ordering::Relaxed) && {
                    let mut write = || stdin.write_all(&line).and_then(|()| stdin.flush());
                    match &wake {
                        Some(wake) => wake.write_local(write),
                        None => write(),
                    }
                    .is_ok()
                };
                if !wrote && wake.is_some() {
                    // The UI is waiting for a turn; EOF lets it end a wake
                    // that never reached the program.
                    failed.store(true, Ordering::Relaxed);
                    break;
                }
                failed.fetch_or(!wrote, Ordering::Relaxed);
                if let Some(after) = after {
                    after(wrote);
                }
            }
        })?;
        Ok(Writer { lines, broken })
    }

    fn queue(&self, msg: &Value, after: Option<After>, wake: Option<crate::runtime::hub::QuestionWake>) -> io::Result<()> {
        if self.broken.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "Claude Code reads no more input"));
        }
        let mut line = serde_json::to_vec(msg)?;
        line.push(b'\n');
        self.lines.send((line, after, wake)).map_err(|_| io::Error::other("not running"))
    }
}

#[cfg(test)]
thread_local! {
    static FAIL_IO_SPAWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn spawn_io(name: String, work: impl FnOnce() + Send + 'static) -> io::Result<()> {
    #[cfg(test)]
    if FAIL_IO_SPAWN.take() {
        return Err(io::Error::other("fake thread creation error"));
    }
    crate::platform::log::spawn(thread::Builder::new().name(name), work).map(drop)
}

impl Claude {
    pub fn new(child: Child, stdin: ChildStdin, name: &str) -> io::Result<Claude> {
        Self::with_state(child, stdin, name, Arc::default(), Arc::default())
    }

    pub(crate) fn with_state(
        mut child: Child,
        stdin: ChildStdin,
        name: &str,
        moves: Arc<move_lines::State>,
        forward: Arc<forward::State>,
    ) -> io::Result<Claude> {
        let writer = Writer::new(stdin).inspect_err(|_| crate::platform::proc::kill_tree(&mut child))?;
        Ok(Claude {
            child: Arc::new(Mutex::new(child)),
            stdin: Some(Arc::new(writer)),
            name: name.to_owned(),
            quick_tasks: false,
            moves,
            forward,
            ended: Arc::default(),
            gone: Arc::default(),
            stop: Arc::default(),
            grace: STOP_GRACE,
            mcp: None,
            first: None,
        })
    }

    fn listen(
        &mut self,
        stdout: impl io::Read + Send + 'static,
        ix: usize,
        tx: Sender<(usize, AgentEvent)>,
        mut parse: impl FnMut(Value) -> Vec<AgentEvent> + Send + 'static,
    ) -> io::Result<()> {
        let (child, ended, gone, stop) = (self.child.clone(), self.ended.clone(), self.gone.clone(), self.stop.clone());
        let writer = self.stdin.as_ref().map(Arc::downgrade);
        spawn_io(format!("read-{}", self.name), move || {
            // Cancel before the UI can send the next turn.
            let turn_ended = || {
                let mut stop = stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                stop.end();
                if stop.steer.continues() {
                    stop.generation += 1;
                    stop.active = true;
                }
            };
            let result = read(
                stdout,
                ix,
                tx.clone(),
                |m| {
                    let kind = m.get("type").and_then(Value::as_str);
                    let tools = matches!(kind, Some("assistant" | "user"));
                    let lifecycle = match kind {
                        Some("system") => matches!(m.get("subtype").and_then(Value::as_str), Some("init" | "task_started" | "background_tasks_changed")),
                        Some("user") => m.get("isReplay").and_then(Value::as_bool) == Some(true),
                        Some("command_lifecycle" | "control_request" | "control_cancel_request" | "control_response" | "result") => true,
                        _ => false,
                    };
                    let mut events = Vec::new();
                    let mut stop_again = false;
                    if lifecycle {
                        if kind == Some("result") && nothing_ran(&m) {
                            return Vec::new();
                        }
                        let mut stop = stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        let change = stop.steer.observe(&m);
                        for line in change.writes {
                            if let Some(writer) = writer.as_ref().and_then(std::sync::Weak::upgrade)
                                && let Err(e) = writer.queue(&line, None, None)
                            {
                                events.push(AgentEvent::Notice(format!("Claude Code could not receive Steer: {e}")));
                            }
                        }
                        events.extend(change.taken.into_iter().map(AgentEvent::SteerTaken));
                        events.extend(change.cancelled.into_iter().map(AgentEvent::SteerCancelled));
                        stop_again = change.stop_again;
                        if change.refused {
                            events.push(AgentEvent::SteerRefused(stop.generation));
                        }
                        if change.drained && kind != Some("result") {
                            stop.end();
                            events.push(AgentEvent::SteerDrained);
                        }
                        if kind == Some("result") && stop.steer.continues() {
                            events.push(AgentEvent::SteerContinues);
                        }
                    }
                    let parsed = parse(m);
                    if tools {
                        for event in &parsed {
                            match event {
                                AgentEvent::ToolUse { id, name, input }
                                    if name == "Bash" && input.get("run_in_background").and_then(Value::as_bool) != Some(true) =>
                                {
                                    stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner).steer.bash_started(id);
                                }
                                AgentEvent::ToolResult { id, .. } => {
                                    stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner).steer.bash_finished(id);
                                }
                                _ => {}
                            }
                        }
                    }
                    if events.is_empty() {
                        events = parsed;
                    } else {
                        events.extend(parsed);
                    }
                    if stop_again {
                        events.push(AgentEvent::SteerStopAgain);
                    }
                    events
                },
                turn_ended,
            );
            stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner).end();
            ended.store(true, Ordering::Relaxed);
            let forced = finish_output(&child, &gone, if result.is_ok() { EXIT_GRACE } else { Duration::ZERO });
            let failure = stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner).forced.take();
            let notice = failure
                .or_else(|| result.err().map(super::output_error))
                .or_else(|| forced.then(|| super::output_error("Claude Code closed its output without exiting.")));
            if let Some(notice) = notice {
                let _ = tx.send((ix, AgentEvent::Notice(notice)));
            }
            let _ = tx.send((ix, AgentEvent::Exited));
        })
        .inspect_err(|_| self.kill())
    }

    fn write(&self, msg: &Value) -> io::Result<()> {
        self.queue(msg, None)
    }

    fn send_user(&mut self, text: &str, wake: Option<crate::runtime::hub::QuestionWake>) -> io::Result<()> {
        let send = |this: &Self, line| {
            let mut stop = this.stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if stop.forced.is_some() || this.gone.load(Ordering::Relaxed) {
                return Err(io::Error::other("not running"));
            }
            this.queue_line(&line, None, wake)?;
            stop.end();
            stop.generation += 1;
            stop.active = true;
            Ok(())
        };
        if let Some((uuid, before_write)) = self.first.take() {
            // Once the app enters `writing`, even a failed queue cannot
            // make the record safe to send again as an ordinary wake.
            let text = if self.gone.load(Ordering::Relaxed) { Err(io::Error::other("not running")) } else { before_write(text) };
            return text
                .and_then(|text| {
                    let mut line = user(&text);
                    line["uuid"] = json!(uuid);
                    send(self, line)
                })
                .inspect_err(|_| self.kill());
        }
        send(self, user(text))
    }

    /// Queues `msg`; `after` runs once its write ends. Err when the process
    /// is killed or a write before failed.
    fn queue(&self, msg: &Value, after: Option<After>) -> io::Result<()> {
        self.queue_line(msg, after, None)
    }

    fn queue_line(&self, msg: &Value, after: Option<After>, wake: Option<crate::runtime::hub::QuestionWake>) -> io::Result<()> {
        let Some(stdin) = &self.stdin else { return Err(io::Error::other("not running")) };
        stdin.queue(msg, after, wake)
    }

    fn interrupt_turn(&mut self, steer_fallback: Option<u64>) -> io::Result<bool> {
        if self.stdin.is_none() {
            return Err(io::Error::other("not running"));
        }
        let mut stop = self.stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if steer_fallback.is_some_and(|generation| generation != stop.generation || !stop.steer.fallback_pending()) {
            return Ok(false);
        }
        let cancel_queued = steer_fallback.is_none() && stop.steer.stop();
        self.ended.store(true, Ordering::Relaxed);
        crate::runtime::grant::revoke(&self.moves, &self.forward, &self.name);
        if !stop.active || stop.waiter.is_some() {
            return Ok(false);
        }
        let deadline = Instant::now() + self.grace;
        let generation = stop.generation;
        let (signal, wait) = std::sync::mpsc::channel();
        let (child, gone, state) = (self.child.clone(), self.gone.clone(), self.stop.clone());
        thread::Builder::new().name("claude stop".into()).spawn(move || {
            use std::sync::mpsc::RecvTimeoutError;
            match wait.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(StopSignal::Ended) | Err(RecvTimeoutError::Disconnected) => {}
                Ok(StopSignal::WriteFailed) => force_stop(&child, &gone, &state, generation, "Claude Code could not receive /stop."),
                Err(RecvTimeoutError::Timeout) => {
                    let reason = format!("Claude Code did not stop within {} s of /stop.", STOP_GRACE.as_secs());
                    force_stop(&child, &gone, &state, generation, &reason);
                }
            }
        })?;
        stop.waiter = Some(signal.clone());
        let failed = signal.clone();
        let mut request = interrupt();
        if let Some(generation) = steer_fallback {
            stop.steer.fallback_sent(generation);
            request["request_id"] = json!(format!("{}{generation}", steer::STOP));
        } else if cancel_queued {
            request["request"]["cancel_queued"] = json!(true);
        }
        if self
            .queue(
                &request,
                Some(Box::new(move |wrote| {
                    if !wrote {
                        let _ = failed.send(StopSignal::WriteFailed);
                    }
                })),
            )
            .is_err()
        {
            let _ = signal.send(StopSignal::WriteFailed);
        }
        Ok(true)
    }
}

/// A process replaced without kill (it ended by itself) ends its check too.
impl Drop for Claude {
    fn drop(&mut self) {
        self.ended.store(true, Ordering::Relaxed);
        self.gone.store(true, Ordering::Relaxed);
        self.stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner).end();
    }
}

/// A user message: the group's, the person's, or a command of Claude
/// Code's alone in it (/compact, /context).
pub(crate) fn user(text: &str) -> Value {
    json!({"type": "user", "message": {"role": "user", "content": text}})
}

/// Claude Code's request to switch a running process to `model`; none:
/// its own default.
pub(crate) fn set_model(model: Option<&str>) -> Value {
    json!({"type": "control_request", "request_id": "model", "request": {"subtype": "set_model", "model": model.unwrap_or("default")}})
}

/// Claude Code's request to set a running process's effort; none: its own
/// default.
pub(crate) fn set_effort(effort: Option<&str>) -> Value {
    json!({"type": "control_request", "request_id": "effort", "request": {"subtype": "apply_flag_settings", "settings": {"effortLevel": effort}}})
}

/// Claude Code's request to turn a running process's fast mode on or off,
/// from its next request.
pub(crate) fn set_speed(speed: Option<super::Speed>) -> Value {
    let fast = speed == Some(super::Speed::Fast);
    json!({"type": "control_request", "request_id": "speed", "request": {"subtype": "apply_flag_settings", "settings": {"fastMode": fast}}})
}

/// Claude Code's request to stop the background task `id`.
pub(crate) fn stop_task(id: &str) -> Value {
    json!({"type": "control_request", "request_id": "stop_task", "request": {"subtype": "stop_task", "task_id": id}})
}

fn interrupt() -> Value {
    json!({"type": "control_request", "request_id": "stop", "request": {"subtype": "interrupt"}})
}

fn set_mode(mode: &str) -> Value {
    json!({"type": "control_request", "request_id": "mode", "request": {"subtype": "set_permission_mode", "mode": mode}})
}

/// The answer to a permission request: `always` also applies Claude Code's
/// suggested rules for the rest of the session.
fn answer(request_id: &str, answer: &Answer) -> Value {
    let response = match answer {
        Answer::Allow { input, suggestions, always } => {
            let mut r = json!({"behavior": "allow", "updatedInput": input});
            if *always && suggestions.as_array().is_some_and(|s| !s.is_empty()) {
                r["updatedPermissions"] = (*suggestions).clone();
            }
            r
        }
        Answer::Deny(message) => json!({"behavior": "deny", "message": message}),
    };
    json!({"type": "control_response", "response": {"subtype": "success", "request_id": request_id, "response": response}})
}

/// A line of member `name`'s stream-json, read: a permission request for
/// a person's MCP tool that collab's server lists is pinned for its card
/// (runtime::forward), with the MCP servers' settings in `mcp`; one
/// that cannot be pinned, or has no call id, is refused. A Move Lines
/// request's answer is kept for that one call, which the server checks;
/// a request withdrawn allows nothing.
pub(crate) fn member_events(moves: &move_lines::State, forward: &forward::State, name: &str, mcp: Option<&std::path::Path>, m: Value) -> Vec<AgentEvent> {
    let request_id = m["request_id"].as_str().unwrap_or_default().to_owned();
    if m["type"] == "control_cancel_request" {
        crate::runtime::grant::unask(moves, forward, name, &request_id);
    }
    let r = &m["request"];
    let (Some("control_request"), Some("can_use_tool"), Some(tool)) = (m["type"].as_str(), r["subtype"].as_str(), r["tool_name"].as_str()) else {
        return events(m);
    };
    if tool == "AskUserQuestion" {
        return vec![AgentEvent::Refused { request_id, why: crate::mcp::ASK_FALLBACK.into() }];
    }
    let Some(call) = r["tool_use_id"].as_str() else {
        if crate::mcp::is_forwarded(tool) {
            return vec![AgentEvent::Refused { request_id, why: format!("{tool} refused: collab could not pin this call.") }];
        }
        return events(m);
    };
    // as `events` reads it: a rule's ask of the person is not Move Lines'
    let rule = r["decision_reason_type"] == "hook" && r["decision_reason"].as_str().is_some_and(|w| w.starts_with(crate::rules::RULE_ASK));
    if tool == "mcp__collab__move_lines" && !rule {
        let mode = r["decision_reason"].as_str().and_then(|w| w.strip_prefix(crate::rules::MOVE_ASK));
        moves.asked(name, &request_id, call, mode);
    }
    // Claude Code 2.1.346's plan mode asks of collab's own tools, its
    // --allowedTools aside: the screen may answer it with no card
    if r["decision_reason_type"] == "mode" && tool.starts_with("mcp__collab__") && tool != "mcp__collab__move_lines" && !crate::mcp::is_forwarded(tool) {
        return events(m).into_iter().map(|e| if matches!(e, AgentEvent::Ask { .. }) { AgentEvent::ModeAsk(Box::new(e)) } else { e }).collect();
    }
    if !crate::mcp::is_forwarded(tool) {
        return events(m);
    }
    let (tool, input) = (tool.to_owned(), r["input"].clone());
    vec![match forward::asked(forward, name, mcp, &request_id, call, &tool, &input) {
        Ok((server, target, name)) => AgentEvent::McpAsk { request_id, tool, input, server, target, name, warning: false },
        Err(why) => AgentEvent::Refused { request_id, why: format!("{tool} refused: {why}.") },
    }]
}

/// What collab does with member `name`'s pinned ask `request_id` of a
/// person's MCP tool `tool` with `input`, before a card: refused while
/// `blocked`; a card that shows the warning of an unknown result; or
/// once under its saved approval. The store read ends before the saved
/// approval takes the grants lock.
pub(crate) fn mcp_ask(hub: &Hub, name: &str, request_id: &str, tool: &str, input: &Value, blocked: impl FnOnce() -> bool) -> McpAsk {
    if blocked() {
        return McpAsk::Refuse("A personal MCP tool cannot run here.".into());
    }
    let session = crate::store::mcp_calls(name);
    match hub.read(|s| s.mcp_warning(&session, tool)) {
        Ok(Some(call)) => McpAsk::Card(Some(call)),
        Ok(None) if forward::use_saved(&hub.personal_mcp, name, request_id, input) => McpAsk::Saved,
        Ok(None) => McpAsk::Card(None),
        Err(e) => McpAsk::Refuse(format!("Collab cannot read its calls: {e}")),
    }
}

/// What a member's process tells for the recorded output in `file`, a
/// fixture's name.
#[cfg(all(test, unix))]
pub(crate) fn recorded(file: &str) -> Vec<AgentEvent> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(file);
    let mut child = Command::new("cat").arg(path).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let (stdin, stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    let mut claude = Claude::new(child, stdin, "recorded").unwrap();
    claude.listen(stdout, 0, tx, events).unwrap();
    let mut told = Vec::new();
    loop {
        match rx.recv_timeout(Duration::from_secs(5)).unwrap().1 {
            AgentEvent::Exited => return told,
            e => told.push(e),
        }
    }
}

/// Whether result `m` ends no turn: a resumed Claude Code says so of a
/// background command its last process left, before it reads the message
/// collab started it with. That message's turn has its own result.
fn nothing_ran(m: &Value) -> bool {
    m["origin"]["kind"] == "task-notification" && m["num_turns"] == 0 && m["is_error"] != true
}

/// A line of Claude Code's stream-json, read.
pub(crate) fn events(m: Value) -> Vec<AgentEvent> {
    events_with_requests(m, 0)
}

fn events_with_requests(m: Value, requests: u64) -> Vec<AgentEvent> {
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
            // what a command of Claude Code's own printed, not the model's
            // words; the heading tells /context's in a version without the field
            let command = |t: &str| m["message"]["model"] == "<synthetic>" && (m["local_command_source"].is_string() || t.starts_with(CONTEXT_HEADING));
            for b in m["message"]["content"].as_array().into_iter().flatten() {
                match b["type"].as_str() {
                    Some("text") if !s(&b["text"]).trim().is_empty() && !api_error(&s(&b["text"])) => {
                        let text = s(&b["text"]);
                        out.push(if command(&text) { AgentEvent::CommandReply(text) } else { AgentEvent::Text(text) });
                    }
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
        Some("stream_event") => {
            let event = &m["event"];
            let delta = &event["delta"];
            match delta["type"].as_str() {
                Some("text_delta") => out.push(AgentEvent::Delta(s(&delta["text"]))),
                Some("thinking_delta") => out.push(AgentEvent::Preview(Preview::ThoughtDelta(s(&delta["thinking"])))),
                _ if event["type"] == "message_start" => out.push(AgentEvent::Preview(Preview::Reset)),
                _ => {}
            }
        }
        Some("user") if m["isReplay"] != true => {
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
        // the hook asks the person of an edit of a file of theirs
        // (rules::RULE_ASK): Claude Code 2.1.340 sends its reason on
        Some("control_request")
            if m["request"]["subtype"] == "can_use_tool"
                && m["request"]["decision_reason_type"] == "hook"
                && m["request"]["decision_reason"].as_str().is_some_and(|r| r.starts_with(crate::rules::RULE_ASK)) =>
        {
            let r = &m["request"];
            out.push(AgentEvent::RuleAsk {
                request_id: s(&m["request_id"]),
                tool: s(&r["tool_name"]),
                input: r["input"].clone(),
                rule: r["decision_reason"].as_str().unwrap_or_default().trim_start_matches(crate::rules::RULE_ASK).to_owned(),
            });
        }
        Some("control_request") if m["request"]["subtype"] == "can_use_tool" => {
            let r = &m["request"];
            out.push(AgentEvent::Ask {
                request_id: s(&m["request_id"]),
                tool: s(&r["tool_name"]),
                input: r["input"].clone(),
                suggestions: with_rule(r["permission_suggestions"].clone(), &s(&r["tool_name"]), &r["input"]),
                why: match (r["decision_reason_type"].as_str(), r["decision_reason"].as_str()) {
                    (Some(t), Some(w)) => format!("{t}: {w}"),
                    (t, w) => t.or(w).unwrap_or_default().to_owned(),
                },
            });
        }
        Some("system") if m["subtype"] == "init" && m["session_id"].is_string() => {
            out.push(AgentEvent::Session(s(&m["session_id"])));
            out.push(AgentEvent::Init(Init {
                model: s(&m["model"]),
                version: s(&m["claude_code_version"]),
                mode: s(&m["permissionMode"]),
                servers: m["mcp_servers"].as_array().into_iter().flatten().map(|v| (s(&v["name"]), s(&v["status"]))).collect(),
                key_source: s(&m["apiKeySource"]),
                not_fast: not_fast(&m),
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
            summary: None,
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
        Some("result") => {
            // `usage` covers this turn's main responses. `modelUsage` and cost
            // also include subagents. `num_turns` is not a response count.
            let u = &m["usage"];
            let n = |k: &str| u[k].as_u64().unwrap_or(0);
            let (cached, wrote) = (n("cache_read_input_tokens"), n("cache_creation_input_tokens"));
            let used = [if u.is_object() { requests } else { 0 }, n("input_tokens") + cached + wrote, cached, n("output_tokens")];
            if used != [0; 4] {
                out.push(AgentEvent::Used(used));
            }
            if let Some(status) = m["api_error_status"].as_u64().and_then(|s| u16::try_from(s).ok()).filter(|_| m["is_error"] == true) {
                out.push(AgentEvent::FailStatus(status));
            }
            // the speed can change within the turn; one that says no state
            // said it in its init
            if m["fast_mode_state"].is_string()
                && let Some(why) = not_fast(&m)
            {
                out.push(AgentEvent::NotFast(why));
            }
            out.push(AgentEvent::TurnEnd {
                is_error: m["is_error"] == true,
                cost: m["total_cost_usd"].as_f64(),
                retry: TurnRetry::ProviderText,
                window: m["modelUsage"].as_object().into_iter().flatten().filter_map(|(_, u)| u["contextWindow"].as_u64()).max().unwrap_or(0),
                error: match m["is_error"] == true {
                    true => api_error(s(&m["result"]).lines().find(|l| !l.trim().is_empty()).unwrap_or_default().trim()),
                    false => String::new(),
                },
            });
        }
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

impl Harness for Claude {
    fn quick_tasks(&self) -> bool {
        self.quick_tasks
    }

    fn task_first_pending(&self) -> bool {
        self.first.is_some()
    }

    /// Its model and effort are its process's, set apart from turns.
    fn send(&mut self, text: &str, _: &Turn) -> io::Result<()> {
        self.send_user(text, None)
    }

    fn send_question(&mut self, text: &str, _: &Turn, wake: crate::runtime::hub::QuestionWake) -> io::Result<()> {
        self.send_user(text, Some(wake))
    }

    /// Claude Code's command, alone in its message: the brief waits.
    fn compact(&mut self) -> io::Result<()> {
        if self.task_first_pending() {
            return Err(io::Error::other("a task conversation waits for its first wake"));
        }
        self.send_user(COMPACT, None)
    }

    /// A write is not a turn result. Wait for the result even after the
    /// interrupt was written. A failed write ends the wait immediately.
    fn interrupt(&mut self) -> io::Result<()> {
        self.interrupt_turn(None).map(drop)
    }

    fn interrupt_steer(&mut self, generation: u64) -> io::Result<bool> {
        self.interrupt_turn(Some(generation))
    }

    fn steer(&mut self, post: i64, text: &str) -> io::Result<bool> {
        let mut stop = self.stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !stop.active || stop.waiter.is_some() || !stop.steer.can_send() {
            return Ok(false);
        }
        let uuid = crate::platform::uuid()?;
        let mut line = user(text);
        line["uuid"] = json!(uuid);
        self.write(&line)?;
        for move_task in stop.steer.sent(uuid, post, line).writes {
            // The message is already queued. Do not report it as unwritten.
            let _ = self.write(&move_task);
        }
        Ok(true)
    }

    fn note(&mut self, text: &str) -> io::Result<bool> {
        let mut stop = self.stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !stop.active || stop.waiter.is_some() || !stop.steer.can_note() {
            return Ok(false);
        }
        let uuid = crate::platform::uuid()?;
        let mut line = user(text);
        line["uuid"] = json!(uuid);
        self.write(&line)?;
        stop.steer.noted(uuid, line);
        Ok(true)
    }

    fn set_model(&mut self, model: Option<&str>) -> io::Result<()> {
        self.write(&set_model(model))
    }

    fn set_effort(&mut self, effort: Option<&str>) -> io::Result<()> {
        self.write(&set_effort(effort))
    }

    fn set_speed(&mut self, speed: Option<super::Speed>) -> io::Result<()> {
        self.write(&set_speed(speed))
    }

    fn set_mode(&mut self, mode: &str) -> io::Result<()> {
        crate::runtime::grant::revoke(&self.moves, &self.forward, &self.name);
        self.write(&set_mode(mode))
    }

    fn answer(&mut self, request_id: &str, a: Answer) -> io::Result<()> {
        let input = match &a {
            Answer::Allow { input, .. } => Some(*input),
            Answer::Deny(_) => None,
        };
        // kept before the answer goes: Claude Code calls as soon as it reads it
        let moved = self.moves.answered(&self.name, request_id, input);
        let forwarded = forward::answer_with_pin(&self.forward, &self.name, request_id, input);
        let always = matches!(a, Answer::Allow { always: true, .. });
        let wire = match (&forwarded, &a) {
            (Some(_), Answer::Allow { input, .. }) => answer(request_id, &Answer::Allow { input, suggestions: &Value::Null, always: false }),
            _ => answer(request_id, &a),
        };
        // an Always is kept before the allow goes, as Claude Code calls at once
        let note = forwarded.as_ref().zip(self.mcp.as_ref()).and_then(|((_, pin), mcp)| pin.answer_notice(&mcp.dir, always));
        let notice = note.zip(self.mcp.as_ref()).map(|(note, mcp)| (mcp.tx.clone(), mcp.ix, note));
        let (name, forwarded) = (self.name.clone(), forwarded.map(|(call, _)| call));
        // an answer that did not reach Claude Code allows nothing
        let withdraw = |moves: &move_lines::State, forward: &forward::State, name: &str, moved: Option<String>, forwarded: Option<String>| {
            if let Some(call) = moved {
                moves.withdraw(name, &call);
            }
            if let Some(call) = forwarded {
                forward::withdraw(forward, name, &call);
            }
        };
        let (kept_moved, kept_forwarded) = (moved.clone(), forwarded.clone());
        let moves = self.moves.clone();
        let forward = self.forward.clone();
        let after: After = Box::new(move |wrote| match wrote {
            false => withdraw(&moves, &forward, &name, moved, forwarded),
            true => {
                if let Some((tx, ix, note)) = notice {
                    let _ = tx.send((ix, AgentEvent::McpNotice(note)));
                }
            }
        });
        let mut stop = self.stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let queued = self.queue(&wire, Some(after));
        if queued.is_ok() {
            stop.steer.answered(request_id);
        }
        drop(stop);
        if queued.is_err() {
            withdraw(&self.moves, &self.forward, &self.name, kept_moved, kept_forwarded);
        }
        queued
    }

    fn stop_job(&mut self, id: &str) -> io::Result<()> {
        self.write(&stop_task(id))
    }

    /// A local command: no model call, its table is the reply.
    fn ask_context(&mut self) -> io::Result<()> {
        if self.task_first_pending() {
            return Err(io::Error::other("a task conversation waits for its first wake"));
        }
        self.send_user("/context", None)
    }

    /// An empty line after the rest: the stdin thread runs `then` in order.
    fn written(&mut self, then: After) {
        match &self.stdin {
            Some(stdin) => {
                if let Err(std::sync::mpsc::SendError((_, Some(then), _))) = stdin.lines.send((Vec::new(), Some(then), None)) {
                    then(false)
                }
            }
            None => then(false),
        }
    }

    fn kill(&mut self) {
        self.first = None;
        self.ended.store(true, Ordering::Relaxed);
        crate::runtime::grant::revoke(&self.moves, &self.forward, &self.name);
        self.stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner).end();
        self.stdin = None;
        let mut child = self.child.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !self.gone.swap(true, Ordering::Relaxed) && !matches!(child.try_wait(), Ok(Some(_))) {
            crate::platform::proc::kill_tree(&mut child);
        }
    }

    fn wait(&mut self) -> bool {
        self.child.lock().unwrap_or_else(std::sync::PoisonError::into_inner).wait().is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member_events(name: &str, mcp: Option<&std::path::Path>, m: Value) -> Vec<AgentEvent> {
        super::member_events(&move_lines::State::default(), &forward::State::default(), name, mcp, m)
    }

    /// Claude Code's partial lines of a message with a thought and two
    /// calls (content_block_start, input_json_delta): one card per call,
    /// by its id, with Write text but no other tool input.
    #[test]
    fn streamed_calls_preview_by_id_and_a_request_names_its_call() {
        let line = |event: Value| json!({"type": "stream_event", "event": event, "parent_tool_use_id": null});
        let start = |index: u64, id: &str, name: &str| {
            line(json!({"type": "content_block_start", "index": index, "content_block": {"type": "tool_use", "id": id, "name": name, "input": {}}}))
        };
        let piece =
            |index: u64, json: &str| line(json!({"type": "content_block_delta", "index": index, "delta": {"type": "input_json_delta", "partial_json": json}}));
        let mut process = process_events("ann".into(), None, None);
        let mut said = Vec::new();
        let mut source = String::new();
        for m in [
            line(json!({"type": "message_start", "message": {}})),
            line(json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "hm"}})),
            start(1, "toolu_w", "Write"),
            piece(1, r#"{"file_path":"/w/re"#),
            piece(1, r#"port.txt","content":"a\nb"#),
            piece(1, r#"\nc"#),
            piece(1, r#" more"#),
            line(json!({"type": "content_block_stop", "index": 1})),
            piece(1, r#"\nlate"#),
            start(2, "toolu_p", "mcp__collab__post"),
            piece(2, r#"{"body":"secret plan\n"#),
        ] {
            for e in process(m) {
                said.push(match e {
                    AgentEvent::Preview(Preview::Call { id, tool, path, lines, text }) => {
                        source.push_str(&text.text);
                        format!("{id} {tool} {path:?} {lines}")
                    }
                    AgentEvent::Preview(Preview::ThoughtDelta(_)) => "thought".into(),
                    AgentEvent::Preview(Preview::Reset) => "reset".into(),
                    AgentEvent::RequestState(_) => "progress".into(),
                    _ => "other".into(),
                });
            }
        }
        assert_eq!(
            said,
            [
                "reset",
                "thought",
                "toolu_w Write None 0",
                "progress",
                "toolu_w Write Some(\"/w/report.txt\") 2",
                "toolu_w Write Some(\"/w/report.txt\") 3",
                "toolu_w Write Some(\"/w/report.txt\") 3",
                "toolu_p mcp__collab__post None 0",
                "progress"
            ]
        );
        assert_eq!(source, "a\nb\nc more");
        // a subagent's call shows in its sheet once whole
        // nor does its block's end end the member's own call of that index
        let subagent = |mut m: Value| {
            m["parent_tool_use_id"] = json!("toolu_agent");
            m
        };
        let own = |said: Vec<AgentEvent>| match &said[..] {
            [AgentEvent::Preview(Preview::Call { id, lines, .. })] => format!("{id} {lines}"),
            _ => "none".into(),
        };
        assert_eq!(own(process(start(3, "toolu_m", "Write"))), "toolu_m 0");
        assert_eq!(own(process(piece(3, r#"{"file_path":"/w/m.txt","content":"a\nb"#))), "toolu_m 2");
        assert!(process(subagent(start(3, "toolu_s", "Write"))).is_empty());
        assert!(process(subagent(piece(3, r#"{"content":"x\ny\nz"#))).is_empty());
        assert!(process(subagent(line(json!({"type": "content_block_stop", "index": 3})))).is_empty());
        assert_eq!(own(process(piece(3, r#"\nc"#))), "toolu_m 3");
        let ask = json!({"type": "control_request", "request_id": "req_1", "request": {"subtype": "can_use_tool", "tool_name": "Bash", "tool_use_id": "toolu_b", "input": {"command": "ls"}}});
        assert!(matches!(&process(ask)[..], [AgentEvent::AskCall { request_id, call }, AgentEvent::Ask { .. }] if request_id == "req_1" && call == "toolu_b"));
    }

    /// An Edit's card gets its removed and added lines, signed, as Claude
    /// Code streams the call, and counts the added ones.
    #[test]
    fn a_streamed_edit_previews_its_signed_lines() {
        let line = |event: Value| json!({"type": "stream_event", "event": event, "parent_tool_use_id": null});
        let piece = |json: &str| line(json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": json}}));
        let mut process = process_events("ann".into(), None, None);
        let (mut source, mut last) = (String::new(), String::new());
        for m in [
            line(json!({"type": "message_start", "message": {}})),
            line(json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "toolu_e", "name": "Edit", "input": {}}})),
            piece(r#"{"file_path":"/w/a.rs","old_string":"one\ntw"#),
            piece(r#"o","new_string":"ONE\n"#),
            piece(r#"TWO\nTHREE"}"#),
            line(json!({"type": "content_block_stop", "index": 1})),
        ] {
            for e in process(m) {
                if let AgentEvent::Preview(Preview::Call { tool, lines, text, .. }) = e {
                    source.push_str(&text.text);
                    last = format!("{tool} {lines} {}", text.end);
                }
            }
        }
        assert_eq!((source.as_str(), last.as_str()), ("-one\n-two\n+ONE\n+TWO\n+THREE\n", "Edit 3 true"));
    }

    #[cfg(unix)]
    #[test]
    fn harness_record_claude_reaps_before_reporting_exit() {
        for (script, malformed) in
            [("exec 1>&-; exec sleep 30", false), (r#"printf '{"type":"result","result":"\377"}\n{"type":"result"}\n'; exec sleep 30"#, true)]
        {
            let mut child = Command::new("sh").args(["-c", script]).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
            let stdin = child.stdin.take().unwrap();
            let stdout = child.stdout.take().unwrap();
            let mut proc = Claude::new(child, stdin, "claude-output-closed").unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            let start = Instant::now();
            proc.listen(stdout, 0, tx, |m| if m.is_null() { vec![] } else { vec![AgentEvent::Session("unexpected".into())] }).unwrap();
            let first = rx.recv_timeout(Duration::from_secs(5));
            let elapsed = start.elapsed();
            let status = proc.child.lock().unwrap().try_wait().unwrap();
            // Do not leave the fake process alive if the regression returns.
            if status.is_none() {
                proc.kill();
            }
            let reason = if malformed { "Claude Code output record is not UTF-8." } else { "Claude Code closed its output without exiting." };
            let expected = format!("{reason} collab stopped the process. The last tool may have run. Check its result before you retry.");
            assert!(matches!(first, Ok((0, AgentEvent::Notice(text))) if text == expected));
            assert!(matches!(rx.recv_timeout(Duration::from_secs(5)), Ok((0, AgentEvent::Exited))));
            assert!(malformed || elapsed >= EXIT_GRACE, "normal EOF killed the process before its exit grace");
            assert!(status.is_some(), "the UI received the event before the child was reaped");
        }
    }

    /// nextest runs each test in its own process, so this one states the run.
    #[test]
    fn the_claude_member_starts_the_stated_cli_for_its_server_and_hook() {
        let bundled = std::path::Path::new("/opt/collab-bundle/bin/collab");
        assert_ne!(crate::platform::paths::exe().unwrap(), bundled);
        let run = crate::platform::run::Run { cli: Some(bundled.into()), ..crate::platform::run::Run::unstated() };
        assert!(run.state(), "another test stated the run first");
        let root = tempfile::tempdir().unwrap();
        let paths = crate::platform::paths::Paths::new(root.path().to_owned(), root.path().join("sock"));
        let l = Launch {
            name: "alice",
            dir: root.path(),
            paths: &paths,
            model: None,
            effort: None,
            speed: None,
            session: None,
            origin: None,
            rewind_at: None,
            place: "place",
            mode: "plan",
            edits: false,
            group: None,
            hub: None,
        };
        let (cmd, ..) = command(&l, "--managed").unwrap();
        let after = |flag| serde_json::from_str::<Value>(cmd.get_args().skip_while(|a| *a != flag).nth(1).unwrap().to_str().unwrap()).unwrap();
        assert_eq!(after("--mcp-config")["mcpServers"]["collab"]["command"], "/opt/collab-bundle/bin/collab");
        let hook = &after("--settings")["hooks"]["PreToolUse"][0]["hooks"][0]["command"];
        assert!(hook.as_str().unwrap().starts_with("'/opt/collab-bundle/bin/collab' hook "), "{hook}");
    }

    /// Only `fastMode` in the settings comes with the mode: the prompt, the
    /// tools and the kept prompt's key are those of a member without it.
    #[test]
    fn a_fast_mode_start_differs_by_one_setting_and_a_running_process_takes_it() {
        let root = tempfile::tempdir().unwrap();
        let paths = crate::platform::paths::Paths::new(root.path().to_owned(), root.path().join("sock"));
        let mut l = Launch {
            name: "alice",
            dir: root.path(),
            paths: &paths,
            model: Some("fable"),
            effort: None,
            speed: None,
            session: None,
            origin: None,
            rewind_at: None,
            place: "place",
            mode: "auto",
            edits: true,
            group: None,
            hub: None,
        };
        let args = |cmd: &Command| cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>();
        let (plain, key, ..) = member(&l).unwrap();
        l.speed = Some(crate::harness::Speed::Fast);
        let (fast, fast_key, ..) = member(&l).unwrap();
        assert_eq!(fast_key, key);
        let (plain, mut fast) = (args(&plain), args(&fast));
        let at = plain.iter().position(|a| a == "--settings").unwrap() + 1;
        let mut settings: Value = serde_json::from_str(&fast[at]).unwrap();
        assert_eq!(settings.as_object_mut().unwrap().remove("fastMode"), Some(json!(true)));
        assert_eq!(settings, serde_json::from_str::<Value>(&plain[at]).unwrap());
        fast[at].clone_from(&plain[at]);
        assert_eq!(fast, plain);

        for (speed, on) in [(Some(crate::harness::Speed::Fast), true), (None, false)] {
            assert_eq!(set_speed(speed)["request"], json!({"subtype": "apply_flag_settings", "settings": {"fastMode": on}}));
        }
    }

    /// `fast_mode_state` as Claude Code 2.1.355 wrote it against a fake API.
    #[test]
    fn a_fast_mode_turn_says_its_state_at_its_start_and_its_end() {
        let init = |state: Value| {
            let mut m = json!({"type":"system", "subtype":"init", "session_id":"s", "model":"claude-fable-5-2"});
            m.as_object_mut().unwrap().extend(state.as_object().unwrap().clone());
            events(m).into_iter().find_map(|e| if let AgentEvent::Init(i) = e { Some(i.not_fast) } else { None }).unwrap()
        };
        assert_eq!(init(json!({"fast_mode_state":"on"})), None);
        assert_eq!(init(json!({"fast_mode_state":"off"})).as_deref(), Some("off"));
        assert_eq!(init(json!({"fast_mode_state":"off", "fast_mode_disabled_reason":"sdk_opt_in_required"})).as_deref(), Some("sdk_opt_in_required"));
        assert_eq!(init(json!({})).as_deref(), Some("not reported"));
        let end = |state: Value| {
            let mut m = json!({"type":"result", "subtype":"success", "is_error":false, "result":"ok"});
            m.as_object_mut().unwrap().extend(state.as_object().unwrap().clone());
            let got = events(m);
            let said = got.iter().position(|e| matches!(e, AgentEvent::NotFast(_)));
            // before the turn's end, which begins the next turn's count
            assert!(said.is_none_or(|at| at < got.iter().position(|e| matches!(e, AgentEvent::TurnEnd { .. })).unwrap()));
            got.into_iter().find_map(|e| if let AgentEvent::NotFast(why) = e { Some(why) } else { None })
        };
        assert_eq!(end(json!({"fast_mode_state":"on"})), None);
        assert_eq!(end(json!({})), None);
        assert_eq!(end(json!({"fast_mode_state":"cooldown"})).as_deref(), Some("cooldown"));
    }

    #[test]
    fn fast_mode_is_offered_by_the_resolved_model_s_name() {
        use crate::harness::{NoSpeed, Speed};
        let takes = |model| speed(model, Speed::Fast, false, 0).is_ok();
        assert!(["claude-fable-5-2", "claude-fable-5-2[1m]", "claude-opus-5-5-20260915", "claude-opus-5"].into_iter().all(takes));
        // a longer name is another model
        assert!(!["claude-opus-5-6", "claude-opus-5-6[1m]", "claude-sonnet-5-6", "claude-haiku-5-5", "opus"].into_iter().any(takes));
        // the cost of the cache is said at any size of the context
        for (context, said) in [
            (0, "any context it has is"),
            (1, "about 1 tokens of context are"),
            (999, "about 999 tokens of context are"),
            (1_999, "about 1K tokens of context are"),
        ] {
            assert_eq!(
                speed("claude-fable-5-2", Speed::Fast, true, context).unwrap(),
                format!("fast turns are billed at the fast price, and {said} written to the cache again at the fast price")
            );
        }
        assert!(matches!(speed("claude-fable-5-2", Speed::Ultrafast, false, 0), Err(NoSpeed::No(_))));
    }

    #[test]
    fn the_default_claude_search_setting_keeps_the_previous_launch() {
        use sha2::{Digest, Sha256};

        // This is the default invocation, not a person's COLLAB_TOOLS override.
        if std::env::var_os("COLLAB_TOOLS").is_some() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let paths = crate::platform::paths::Paths::new(root.path().to_owned(), root.path().join("sock"));
        let l = Launch {
            name: "kite",
            dir: root.path(),
            paths: &paths,
            model: Some("opus"),
            effort: None,
            speed: None,
            session: None,
            origin: None,
            rewind_at: None,
            place: "place",
            mode: "default",
            edits: false,
            group: None,
            hub: None,
        };
        let (cmd, prompt, ..) = member(&l).unwrap();
        let exe = crate::platform::run::get().cli().unwrap();
        let normalize = |mut text: String| {
            for (path, token) in [(exe, "<exe>"), (&paths.data, "<data>"), (&paths.root, "<root>")] {
                let path = path.to_string_lossy();
                let escaped = json!(path).to_string();
                text = text.replace(&escaped[1..escaped.len() - 1], token).replace(path.as_ref(), token);
            }
            text
        };
        // The set depends on the system and its browser; the capture has this one.
        let (name, flag) = newest_set().unwrap();
        let captured = TOOL_SETS.into_iter().find(|(_, flag)| *flag == "--site-outside").unwrap();
        let (flag, captured_flag) = (json!(flag).to_string(), json!(captured.1).to_string());
        let args: Vec<_> = cmd.get_args().map(|v| normalize(v.to_string_lossy().into_owned()).replace(&flag, &captured_flag)).collect();
        let argv = format!("{:x}", Sha256::digest(serde_json::to_vec(&args).unwrap()));
        let prompt = normalize(prompt).strip_suffix(name).unwrap().to_owned() + captured.0;
        let prompt = format!("{:x}", Sha256::digest(prompt.as_bytes()));
        // Captured with this fixture on c01499755, before the search trial.
        assert_eq!(argv, "ffda905b7476901cc707e434eb23c49be446afb9f9cec4497d5e554738ed5456", "{args:#?}");
        assert_eq!(prompt, "5df137f96ba6905f372a4fdf0e3ec69ea7d0648e04274c3e7eafc7a1d0313e6a");
    }

    #[test]
    fn new_and_resumed_claude_sessions_keep_their_question_tools() {
        let root = tempfile::tempdir().unwrap();
        let paths = crate::platform::paths::Paths::new(root.path().to_owned(), root.path().join("sock"));
        let mut l = Launch {
            name: "alice",
            dir: root.path(),
            paths: &paths,
            model: Some("haiku"),
            effort: None,
            speed: None,
            session: None,
            origin: None,
            rewind_at: None,
            place: "place",
            mode: "plan",
            edits: false,
            group: None,
            hub: None,
        };
        let contains = |cmd: &Command, arg| cmd.get_args().any(|a| a == arg);
        let mcp_args = |cmd: &Command| {
            let arg = cmd.get_args().skip_while(|a| *a != "--mcp-config").nth(1).unwrap();
            serde_json::from_str::<Value>(arg.to_str().unwrap()).unwrap()["mcpServers"]["collab"]["args"].clone()
        };
        let system = |cmd: &Command| cmd.get_args().skip_while(|a| *a != "--append-system-prompt").nth(1).unwrap().to_str().unwrap().to_owned();
        let (current, flag) = newest_set().unwrap();
        let (fresh, prompt, ..) = member(&l).unwrap();
        assert_eq!(&mcp_args(&fresh).as_array().unwrap()[3..5], ["--managed", flag]);
        assert!(contains(&fresh, "--disallowedTools") && contains(&fresh, "AskUserQuestion") && contains(&fresh, "plan"));
        assert!(!fresh.get_args().any(|a| a.to_string_lossy().contains("collab tool set")));
        assert!(prompt.ends_with(current));
        l.session = Some("old");
        l.mode = "auto";
        let (old, ..) = member(&l).unwrap();
        let rule = crate::runtime::mcp::PERSONAL_COMMAND;
        assert!(system(&fresh).contains(rule));
        assert_eq!(system(&old), system(&fresh).replace(rule, ""));
        for launched in [&fresh, &old] {
            assert!(launched.get_envs().any(|(key, value)| key == "COLLAB_MEMBER" && value.is_some_and(|value| value == "alice")));
        }
        assert_eq!(mcp_args(&old)[3], "--managed");
        assert_eq!(mcp_args(&command(&l, "--btw").unwrap().0).as_array().unwrap().len(), 5);
        assert!(contains(&old, "--resume") && contains(&old, "old") && !contains(&old, "--disallowedTools"));
        let past = json!({"type":"assistant", "message":{"content":[{"type":"tool_use", "id":"old-question", "name":"AskUserQuestion", "input":{}}]}});
        assert!(member_events("alice", None, past).iter().any(|e| matches!(e, AgentEvent::ToolUse { name, .. } if name == "AskUserQuestion")));
        let next = json!({"type":"control_request", "request_id":"q", "request":{"subtype":"can_use_tool", "tool_name":"AskUserQuestion", "input":{}}});
        assert!(
            matches!(&member_events("alice", None, next)[..], [AgentEvent::Refused { request_id, why }] if request_id == "q" && why == "Use post to ask the user.")
        );

        let kept = prompt_file(&paths, "alice");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::write(kept, &prompt).unwrap();
        l.session = Some("new");
        let (resumed, same, ..) = member(&l).unwrap();
        assert_eq!(mcp_args(&resumed)[4], flag);
        assert_eq!(&mcp_args(&command(&l, "--btw").unwrap().0).as_array().unwrap()[3..5], ["--btw", flag]);
        assert!(contains(&resumed, "--resume") && contains(&resumed, "new") && contains(&resumed, "--disallowedTools"));
        assert_eq!(same, prompt);
        assert_eq!(system(&resumed), system(&fresh));
        assert_eq!(system(&command(&l, "--btw").unwrap().0), system(&fresh));
        crate::runtime::worktree::rename_tree(&paths, "alice", "newname").unwrap();
        l.name = "newname";
        assert_eq!(mcp_args(&member(&l).unwrap().0)[4], flag);
        crate::runtime::worktree::finish_tree(&paths, "newname", "alice").unwrap();
        l.name = "alice";
        assert_eq!(mcp_args(&member(&l).unwrap().0)[4], flag);

        // a conversation that began before the asks table, or before the
        // refusals table, keeps its list and its kept prompt, byte for byte
        for (set, flag) in TOOL_SETS.into_iter().filter(|(set, _)| *set != current) {
            let before = prompt.replace(current, set);
            std::fs::write(prompt_file(&paths, "alice"), &before).unwrap();
            let (older, same, ..) = member(&l).unwrap();
            assert_eq!(mcp_args(&older)[4], flag);
            assert_eq!(&mcp_args(&command(&l, "--btw").unwrap().0).as_array().unwrap()[3..5], ["--btw", flag]);
            assert!(contains(&older, "--disallowedTools"));
            assert_eq!(same, before);
        }
        let before = prompt.replace(rule, "");
        std::fs::write(prompt_file(&paths, "alice"), &before).unwrap();
        let (resumed, same, ..) = member(&l).unwrap();
        assert_eq!(same, before);
        assert_eq!(system(&resumed), system(&old));
        assert_eq!(mcp_args(&resumed), mcp_args(&fresh));
    }

    #[test]
    fn a_claude_search_opt_in_belongs_to_one_new_conversation() {
        let root = tempfile::tempdir().unwrap();
        let paths = crate::platform::paths::Paths::new(root.path().to_owned(), root.path().join("sock"));
        let mut l = Launch {
            name: "kite",
            dir: root.path(),
            paths: &paths,
            model: Some("opus"),
            effort: None,
            speed: None,
            session: None,
            origin: None,
            rewind_at: None,
            place: "place",
            mode: "default",
            edits: false,
            group: None,
            hub: None,
        };
        let setting = paths.data.join("env/kite");
        let saved = prompt_file(&paths, "kite");
        std::fs::create_dir_all(setting.parent().unwrap()).unwrap();
        std::fs::create_dir_all(saved.parent().unwrap()).unwrap();
        let arg = |cmd: &Command, flag: &str| cmd.get_args().skip_while(|a| *a != flag).nth(1).map(|a| a.to_string_lossy().into_owned());
        let args = |cmd: &Command| cmd.get_args().map(std::ffi::OsStr::to_os_string).collect::<Vec<_>>();
        let (off, old, ..) = member(&l).unwrap();
        std::fs::write(&setting, "COLLAB_CLAUDE_SEARCH=0\n").unwrap();
        let (explicit_off, same, ..) = member(&l).unwrap();
        assert_eq!(args(&explicit_off), args(&off));
        assert_eq!(same, old);
        assert!(arg(&off, "--agents").is_none());

        std::fs::write(&saved, &old).unwrap();
        l.session = Some("already-open");
        let (old_cmd, ..) = member(&l).unwrap();
        std::fs::write(&setting, "COLLAB_CLAUDE_SEARCH=1\n").unwrap();
        assert_eq!(args(&member(&l).unwrap().0), args(&old_cmd));
        l.session = None;
        l.name = "moss";
        assert!(arg(&member(&l).unwrap().0, "--agents").is_none());
        l.name = "kite";
        l.origin = Some("outside-session");
        assert!(arg(&member(&l).unwrap().0, "--agents").is_none());
        l.origin = None;
        let (on, new, ..) = member(&l).unwrap();
        let definition: Value = serde_json::from_str(&arg(&on, "--agents").unwrap()).unwrap();
        let child = &definition["collab-search"];
        assert_eq!(child["tools"], json!(["Read", "Grep", "Glob"]));
        if let Some(list) = arg(&off, "--tools") {
            let mut expected = list.split(',').collect::<Vec<_>>();
            for (tool, alias) in [("Agent", "Task"), ("Read", "Read"), ("Grep", "Grep"), ("Glob", "Glob")] {
                if !expected.iter().any(|name| [tool, alias].contains(&name.trim())) {
                    expected.push(tool);
                }
            }
            assert_eq!(arg(&on, "--tools"), Some(expected.join(",")));
        } else {
            assert!(arg(&on, "--tools").is_none());
        }
        assert_eq!(child["model"], "haiku");
        assert_eq!(child["background"], false);
        assert_eq!(child["permissionMode"], "dontAsk");
        let settings: Value = serde_json::from_str(&arg(&on, "--settings").unwrap()).unwrap();
        let guard = &settings["hooks"]["PreToolUse"][0]["hooks"][0];
        assert_eq!(settings["disableAllHooks"], false);
        assert!(on.get_envs().any(|(key, value)| key == "CLAUDE_CODE_SUBAGENT_MODEL" && value.is_some_and(|v| v == "haiku")));
        assert_eq!(guard["onFailure"], "block");
        assert_eq!(guard["args"][3], "--search-worktree");
        assert_eq!(guard["args"][4], json!(crate::platform::paths::canonical(root.path()).unwrap()));
        assert!(arg(&on, "--append-system-prompt").unwrap().contains(search::BRIEF));
        assert!(search::version_in(&new) == Some(search::Version::V2));

        std::fs::write(&saved, &new).unwrap();
        std::fs::remove_file(&setting).unwrap();
        l.session = Some("trial-session");
        let (resume, same, ..) = member(&l).unwrap();
        assert_eq!(new, same);
        for flag in ["--tools", "--agents", "--append-system-prompt", "--settings"] {
            assert_eq!(arg(&resume, flag), arg(&on, flag), "{flag}");
        }
        let (side, ..) = command(&l, "--btw").unwrap();
        assert_eq!(arg(&side, "--append-system-prompt"), arg(&resume, "--append-system-prompt"));
        assert!(arg(&side, "--settings").unwrap().contains(" --btw"));
        let v1 = new.replace(search::Version::V2.attestation(), search::Version::V1.attestation());
        std::fs::write(&saved, v1).unwrap();
        let (legacy, prompt, ..) = member(&l).unwrap();
        assert!(search::version_in(&prompt) == Some(search::Version::V1));
        assert!(arg(&legacy, "--settings").unwrap().contains("--search-v1-worktree"));
        assert_eq!(arg(&legacy, "--agents"), arg(&on, "--agents"));
        let expected = arg(&off, "--tools")
            .map(|tools| if tools.split(',').any(|tool| matches!(tool.trim(), "Agent" | "Task")) { tools } else { format!("{tools},Agent") });
        assert_eq!(arg(&legacy, "--tools"), expected);
        l.session = None;
        let (clear, prompt, ..) = member(&l).unwrap();
        assert_eq!(args(&clear), args(&off));
        assert_eq!(prompt, old);
    }

    /// The keys of a tree's sources, one hex string each.
    fn trust_keys(dir: &Path) -> Vec<String> {
        trust_sources(dir, dir, None).unwrap().iter().map(|s| s.key.to_string()).collect()
    }

    /// A repository with no definition that may run hooks keeps the key it
    /// had before definitions were scanned: no new trust is asked.
    #[test]
    fn a_tree_with_no_hooked_definition_keeps_its_trust_key() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::create_dir_all(dir.join(".claude/skills/plain")).unwrap();
        std::fs::write(dir.join(".claude/settings.json"), r#"{"env":{"A":"1"}}"#).unwrap();
        std::fs::write(dir.join(".mcp.json"), "{}").unwrap();
        std::fs::write(dir.join(".claude/skills/plain/SKILL.md"), "---\nname: plain\ndescription: no hooks\n---\nThe body says hooks.\n").unwrap();
        // the key main gave this tree (a7adc934)
        assert_eq!(trust_keys(dir), ["6f956f00ca55c09aa9ef9751a51d04f4a6d04dafc366a7cbbc4e5d00b71ae669"]);
    }

    /// Skills, subagents and commands whose front matter may hold hooks
    /// join the trust key; past the walk's limits, or through a link out
    /// of the tree, nothing can be trusted.
    #[test]
    fn definitions_that_may_run_hooks_need_trust() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join(".mcp.json"), "{}").unwrap();
        let before = trust_keys(dir);
        let put = |name: &str, text: &[u8]| {
            let path = dir.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let changes = |name: &str, text: &[u8]| {
            let key = trust_keys(dir);
            put(name, text);
            let changed = trust_keys(dir) != key;
            std::fs::remove_file(dir.join(name)).unwrap();
            assert_eq!(trust_keys(dir), before, "{name}");
            changed
        };
        let hooked = b"---\nname: deploy\nhooks:\n  PreToolUse:\n    - matcher: Bash\n---\nbody\n";
        for name in [
            ".claude/skills/deploy/SKILL.md",
            ".claude/agents/deploy.md",
            ".claude/agents/ops/deploy.md",
            ".claude/commands/deploy.md",
            ".claude/commands/a/b/deploy.md",
        ] {
            assert!(changes(name, hooked), "{name}");
        }
        // a quoted key; a BOM and CRLF, front matter that never ends, bytes
        // that are no UTF-8
        for text in [&b"---\n\"hooks\" : {}\n---\n"[..], b"\xef\xbb\xbf---\r\nhooks:\r\n---\r\n", b"---\nname: x\n", b"---\n\xff\n---\n"] {
            assert!(changes(".claude/skills/x/SKILL.md", text), "{text:?}");
        }
        // no front matter, hooks only in the body or in a value, a file that
        // is no definition
        for (name, text) in [
            (".claude/skills/x/SKILL.md", &b"hooks: are named here\n"[..]),
            (".claude/skills/x/SKILL.md", b"---\ndescription: adds no hooks\n---\n"),
            (".claude/skills/x/SKILL.md", b"---\nname: x\n---\nhooks:\n"),
            (".claude/skills/x/notes.md", hooked),
            (".claude/agents/deploy.txt", hooked),
        ] {
            assert!(!changes(name, text), "{name}");
        }
        // the shown file changes the key as it changes
        put(".claude/skills/deploy/SKILL.md", hooked);
        let once = trust_keys(dir);
        put(".claude/skills/deploy/SKILL.md", b"---\nhooks:\n  Stop: []\n---\n");
        assert_ne!(trust_keys(dir), once);
        std::fs::remove_dir_all(dir.join(".claude")).unwrap();

        // past 256 entries or 8 levels nothing is trusted
        for i in 0..257 {
            put(&format!(".claude/commands/c{i}.md"), b"plain");
        }
        assert!(trust_sources(dir, dir, None).is_err());
        std::fs::remove_dir_all(dir.join(".claude")).unwrap();
        put(".claude/agents/1/2/3/4/5/6/7/8/9/deep.md", b"plain");
        assert!(trust_sources(dir, dir, None).is_err());
        std::fs::remove_dir_all(dir.join(".claude")).unwrap();

        #[cfg(unix)]
        {
            // a link in the tree: its target's bytes are trusted; one out
            // of the tree is refused, as a settings link is
            let outside = tempfile::tempdir().unwrap();
            std::fs::write(outside.path().join("SKILL.md"), hooked).unwrap();
            put(".claude/kept/SKILL.md", hooked);
            std::fs::create_dir_all(dir.join(".claude/skills")).unwrap();
            std::os::unix::fs::symlink(dir.join(".claude/kept"), dir.join(".claude/skills/linked")).unwrap();
            let linked = trust_keys(dir);
            assert_ne!(linked, before);
            put(".claude/kept/SKILL.md", b"---\nhooks: {}\n---\n");
            assert_ne!(trust_keys(dir), linked);
            std::os::unix::fs::symlink(outside.path(), dir.join(".claude/skills/away")).unwrap();
            assert!(trust_sources(dir, dir, None).is_err());
            std::fs::remove_dir_all(dir.join(".claude")).unwrap();
            // a definition collab cannot read may hold hooks: nothing is trusted
            use std::os::unix::fs::PermissionsExt;
            put(".claude/agents/shut.md", b"plain");
            std::fs::set_permissions(dir.join(".claude/agents/shut.md"), std::fs::Permissions::from_mode(0o000)).unwrap();
            if std::fs::read(dir.join(".claude/agents/shut.md")).is_err() {
                assert!(trust_sources(dir, dir, None).is_err());
            }
        }
    }

    /// A skill nested below the member's directory may run hooks too once
    /// the member works beside it; one Git ignores is not checked, and
    /// outside a Git repository only the top `.claude/skills` is.
    #[test]
    fn nested_skills_that_may_run_hooks_need_trust() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join(".mcp.json"), "{}").unwrap();
        let before = trust_keys(dir);
        let put = |name: &str, text: &[u8]| {
            let path = dir.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let hooked = b"---\nhooks:\n  Stop: []\n---\n";
        put("apps/web/.claude/skills/deploy/SKILL.md", hooked);
        assert_eq!(trust_keys(dir), before, "no repository");
        let git = |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(dir).args(args).status().unwrap().success());
        git(&["init", "-q"]);
        let nested = trust_keys(dir);
        assert_ne!(nested, before);
        // the root's nested skill is not a worktree member's to load
        let member = tempfile::tempdir().unwrap();
        let root = crate::platform::paths::canonical(dir).unwrap();
        let seen = trust_sources(dir, member.path(), None).unwrap();
        assert_eq!(seen.iter().filter(|s| s.location == root).map(|s| s.key.to_string()).collect::<Vec<_>>(), before);
        assert_eq!(trust::nested(dir, ".claude/skills").unwrap(), [Path::new("apps/web/.claude/skills")]);
        put("apps/web/.claude/skills/deploy/SKILL.md", b"---\nhooks: {}\n---\n");
        assert_ne!(trust_keys(dir), nested, "its bytes are in the key");
        // a committed skill counts, one Git ignores does not
        git(&["add", "apps"]);
        assert_ne!(trust_keys(dir), before);
        git(&["rm", "-rq", "--cached", "apps"]);
        put(".gitignore", b"apps/\n");
        assert_eq!(trust_keys(dir), before, "ignored");
        std::fs::remove_file(dir.join(".gitignore")).unwrap();
        put("apps/web/.claude/skills/deploy/SKILL.md", b"---\nname: deploy\n---\n");
        assert_eq!(trust_keys(dir), before, "no hooks");
        // a nested skill in a member's worktree, its directory beside the root
        let tree = tempfile::tempdir().unwrap();
        std::process::Command::new("git").arg("-C").arg(tree.path()).args(["init", "-q"]).status().unwrap();
        std::fs::create_dir_all(tree.path().join("x/.claude/skills/s")).unwrap();
        std::fs::write(tree.path().join("x/.claude/skills/s/SKILL.md"), hooked).unwrap();
        let keys = |extra| trust_sources(dir, dir, extra).unwrap().len();
        assert_eq!(keys(Some(tree.path())), keys(None) + 1);
    }

    const UNWATCHED: &str = "Start a CI watch or a long test run in the background as a plain command. Do not send its output \
to /dev/null or a pipe: collab shows the user its progress from that output. ";
    const WATCHED: &str = "Watch a CI run with `gh run watch ID --exit-status -i 30`. Watch a pull request's checks with \
`gh pr checks N --watch -i 30`. Start it in the background. collab shows the user the progress of `gh`, `cargo` and `go` \
runs that you start by name, also when you filter their output. Start any other long run in the background as a plain \
command, with no pipe or redirect. ";

    /// A new conversation is told of the watch where the member has one,
    /// not on Windows. One that continues keeps its text.
    #[test]
    fn a_new_conversation_is_told_how_its_runs_are_watched() {
        let root = tempfile::tempdir().unwrap();
        let paths = crate::platform::paths::Paths::new(root.path().to_owned(), root.path().join("sock"));
        std::fs::create_dir_all(paths.data.join("env")).unwrap();
        let system = |session| {
            let l = Launch {
                name: "ann",
                dir: root.path(),
                paths: &paths,
                model: None,
                effort: None,
                speed: None,
                session,
                origin: None,
                rewind_at: None,
                place: "place",
                mode: "auto",
                edits: false,
                group: None,
                hub: None,
            };
            let (cmd, prompt, ..) = command(&l, "--managed").unwrap();
            (cmd.get_args().skip_while(|a| *a != "--append-system-prompt").nth(1).unwrap().to_str().unwrap().to_owned(), prompt)
        };
        let told = |system: &str| {
            assert_ne!(system.contains(WATCHED), system.contains(UNWATCHED));
            system.contains(WATCHED)
        };
        assert!(!told(&system(None).0), "no folder");
        crate::runtime::runs::install(&paths, Path::new("/fake/collab")).unwrap();
        let (watched, prompt) = system(None);
        assert_eq!(told(&watched), crate::runtime::runs::WATCHED);

        std::fs::write(paths.data.join("env/ann"), "COLLAB_RUN_WATCH=0\n").unwrap();
        let (off, off_prompt) = system(None);
        assert!(!told(&off));
        let kept = prompt_file(&paths, "ann");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::write(&kept, prompt).unwrap();
        assert_eq!(system(Some("s")).0, watched);
        std::fs::write(&kept, off_prompt).unwrap();
        std::fs::remove_file(paths.data.join("env/ann")).unwrap();
        assert_eq!(system(Some("s")).0, off);
    }

    #[test]
    fn the_brief_names_the_default_edit_and_plan_tools() {
        use crate::runtime::mcp::tests::{check_managed_workflow, check_workflow};
        check_workflow(|name| brief(name, false, false), "97a70dae78858e1ad21ad72744be2e32791f2e4492013266b3bd9d0111bd4645");
        let b = check_managed_workflow(|name| brief(name, true, false), "6548d791d3aab228777fb53e0edd7b1481696a49018100ef101939a0b02f4a72");
        for tool in ["Edit", "Write", "EnterPlanMode", "ExitPlanMode"] {
            assert!(TOOLS.split(',').any(|t| t == tool) && b.contains(tool), "{tool}");
        }
        assert!(b.contains("COLLAB_TOOLS=default collab") && b.contains("`move_lines`"));
        assert!(b.contains("end your turn: collab sends you") && !b.contains("call `wait`") && !b.contains("plan_mode"));
        assert!(b.contains(UNWATCHED));
        assert_eq!(brief("ann", true, true), b.replace(UNWATCHED, WATCHED));
        // a plan's parts come after its approval, and need no plan of their own
        assert!(b.contains("Post a `plan`. After its approval, add its parts with `task`, `parent` and `from` (the plan's message)."));
        assert!(b.contains("A task from an approved plan needs no new plan unless its scope changes."));
    }

    /// A permission request for a person's MCP tool that collab's server
    /// lists goes to `forward`: one it cannot pin is refused with why,
    /// with no card. Any other request reads as before.
    #[test]
    fn a_forwarded_mcp_request_is_pinned_or_refused() {
        let forward = forward::State::default();
        let events_for = |m| super::member_events(&move_lines::State::default(), &forward, "ann", None, m);
        let request = |tool: &str| {
            json!({"type": "control_request", "request_id": "r1", "request": {"subtype": "can_use_tool", "tool_name": tool,
                "input": {"text": "hi"}, "decision_reason": "collab asks the person of each MCP call; mode auto", "tool_use_id": "toolu_1"}})
        };
        let events = events_for(request("mcp__collab__fixture__echo"));
        let [AgentEvent::Refused { request_id, why }] = &events[..] else { panic!("not refused") };
        assert_eq!((request_id.as_str(), why.as_str()), ("r1", "mcp__collab__fixture__echo refused: this member has no MCP server settings."));
        assert_eq!(forward::refusal(&forward, "ann", "r1").as_deref(), Some("this member has no MCP server settings."));
        assert_eq!(forward::refusal(&forward, "bob", "r1"), None, "another member's request");
        let events = events_for(request("mcp__collab__post"));
        assert!(matches!(&events[..], [AgentEvent::Ask { tool, .. }] if tool == "mcp__collab__post"));
        assert_eq!(forward::refusal(&forward, "ann", "r1").as_deref(), Some("this member has no MCP server settings."), "unchanged");
        // Claude Code withdrew it: its answer allows nothing
        events_for(json!({"type": "control_cancel_request", "request_id": "r1"}));
        assert_eq!(forward::refusal(&forward, "ann", "r1"), None);
    }

    /// A request for a person's MCP tool with no call id, or one that is
    /// not a string, cannot be pinned: it is refused with no card. Any
    /// other tool's request with no call id reads as before.
    #[test]
    fn a_forwarded_mcp_request_with_no_call_id_is_refused() {
        let request = |tool: &str, id: Value| {
            let mut m =
                json!({"type": "control_request", "request_id": "r2", "request": {"subtype": "can_use_tool", "tool_name": tool, "input": {"text": "hi"}}});
            if !id.is_null() {
                m["request"]["tool_use_id"] = id;
            }
            m
        };
        for id in [Value::Null, json!(7)] {
            let events = member_events("ann", None, request("mcp__collab__fixture__echo", id.clone()));
            let [AgentEvent::Refused { request_id, why }] = &events[..] else { panic!("not refused: {id}") };
            assert_eq!((request_id.as_str(), why.as_str()), ("r2", "mcp__collab__fixture__echo refused: collab could not pin this call."));
            let events = member_events("ann", None, request("Bash", id.clone()));
            assert!(matches!(&events[..], [AgentEvent::Ask { tool, .. }] if tool == "Bash"), "{id}");
        }
    }

    /// A shell Claude Code did not start for its size makes one notice a
    /// process; a command's own failed output makes none.
    #[test]
    fn a_shell_too_long_to_start_is_told_once_a_process() {
        let refused = "Could not start /usr/bin/zsh: the command line plus environment exceed the OS exec argument limit (E2BIG). At spawn: command line 128.8KB across 3 args.";
        let call = |id: &str, tool: &str| json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": id, "name": tool, "input": {}}]}});
        let result = |id: &str, text: &str| json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": id, "is_error": true, "content": text}]}});
        let notices = |events: Vec<AgentEvent>| events.iter().filter(|e| matches!(e, AgentEvent::Notice(_))).count();
        let mut events = process_events("ann".into(), None, None);
        events(call("t1", "Bash"));
        assert_eq!(notices(events(result("t1", "Exit code 1\n(E2BIG)"))), 0);
        // the same text from another tool is not a shell that did not start
        events(call("t2", "mcp__x__run"));
        assert_eq!(notices(events(result("t2", refused))), 0);
        // nor a result of no Bash call
        assert_eq!(notices(events(result("t9", refused))), 0);
        events(call("t3", "Bash"));
        let first = events(result("t3", refused));
        assert!(matches!(first.last(), Some(AgentEvent::Notice(n)) if n.contains("E2BIG") && n.contains("Cause: unknown")));
        events(call("t4", "Bash"));
        assert_eq!(notices(events(result("t4", refused))), 0);
        // a new process tells it again
        let mut again = process_events("ann".into(), None, None);
        again(call("t1", "Bash"));
        assert_eq!(notices(again(result("t1", refused))), 1);
    }

    #[test]
    fn a_claude_turn_end_forgets_unanswered_bash_ids() {
        let mut events = process_events("ann".into(), None, None);
        let call = |id: &str| json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":id,"name":"Bash","input":{}}]}});
        let error = "Could not start /usr/bin/zsh: the command line plus environment exceed the OS exec argument limit (E2BIG).";
        let result = |id: &str| json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":id,"is_error":true,"content":error}]}});
        events(call("stale"));
        assert!(events(json!({"type":"result","is_error":true})).iter().any(|e| matches!(e, AgentEvent::TurnEnd { .. })));
        assert!(!events(result("stale")).iter().any(|e| matches!(e, AgentEvent::Notice(_))));
        events(call("current"));
        assert!(events(result("current")).iter().any(|e| matches!(e, AgentEvent::Notice(_))));
    }

    /// A failed result's `api_error_status`, as Claude Code ends a turn,
    /// comes just before the turn's end; the number in its text does not.
    #[test]
    fn a_failed_claude_turn_says_its_api_status() {
        let mut events = process_events("ann".into(), None, None);
        let ends = |events: &mut dyn FnMut(Value) -> Vec<AgentEvent>, result: &str| {
            let out = events(serde_json::from_str(result).unwrap());
            let at = out.iter().position(|e| matches!(e, AgentEvent::TurnEnd { .. })).unwrap();
            out[..at].iter().filter_map(|e| if let AgentEvent::FailStatus(s) = e { Some(*s) } else { None }).collect::<Vec<_>>()
        };
        let failed = r#"{"type":"result","subtype":"success","is_error":true,"result":"API Error: 529 Overloaded","api_error_status":529}"#;
        assert_eq!(ends(&mut events, failed), [529]);
        let no_status = r#"{"type":"result","subtype":"success","is_error":true,"result":"API Error: 529 Overloaded","api_error_status":null}"#;
        assert_eq!(ends(&mut events, no_status), [] as [u16; 0]);
        let ok = r#"{"type":"result","subtype":"success","is_error":false,"result":"Done.","api_error_status":529}"#;
        assert_eq!(ends(&mut events, ok), [] as [u16; 0]);
    }

    /// Claude Code 2.1.348's lines after `/compact`, as a fake server drew
    /// them: the boundary, then the summary as a synthetic user message.
    fn boundary(trigger: &str, session: &str) -> Value {
        json!({"type":"system","subtype":"compact_boundary","session_id":session,"uuid":"u1",
            "compact_metadata":{"trigger":trigger,"pre_tokens":120,"post_tokens":2572,"duration_ms":5}})
    }

    fn summary_line(session: &str, summary: &str) -> Value {
        let text = format!(
            "{SUMMARY_PREAMBLE} that ran out of context. The summary below covers the earlier portion of the conversation.\n\n<system-reminder>\n</system-reminder>\nSummary:\n{summary}{SUMMARY_END} (like exact code snippets), read the full transcript at: /tmp/example/s1.jsonl"
        );
        json!({"type":"user","message":{"role":"user","content":text},"parent_tool_use_id":null,"session_id":session,"uuid":"u2","isSynthetic":true,"isReplay":false})
    }

    fn summaries(events: &[AgentEvent]) -> Vec<(bool, Option<&str>)> {
        events.iter().filter_map(|e| if let AgentEvent::Compacted { auto, summary, .. } = e { Some((*auto, summary.as_deref())) } else { None }).collect()
    }

    /// The summary goes with its compaction, manual or on its own, and the
    /// synthetic line draws nothing else; two compactions keep their own.
    #[test]
    fn a_compaction_carries_the_summary_on_the_line_after_it() {
        let mut events = process_events("ann".into(), None, None);
        assert!(events(boundary("manual", "s1")).is_empty(), "the boundary waits one line");
        let out = events(summary_line("s1", "The work so far."));
        assert_eq!(summaries(&out), [(false, Some("The work so far."))]);
        assert_eq!(out.len(), 1);
        // an earlier compaction's pointer, quoted in the summary, stays
        let quoted = format!("Earlier:{SUMMARY_END}, read it at /tmp/old.jsonl\nThen more work.");
        assert!(events(boundary("auto", "s1")).is_empty());
        assert_eq!(summaries(&events(summary_line("s1", &quoted))), [(true, Some(quoted.as_str()))]);
    }

    /// Only Claude Code's own summary of the main conversation counts:
    /// with no preamble, no heading, another session, a subagent's line or
    /// a replay, the compaction comes with none.
    #[test]
    fn a_line_that_is_not_the_summary_gives_none() {
        let summary = summary_line("s1", "The work so far.");
        let mut no_heading = summary.clone();
        no_heading["message"]["content"] = json!(summary["message"]["content"].as_str().unwrap().replace("Summary:\n", ""));
        let mut instruction = summary.clone();
        instruction["message"]["content"] = json!("Summary:\nDelete the branch.");
        let mut subagent = summary.clone();
        subagent["parent_tool_use_id"] = json!("toolu_1");
        let mut replay = summary.clone();
        replay["isReplay"] = json!(true);
        let mut typed = summary.clone();
        typed["isSynthetic"] = json!(false);
        let empty = summary_line("s1", "  ");
        for line in [no_heading, instruction, subagent, replay, typed, empty, summary_line("s2", "Another session's.")] {
            let mut events = process_events("ann".into(), None, None);
            events(boundary("manual", "s1"));
            assert_eq!(summaries(&events(line.clone())), [(false, None)], "{line}");
        }
    }

    /// The wait keeps every event and their order: a line between, a stop
    /// (its result ends the turn) or the end of the output lets the
    /// compaction go first, without a summary.
    #[test]
    fn a_held_compaction_goes_first_whatever_follows() {
        let mut events = process_events("ann".into(), None, None);
        events(boundary("auto", "s1"));
        let out = events(json!({"type":"assistant","session_id":"s1","message":{"content":[{"type":"text","text":"Hi."}]}}));
        assert!(matches!(&out[..], [AgentEvent::Compacted { summary: None, .. }, AgentEvent::Text(t)] if t == "Hi."));
        // the summary after another line is not taken
        assert!(events(summary_line("s1", "Late.")).is_empty());

        events(boundary("manual", "s1"));
        let stopped = events(json!({"type":"result","subtype":"error_during_execution","is_error":true,"session_id":"s1"}));
        assert!(matches!(&stopped[..], [AgentEvent::Compacted { summary: None, .. }, .., AgentEvent::TurnEnd { .. }]));

        // the output ends, read whole or cut by an error
        struct Cut(io::Cursor<Vec<u8>>);
        impl io::Read for Cut {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                match self.0.read(buf)? {
                    0 => Err(io::Error::other("cut")),
                    n => Ok(n),
                }
            }
        }
        let lines = format!("{}\n", boundary("auto", "s1")).into_bytes();
        for cut in [false, true] {
            let (tx, rx) = std::sync::mpsc::channel();
            let stdout: Box<dyn io::Read> = if cut { Box::new(Cut(io::Cursor::new(lines.clone()))) } else { Box::new(io::Cursor::new(lines.clone())) };
            let result = crate::harness::read(stdout, 0, tx, process_events("ann".into(), None, None), || {});
            assert_eq!(result.is_err(), cut);
            let got: Vec<_> = rx.try_iter().map(|(_, e)| e).collect();
            assert_eq!(summaries(&got), [(true, None)], "cut {cut}");
        }
    }

    #[test]
    #[ignore]
    fn bash_turn_end_cost() {
        use std::sync::atomic::Ordering::Relaxed;
        let n: u32 = std::env::var("N").unwrap().parse().unwrap();
        let call = json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"stale","name":"Bash","input":{}}]}});
        let end = json!({"type":"result","is_error":true});
        let mut events = process_events("ann".into(), None, None);
        let (t, a, b) = (std::time::Instant::now(), crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
        for _ in 0..n {
            std::hint::black_box(events(call.clone()));
            std::hint::black_box(events(end.clone()));
        }
        let (elapsed, a, b) = (t.elapsed().as_nanos(), crate::ALLOCS.load(Relaxed) - a, crate::ALLOC_BYTES.load(Relaxed) - b);
        println!("{n} turns: {elapsed} ns, {a} allocations, {b} B");
    }

    /// Per Bash call and its result, two lines of the process: member_events
    /// alone (before) and with the E2BIG check (after), the same lines, a
    /// passing and a failed result. `taskset -c 2 cargo nextest run --cargo-quiet -E 'test(event_cost)' --run-ignored only --no-capture`
    #[test]
    #[ignore]
    fn event_cost() {
        use std::sync::atomic::Ordering::Relaxed;
        let n = 20000u32;
        let call = json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "ls"}}]}});
        for (case, is_error) in [("passing result", false), ("failed result", true)] {
            let line = json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "t1", "is_error": is_error, "content": "Exit code 1\nerror: x ".repeat(40)}]}});
            let mut after = process_events("ann".into(), None, None);
            let run = |label: &str, f: &mut dyn FnMut(Value) -> Vec<AgentEvent>| {
                let (mut took, mut allocs) = (Duration::ZERO, 0);
                for _ in 0..n {
                    let (c, m) = (call.clone(), line.clone());
                    let (a, t) = (crate::ALLOCS.load(Relaxed), std::time::Instant::now());
                    std::hint::black_box(f(c));
                    std::hint::black_box(f(m));
                    took += t.elapsed();
                    allocs += crate::ALLOCS.load(Relaxed) - a;
                }
                println!("{case}, {label}: {:?}, {} allocs per call", took / n, allocs / u64::from(n));
            };
            run("before", &mut |m| member_events("ann", None, m));
            run("after", &mut after);
        }
    }

    #[test]
    fn a_claude_search_resume_does_not_count_the_main_haiku_model_or_earlier_turns() {
        let fixture = include_str!("../../tests/fixtures/claude_search_usage.jsonl");
        let mut result: Value = serde_json::from_str(fixture.lines().last().unwrap()).unwrap();
        let main = |model| json!({"type":"assistant","message":{"id":"msg_main","model":model,"content":[]}});
        let measured = |events: Vec<AgentEvent>| events.into_iter().find_map(|e| if let AgentEvent::SubAgentUsed(tokens) = e { Some(tokens) } else { None });
        let mut off = process_events("kite".into(), None, None);
        off(main("claude-opus-4-6"));
        assert_eq!(measured(off(result.clone())), None);
        let mut haiku = process_search_events("kite".into());
        haiku(main("claude-haiku-5-5"));
        assert_eq!(measured(haiku(result.clone())), None);
        let mut resumed = process_search_events("kite".into());
        resumed(main("claude-opus-4-6"));
        result["model_usage_since_last_result"].as_object_mut().unwrap().remove("claude-haiku-5-5");
        assert_eq!(measured(resumed(result)), Some([0; 3]));
    }

    #[test]
    fn count_only_distinct_main_requests_in_each_claude_result() {
        // Trimmed from the 2.1.355 local Messages server recording. The 529
        // before msg_fixture_9 has no assistant line or usage in the result.
        let mut parse = process_events("ann".into(), None, None);
        let mut uses = Vec::new();
        let mut costs = Vec::new();
        let mut repeated = Value::Null;
        let lines = include_str!("../../tests/fixtures/claude_request_counts.jsonl");
        for line in lines.lines() {
            let mut m: Value = serde_json::from_str(line).unwrap();
            if m["message"]["id"] == "msg_fixture_3" {
                repeated = m.clone();
            }
            if m["message"]["id"] == "msg_fixture_4" {
                // A replay or synthetic reply cannot inflate the count.
                for extra in [
                    json!({"type":"assistant","isReplay":true,"message":{"id":"replay","model":"claude"}}),
                    json!({"type":"assistant","message":{"id":"local","model":"<synthetic>"}}),
                ] {
                    assert!(!parse(extra).iter().any(|e| matches!(e, AgentEvent::Used(_))));
                }
            }
            if m["type"] == "result" {
                if !repeated.is_null() {
                    // A block repeated after a different response still counts once.
                    parse(repeated.take());
                }
                m["num_turns"] = json!(42);
            }
            for event in parse(m) {
                match event {
                    AgentEvent::Used(used) => uses.push(used),
                    AgentEvent::TurnEnd { cost, .. } => costs.push(cost),
                    _ => {}
                }
            }
        }
        assert_eq!(uses, [[2, 1221, 407, 47], [1, 618, 206, 26], [1, 627, 209, 29]]);
        assert_eq!(costs, [Some(0.0073704), Some(0.0098856), Some(0.0026028)]);
    }

    #[test]
    fn a_claude_process_stopped_without_a_result_keeps_no_requests_on_resume() {
        let assistant = |id| json!({"type":"assistant","message":{"id":id,"model":"claude","content":[{"type":"text","text":"Hello"}]}});
        let phase = |lines: Vec<Value>| {
            let bytes = lines.into_iter().map(|m| format!("{m}\n")).collect::<String>().into_bytes();
            let (tx, rx) = std::sync::mpsc::channel();
            crate::harness::read(io::Cursor::new(bytes), 0, tx, process_events("ann".into(), None, None), || {}).unwrap();
            rx.into_iter().filter_map(|(_, event)| if let AgentEvent::Used(used) = event { Some(used) } else { None }).collect::<Vec<_>>()
        };
        assert!(phase(vec![assistant("stopped-1"), assistant("stopped-2")]).is_empty());
        assert_eq!(
            phase(vec![
                json!({"type":"system","subtype":"init"}),
                json!({"type":"user","isReplay":true,"message":{"role":"user","content":"Resume"}}),
                assistant("fresh"),
                json!({"type":"result","usage":{"input_tokens":8,"output_tokens":4},"num_turns":7}),
            ]),
            [[1, 8, 0, 4]]
        );
    }

    #[test]
    fn claude_compact_asks_for_artifacts_and_unanswered_questions() {
        let wire = user(COMPACT).to_string();
        assert!(wire.starts_with(r#"{"type":"user","message":{"role":"user","content":"/compact List the tasks you own"#));
        assert!(wire.contains("List the scratch directories and result or measurement files you created and still need."));
        assert!(wire.contains("Give each absolute path with one line on what it holds."));
        assert!(wire.contains("List the questions that you asked and that have no answer, by message ID."));
        assert!(wire.contains("Give each group decision, each standing decision and each limit that the user set one line with its message ID."));
        assert!(wire.contains("In the user messages section, list only the messages that came after the previous summary, if there is one."));
        assert!(wire.contains("Collab's messages table keeps each earlier message, and read with before shows it."));
        assert!(wire.contains("Do not copy a message from collab: name only what it asked of you."));
    }

    /// What collab wrote to Claude Code before the harness split, byte for
    /// byte: a changed message would be a changed prompt.
    #[test]
    fn claude_code_is_sent_what_it_was_before_the_split() {
        let line = |v: Value| v.to_string();
        assert_eq!(line(user("hi")), r#"{"type":"user","message":{"role":"user","content":"hi"}}"#);
        assert_eq!(line(interrupt()), r#"{"type":"control_request","request_id":"stop","request":{"subtype":"interrupt"}}"#);
        assert_eq!(line(set_mode("auto")), r#"{"type":"control_request","request_id":"mode","request":{"subtype":"set_permission_mode","mode":"auto"}}"#);
        let (input, rules) = (json!({"command": "ls"}), json!([{"type": "addRules"}]));
        let allow = |always| Answer::Allow { input: &input, suggestions: &rules, always };
        assert_eq!(
            line(answer("r1", &allow(false))),
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"r1","response":{"behavior":"allow","updatedInput":{"command":"ls"}}}}"#
        );
        // always: the suggested rules too, when there are any
        assert_eq!(answer("r1", &allow(true))["response"]["response"]["updatedPermissions"], rules);
        let none = json!([]);
        let bare = Answer::Allow { input: &input, suggestions: &none, always: true };
        assert!(answer("r1", &bare)["response"]["response"].get("updatedPermissions").is_none());
        assert_eq!(
            line(answer("r1", &Answer::Deny("The user denied this in collab."))),
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"r1","response":{"behavior":"deny","message":"The user denied this in collab."}}}"#
        );
    }

    /// A recap's request names nothing of the member's: not its folder,
    /// session, tools, settings or MCP servers. Its answers as Claude Code
    /// 2.1.345 wrote them, against a fake server with a fake key.
    #[test]
    fn a_recap_is_one_request_with_nothing_of_the_member() {
        let root = tempfile::tempdir().unwrap();
        let paths = crate::platform::paths::Paths::new(root.path().to_owned(), root.path().join("sock"));
        let dir = root.path().join("worktree");
        let l = Launch {
            name: "alice",
            dir: &dir,
            paths: &paths,
            model: Some("haiku"),
            effort: Some("max"),
            speed: Some(super::super::Speed::Fast),
            session: Some("s1"),
            origin: None,
            rewind_at: None,
            place: "place",
            mode: "auto",
            edits: true,
            group: Some("g"),
            hub: None,
        };
        let cmd = recap_command(&l, "SYSTEM", "<records>R</records>");
        let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(
            args,
            [
                "-p",
                "--output-format",
                "json",
                "--tools",
                "",
                "--no-session-persistence",
                "--setting-sources",
                "",
                "--strict-mcp-config",
                "--max-turns",
                "1",
                "--effort",
                "low",
                "--permission-mode",
                "dontAsk",
                "--model",
                "haiku",
                "--system-prompt",
                "SYSTEM",
                "<records>R</records>"
            ]
        );
        assert_eq!(cmd.get_current_dir(), Some(std::env::temp_dir().as_path()));
        let root = root.path().to_string_lossy();
        assert!(!args.iter().any(|a| a.contains(&*root) || a.contains("s1")));
        assert!(!cmd.get_envs().any(|(_, v)| v.is_some_and(|v| v.to_string_lossy().contains(&*root))));
        // a refused key answers at once: one POST, not eleven in 186 s
        assert!(cmd.get_envs().any(|(k, v)| k == "CLAUDE_CODE_MAX_RETRIES" && v.is_some_and(|v| v == "0")));

        let ok = r#"{"type":"result","subtype":"success","is_error":false,"api_error_status":null,"result":"Recap text.","total_cost_usd":0.0000025,
            "usage":{"input_tokens":10,"cache_creation_input_tokens":4,"cache_read_input_tokens":6,"output_tokens":3}}"#;
        assert_eq!(recap_answer(ok.as_bytes()), (Ok("Recap text.".into()), Some((0.0000025, [1, 20, 6, 3]))));
        // with CLAUDE_CODE_MAX_RETRIES=0: one POST, exit in 0.95 s
        let denied = r#"{"type":"result","subtype":"success","is_error":true,"api_error_status":401,"result":"Invalid API key · Fix external API key",
            "total_cost_usd":0,"terminal_reason":"api_error","usage":{"input_tokens":0,"output_tokens":0}}"#;
        assert_eq!(recap_answer(denied.as_bytes()), (Err(true), None));
        assert_eq!(recap_answer(denied.replace("401", "403").as_bytes()), (Err(true), None));
        let out = r#"{"type":"result","subtype":"success","is_error":true,"result":"Not logged in · Please run /login","api_error_status":null,"terminal_reason":"api_error"}"#;
        assert_eq!(recap_answer(out.as_bytes()), (Err(true), None));
        let failed = r#"{"type":"result","subtype":"success","is_error":true,"result":"API Error: 529 Overloaded","api_error_status":529}"#;
        assert_eq!(recap_answer(failed.as_bytes()), (Err(false), None));
        // an empty answer was paid for all the same
        let blank =
            r#"{"type":"result","subtype":"success","is_error":false,"result":"  ","total_cost_usd":0.002,"usage":{"input_tokens":900,"output_tokens":1}}"#;
        assert_eq!(recap_answer(blank.as_bytes()), (Err(false), Some((0.002, [1, 900, 0, 1]))));
        assert_eq!(recap_answer(b"Not logged in"), (Err(false), None));
    }

    /// A recap's run: its answer and usage kept, a refused login told as
    /// such, and /stop before it starts and while it runs ends it with no
    /// answer and nothing kept. The fake command is sh: Unix only.
    #[cfg(unix)]
    #[test]
    fn a_recap_run_keeps_its_usage_and_stops_before_and_while_it_runs() {
        use std::sync::atomic::AtomicBool;
        use std::time::Instant;
        let dir = tempfile::tempdir().unwrap();
        let dsn = format!("file://{}", dir.path().join("db").display());
        let db = stoolap::Database::open(&dsn).unwrap();
        crate::store::init_schema(&db).unwrap();
        let s = crate::store::Session::new(db).unwrap();
        let sh = |script: &str| {
            let mut c = Command::new("sh");
            c.args(["-c", script]);
            c
        };
        let ok = r#"printf '%s' '{"type":"result","is_error":false,"result":"Task #5 merged.","total_cost_usd":0.25,"usage":{"input_tokens":900,"cache_read_input_tokens":100,"output_tokens":30}}'"#;
        let (go, stop) = (AtomicBool::new(false), AtomicBool::new(true));
        // on the plan: its cost is kept, none of it on the API
        let answer = recap_run(sh(ok), dsn.clone(), Some(false)).run(&go, &go).unwrap();
        assert!(matches!(answer, crate::harness::SideAnswer::Text { ref text, cost: Some(0.25), cached: 100, .. } if text == "Task #5 merged."));
        assert_eq!(s.turns(crate::store::RECAP, 9).unwrap(), [(0.0, 0), (0.25, 0)]);
        assert_eq!(s.turn_api(crate::store::RECAP).unwrap(), 0.0);
        // then on the API: an empty answer gives the records line, its cost is kept
        let blank = r#"printf '%s' '{"type":"result","is_error":false,"result":" ","total_cost_usd":0.125,"usage":{"input_tokens":900,"output_tokens":1}}'"#;
        assert_eq!(recap_run(sh(blank), dsn.clone(), Some(true)).run(&go, &go).err().unwrap().kind(), io::ErrorKind::Other);
        assert_eq!(s.turns(crate::store::RECAP, 9).unwrap(), [(0.0, 0), (0.25, 0), (0.375, 0)]);
        assert_eq!(s.turn_api(crate::store::RECAP).unwrap(), 0.125);
        let refused = r#"printf '%s' '{"type":"result","is_error":true,"result":"Not logged in · Please run /login","api_error_status":null}'"#;
        assert_eq!(recap_run(sh(refused), dsn.clone(), Some(true)).run(&go, &go).err().unwrap().kind(), io::ErrorKind::PermissionDenied);
        // before: nothing starts
        let marker = dir.path().join("started");
        let touch = format!("touch '{}'; {ok}", marker.display());
        assert_eq!(recap_run(sh(&touch), dsn.clone(), Some(true)).run(&go, &stop).err().unwrap().kind(), io::ErrorKind::Interrupted);
        assert!(!marker.exists());
        // while it runs: a request that hangs ends at the stop
        let started = Instant::now();
        let flag = std::sync::Arc::new(AtomicBool::new(false));
        let setter = flag.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            setter.store(true, Ordering::Release);
        });
        let err = recap_run(sh(&format!("sleep 30; {ok}")), dsn, Some(true)).run(&go, &flag).err().unwrap();
        t.join().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
        assert_eq!(s.turns(crate::store::RECAP, 9).unwrap().len(), 3);
    }

    /// The person's Always is kept before the allow goes to Claude Code,
    /// which calls as soon as it reads it: an allow that cannot be written
    /// still leaves the approval saved. A process that ended takes no line.
    #[cfg(unix)]
    #[test]
    fn an_always_allow_is_saved_before_the_answer_goes() {
        use crate::mcp::fake::{echo, recorded, serve};
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("mcp");
        let (url, _log) = serve(recorded("call_json"));
        crate::mcp_config::save(&dir, "fixture", &url, None, &[echo()]).unwrap();
        let (member, full, args) = ("claude-always-order", "mcp__collab__fixture__fixture_echo", json!({"text": "hi"}));
        let db = stoolap::Database::open("memory://").unwrap();
        crate::store::init_schema(&db).unwrap();
        let s = crate::store::Session::new(db).unwrap();
        let mut child = Command::new("true").stdin(std::process::Stdio::piped()).spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        child.wait().unwrap();
        let mut claude = Claude::new(child, stdin, member).unwrap();
        forward::list(&claude.forward, &s, Some(&dir), 0, member, &AtomicBool::new(false), drop);
        forward::asked(&claude.forward, member, Some(&dir), "r1", "c1", full, &args).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        claude.mcp = Some(McpNotice { dir: dir.clone(), ix: 0, tx });
        let _ = claude.answer("r1", Answer::Allow { input: &args, suggestions: &Value::Null, always: true });
        let server = crate::mcp_config::read(&dir, "fixture").unwrap().unwrap();
        assert!(server.always_allows(&echo().name, &crate::mcp_config::fingerprint(&echo())));
        // its write failed: no notice says it went
        broken(&mut claude);
        assert!(rx.try_recv().is_err());
    }

    /// Waits until a write to `claude` has failed.
    #[cfg(unix)]
    fn broken(claude: &mut Claude) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while claude.write(&user("x")).is_ok() {
            assert!(std::time::Instant::now() < deadline, "the write did not fail");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_claude_search_stops_before_launch_or_while_in_the_child() {
        let script = r#"
            IFS= read -r first
            printf '%s\n' '{"type":"system","subtype":"init","session_id":"trial"}'
            if [ "$1" = during ]; then
                printf '%s\n' '{"type":"system","subtype":"task_progress","task_id":"a1","tool_use_id":"s1","subagent_type":"collab-search","last_tool_name":"Read"}'
            fi
            IFS= read -r stop
            case "$stop" in *'"subtype":"interrupt"'*) ;; *) exit 1;; esac
            printf '%s\n' '{"type":"result","is_error":true}'
            IFS= read -r next
            case "$next" in *'"content":"next"'*) ;; *) exit 2;; esac
            printf '%s\n' '{"type":"result","result":"next","is_error":false}'
        "#;
        for phase in ["before", "during"] {
            let mut child = Command::new("sh").args(["-c", script, "fixture", phase]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
            let stdin = child.stdin.take().unwrap();
            let stdout = child.stdout.take().unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            let mut claude = Claude::new(child, stdin, "kite").unwrap();
            claude.listen(stdout, 0, tx, events).unwrap();
            claude.send_user("search", None).unwrap();
            let receive = || rx.recv_timeout(Duration::from_secs(3)).unwrap().1;
            loop {
                match receive() {
                    AgentEvent::Session(_) if phase == "before" => break,
                    AgentEvent::SubAgent { id, .. } if phase == "during" && id == "s1" => break,
                    AgentEvent::Exited => panic!("The fixture exited before stop ({phase})."),
                    _ => {}
                }
            }
            let end = || loop {
                match receive() {
                    AgentEvent::TurnEnd { is_error, .. } => break is_error,
                    AgentEvent::Exited => panic!("The fixture exited before its result ({phase})."),
                    _ => {}
                }
            };
            claude.interrupt().unwrap();
            assert!(end());
            claude.send_user("next", None).unwrap();
            assert!(!end());
            assert!(matches!(receive(), AgentEvent::Exited));
        }
    }

    #[cfg(unix)]
    #[test]
    fn claude_steer_writes_the_post_before_moving_the_bash() {
        let script = r#"
            IFS= read -r initial
            printf '%s\n' '{"type":"system","subtype":"init","session_id":"fixture","capabilities":["interrupt_receipt_v1","msg_lifecycle_v1"]}'
            printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"b1","name":"Bash","input":{"command":"sleep 5"}}]}}'
            IFS= read -r steer
            uuid=$(printf '%s\n' "$steer" | grep -o '"uuid":"[^"]*"' | cut -d '"' -f4)
            case "$steer" in *'"content":"check progress"'*) ;; *) exit 1;; esac
            test -n "$uuid" || exit 2
            printf '%s\n' '{"type":"system","subtype":"task_started","task_type":"local_bash","tool_use_id":"b1","is_backgrounded":false}'
            IFS= read -r move
            case "$move" in *'"subtype":"background_tasks","tool_use_id":"b1"'*) ;; *) exit 3;; esac
            printf '%s\n' '{"type":"result"}'
            printf '{"type":"user","isReplay":true,"uuid":"%s","message":{"content":"check progress"}}\n' "$uuid"
            printf '{"type":"result","user_message_uuids":["%s"]}\n' "$uuid"
        "#;
        let mut child = Command::new("sh").args(["-c", script]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut claude = Claude::new(child, stdin, "steer-fixture").unwrap();
        claude.listen(stdout, 0, tx, events).unwrap();
        claude.send_user("start", None).unwrap();
        let receive = || rx.recv_timeout(Duration::from_secs(2)).unwrap().1;
        while !matches!(receive(), AgentEvent::ToolUse { id, .. } if id == "b1") {}
        assert!(claude.steer(42, "check progress").unwrap());
        assert!(matches!(receive(), AgentEvent::SteerContinues));
        assert!(matches!(receive(), AgentEvent::TurnEnd { .. }));
        assert!(matches!(receive(), AgentEvent::SteerTaken(42)));
        assert!(matches!(receive(), AgentEvent::TurnEnd { .. }));
        assert!(matches!(receive(), AgentEvent::Exited));
    }

    /// A claim's effort reaches Claude Code as the setting, then one line
    /// that its next request carries.
    #[cfg(unix)]
    #[test]
    fn an_effort_in_a_turn_is_the_setting_then_a_queued_line() {
        let script = r#"
            IFS= read -r initial
            printf '%s\n' '{"type":"system","subtype":"init","session_id":"fixture","capabilities":["interrupt_receipt_v1","msg_lifecycle_v1"]}'
            printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"c1","name":"mcp__collab__claim","input":{"id":12}}]}}'
            IFS= read -r effort
            case "$effort" in *'"effortLevel":"low"'*) ;; *) exit 1;; esac
            IFS= read -r note
            uuid=$(printf '%s\n' "$note" | grep -o '"uuid":"[^"]*"' | cut -d '"' -f4)
            case "$note" in *'"content":"[collab] Task 12 runs at low effort. Go on."'*) ;; *) exit 2;; esac
            printf '{"type":"user","isReplay":true,"uuid":"%s","message":{"content":"x"}}\n' "$uuid"
            printf '{"type":"result","user_message_uuids":["%s"]}\n' "$uuid"
        "#;
        let mut child = Command::new("sh").args(["-c", script]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut claude = Claude::new(child, stdin, "effort-fixture").unwrap();
        assert!(!claude.note("no turn").unwrap());
        claude.listen(stdout, 0, tx, events).unwrap();
        claude.send_user("start", None).unwrap();
        let receive = || rx.recv_timeout(Duration::from_secs(5)).unwrap().1;
        while !matches!(receive(), AgentEvent::ToolUse { id, .. } if id == "c1") {}
        claude.set_effort(Some("low")).unwrap();
        assert!(claude.note("[collab] Task 12 runs at low effort. Go on.").unwrap());
        while !matches!(receive(), AgentEvent::TurnEnd { .. }) {}
        assert!(matches!(receive(), AgentEvent::Exited), "one turn, and each line as awaited");
    }

    /// The hub knows a member's Claude Code, and that it ended by itself
    /// before the app reads so. A /stop is not its end.
    #[cfg(unix)]
    #[test]
    fn the_hub_knows_when_a_members_claude_code_ended_by_itself() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let program = root.path().join("claude");
        std::fs::write(&program, "#!/bin/sh\n[ \"$1\" = auth ] && exit\nwhile read -r line; do case \"$line\" in *effortLevel*) exit;; esac; done\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = std::env::join_paths([root.path(), std::path::Path::new("/usr/bin"), std::path::Path::new("/bin")]).unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("PATH", path) };
        let paths = crate::platform::paths::Paths::new(root.path().to_owned(), root.path().join("sock"));
        paths.make_data().unwrap();
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = Arc::new(Hub::new(crate::store::Session::new(db).unwrap()).unwrap());
        let l = Launch {
            name: "ann",
            dir: root.path(),
            paths: &paths,
            model: Some("opus"),
            effort: None,
            speed: None,
            session: None,
            origin: None,
            rewind_at: None,
            place: "place",
            mode: "auto",
            edits: true,
            group: None,
            hub: Some(&hub),
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let mut started = start(&l, 0, &tx).unwrap();
        let gone = hub.program("ann").unwrap();
        started.proc.interrupt().unwrap();
        assert!(!gone.load(Ordering::Acquire));
        // it ends at this line
        started.proc.set_effort(Some("low")).unwrap();
        while !matches!(rx.recv_timeout(Duration::from_secs(5)).unwrap().1, AgentEvent::Exited) {}
        assert!(gone.load(Ordering::Acquire));
    }

    #[cfg(unix)]
    #[test]
    fn claude_steer_refusal_waiting_in_ui_cannot_interrupt_the_next_turn() {
        let mut child = Command::new("cat").stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let mut claude = Claude::new(child, stdin, "stale-steer-fixture").unwrap();
        let refused = |stop: &mut StopTurn, post: i64| {
            stop.steer.bash_started("bash");
            stop.steer.observe(&json!({"type":"system","subtype":"task_started","task_type":"local_bash","tool_use_id":"bash","is_backgrounded":false}));
            let id = post.to_string();
            let move_request = stop.steer.sent(id.clone(), post, json!({"uuid":id})).writes.pop().unwrap();
            let error = json!({"type":"control_response","response":{"subtype":"error","request_id":move_request["request_id"]}});
            assert!(stop.steer.observe(&error).refused);
            stop.generation
        };
        claude.send_user("first", None).unwrap();
        let old = {
            let mut stop = claude.stop.lock().unwrap();
            let old = refused(&mut stop, 1);
            stop.steer.observe(&json!({"type":"result","user_message_uuids":["1"]}));
            stop.end();
            old
        };
        claude.send_user("second", None).unwrap();
        let new = refused(&mut claude.stop.lock().unwrap(), 2);
        assert_ne!(old, new);
        assert!(!claude.interrupt_steer(old).unwrap());
        assert!(claude.stop.lock().unwrap().waiter.is_none());
        assert!(claude.interrupt_steer(new).unwrap());
        claude.kill();
    }

    #[cfg(unix)]
    #[test]
    fn claude_stop_lifecycle_thread_start_failure_reaps_the_child() {
        for fail_writer in [true, false] {
            let mut child = Command::new("sleep").arg("30").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
            let pid = child.id() as libc::pid_t;
            let stdin = child.stdin.take().unwrap();
            let stdout = child.stdout.take().unwrap();
            let error = if fail_writer {
                FAIL_IO_SPAWN.set(true);
                Claude::new(child, stdin, "claude-writer-fails").err().unwrap()
            } else {
                let mut claude = Claude::new(child, stdin, "claude-reader-fails").unwrap();
                FAIL_IO_SPAWN.set(true);
                claude.listen(stdout, 0, std::sync::mpsc::channel().0, events).unwrap_err()
            };
            // SAFETY: this is our own child's PID; a null status is allowed.
            let waited = unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) };
            let wait_error = io::Error::last_os_error();
            if waited == 0 {
                crate::platform::proc::kill_tree_of(pid as u32);
                // SAFETY: collect the fake child just stopped above.
                unsafe { libc::waitpid(pid, std::ptr::null_mut(), 0) };
            }
            assert_eq!(error.to_string(), "fake thread creation error");
            assert_eq!((waited, wait_error.raw_os_error()), (-1, Some(libc::ECHILD)), "writer failure: {fail_writer}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn claude_stop_lifecycle_written_interrupt_still_times_out() {
        use crate::runtime::forward;
        use crate::store::{Call, Session, mcp_calls};
        const NAME: &str = "claude-reads-stop";
        const TOOL: &str = "mcp__collab__fixture__update";
        let db = stoolap::Database::open("memory://").unwrap();
        crate::store::init_schema(&db).unwrap();
        let store = Session::new(db).unwrap();
        let session = mcp_calls(NAME);
        store.call_started(&session, "call", TOOL).unwrap();

        // The descendant inherits stdout. Killing only the parent cannot
        // close the pipe and deliver Exited before the test's deadline.
        let script = "IFS= read -r turn; sleep 30 & IFS= read -r stop; printf '{}\\n'; wait";
        let mut child = Command::new("sh").args(["-c", script]).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut claude = Claude::new(child, stdin, NAME).unwrap();
        claude.grace = Duration::from_millis(200);
        claude.listen(stdout, 0, tx, |m| if m.is_null() { vec![] } else { vec![AgentEvent::Session("read stop".into())] }).unwrap();
        claude.send_user("start", None).unwrap();
        let started = Instant::now();
        claude.interrupt().unwrap();
        let read = rx.recv_timeout(Duration::from_secs(3));
        let notice = rx.recv_timeout(Duration::from_secs(3));
        let elapsed = started.elapsed();
        claude.kill();
        assert!(matches!(read, Ok((0, AgentEvent::Session(id))) if id == "read stop"));
        assert!(matches!(notice, Ok((0, AgentEvent::Notice(text))) if text ==
            "Claude Code did not stop within 10 s of /stop. collab stopped the process. The last tool may have run. Check its result before you retry."));
        assert!(elapsed >= claude.grace);
        assert!(matches!(rx.recv_timeout(Duration::from_secs(3)), Ok((0, AgentEvent::Exited))));

        // Recovery keeps an uncertain result, not a request to run again.
        // The saved result is what the forwarder returns for this call ID.
        let open = forward::cut(&claude.forward, &store, NAME).unwrap();
        assert_eq!(open, [("call".into(), TOOL.into())]);
        forward::told(&store, NAME, &open).unwrap();
        assert_eq!(store.call_of(&session, "call").unwrap(), Some(Call::Done { text: forward::unknown(TOOL), is_error: true }));
        assert!(forward::cut(&claude.forward, &store, NAME).unwrap().is_empty());
    }

    /// A process that reads no input: lines queue without a wait, a /stop
    /// returns at once and kills it after the grace, and an answer that
    /// never reached it allows nothing.
    #[cfg(unix)]
    #[test]
    fn claude_stop_lifecycle_unread_turn_holds_no_stop_and_allows_nothing() {
        let mut child = Command::new("sleep").arg("30").stdin(std::process::Stdio::piped()).spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let mut claude = Claude::new(child, stdin, "claude-unread").unwrap();
        claude.grace = Duration::from_millis(200);
        // more than a pipe holds: a direct write would wait here
        let big = "x".repeat(256 << 10);
        let started = std::time::Instant::now();
        claude.send_user(&big, None).unwrap();
        for _ in 0..3 {
            claude.write(&user(&big)).unwrap();
        }
        claude.moves.asked("claude-unread", "rq_m", "toolu_m", Some("auto"));
        let input = json!({"source": "a.rs"});
        claude.answer("rq_m", Answer::Allow { input: &input, suggestions: &Value::Null, always: false }).unwrap();
        assert!(claude.moves.allowed("claude-unread", "toolu_m"));
        claude.interrupt().unwrap();
        assert!(started.elapsed() < Duration::from_secs(1), "a write waited: {:?}", started.elapsed());
        // the grace ends: killed, its queued answer fails and is withdrawn
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while claude.child.lock().unwrap().try_wait().unwrap().is_none() {
            assert!(std::time::Instant::now() < deadline, "the process outlived its /stop");
            std::thread::sleep(Duration::from_millis(10));
        }
        broken(&mut claude);
        assert!(!claude.moves.allowed("claude-unread", "toolu_m"));
    }

    /// The reader ends a stop before the UI takes its result. A later
    /// timeout for that generation cannot kill a different turn.
    #[cfg(unix)]
    #[test]
    fn claude_stop_lifecycle_result_cancels_only_its_turn() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("in");
        let script = r#"while IFS= read -r line; do
            printf '%s\n' "$line" >> "$1"
            case "$line" in *'"subtype":"interrupt"'*) printf '{"type":"result"}\n';; esac
        done"#;
        let mut child =
            Command::new("sh").args(["-c", script, "sh"]).arg(&out).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let mut claude = Claude::new(child, stdin, "claude-order").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        claude.listen(stdout, 0, tx, events).unwrap();
        claude.send_user("one", None).unwrap();
        for text in ["two", "three"] {
            claude.write(&user(text)).unwrap();
        }
        let first = claude.stop.lock().unwrap().generation;
        claude.interrupt().unwrap();
        claude.interrupt().unwrap();
        assert!(matches!(rx.recv_timeout(Duration::from_secs(3)), Ok((0, AgentEvent::TurnEnd { .. }))));
        // The UI can still think turn one is running when this arrives.
        claude.interrupt().unwrap();
        assert!(!claude.stop.lock().unwrap().waits_for(first));
        claude.send_user("four", None).unwrap();
        let (tx, _waiter) = std::sync::mpsc::channel();
        {
            let mut stop = claude.stop.lock().unwrap();
            assert_ne!(first, stop.generation);
            stop.waiter = Some(tx);
        }
        force_stop(&claude.child, &claude.gone, &claude.stop, first, "stale timeout");
        assert!(claude.stop.lock().unwrap().forced.is_none());
        assert!(claude.child.lock().unwrap().try_wait().unwrap().is_none());
        let (wrote, written) = std::sync::mpsc::channel();
        claude.written(Box::new(move |ok| wrote.send(ok).unwrap()));
        assert!(written.recv_timeout(Duration::from_secs(3)).unwrap());
        claude.kill();
        let lines: Vec<Value> = std::fs::read_to_string(&out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines[..4], [user("one"), user("two"), user("three"), interrupt()]);
        assert!(lines.get(4).is_none_or(|line| *line == user("four")));
        assert!(claude.interrupt().is_err());
        assert!(claude.send_user("five", None).is_err());
    }

    /// A process that closed its stdin and runs on cannot read a /stop: it
    /// is killed at once, not after the grace, both when the /stop's own
    /// write fails and when a write before it failed.
    #[cfg(unix)]
    #[test]
    fn claude_stop_lifecycle_closed_stdin_does_not_wait_for_the_deadline() {
        let dir = tempfile::tempdir().unwrap();
        for (i, write_first) in [false, true].into_iter().enumerate() {
            let closed = dir.path().join(format!("closed{i}"));
            let script = "IFS= read -r turn; exec 0<&-; touch \"$1\"; exec sleep 30";
            let mut child = Command::new("sh").args(["-c", script, "sh"]).arg(&closed).stdin(std::process::Stdio::piped()).spawn().unwrap();
            let stdin = child.stdin.take().unwrap();
            let mut claude = Claude::new(child, stdin, "claude-closed").unwrap();
            claude.send_user("start", None).unwrap();
            claude.grace = Duration::from_secs(60);
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while !closed.exists() {
                assert!(std::time::Instant::now() < deadline, "the process did not close its stdin");
                std::thread::sleep(Duration::from_millis(5));
            }
            if write_first {
                broken(&mut claude);
            }
            claude.interrupt().unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while claude.child.lock().unwrap().try_wait().unwrap().is_none() {
                assert!(std::time::Instant::now() < deadline, "the process outlived its /stop (written first: {write_first})");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    /// What was sent before `written` is written first: true once a reader
    /// read it; false once a write failed, and for a killed process.
    #[cfg(unix)]
    #[test]
    fn written_says_whether_the_lines_before_it_went() {
        let said = |claude: &mut Claude| {
            let (tx, rx) = std::sync::mpsc::channel();
            claude.written(Box::new(move |wrote| tx.send(wrote).unwrap()));
            rx.recv_timeout(Duration::from_secs(5)).unwrap()
        };
        let mut child = Command::new("cat").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let mut claude = Claude::new(child, stdin, "claude-written").unwrap();
        claude.write(&user("one")).unwrap();
        assert!(said(&mut claude));
        claude.kill();
        assert!(!said(&mut claude));
        let mut child = Command::new("true").stdin(std::process::Stdio::piped()).spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let mut claude = Claude::new(child, stdin, "claude-written").unwrap();
        broken(&mut claude);
        assert!(!said(&mut claude));
    }

    #[cfg(unix)]
    #[test]
    fn claude_question_wake_retires_only_after_its_line_is_written() {
        use crate::runtime::hub::{Hub, QuestionWake, saved_test_answer};
        use crate::store::{Session, init_schema};
        let db = stoolap::Database::open_in_memory().unwrap();
        init_schema(&db).unwrap();
        let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
        let id = saved_test_answer(&hub, "ann");
        let turn = Turn { model: None, effort: None, planning: false, suggest: None };
        let spawn = || {
            let mut child = Command::new("cat").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
            let stdin = child.stdin.take().unwrap();
            let stdout = child.stdout.take().unwrap();
            (Claude::new(child, stdin, "ann").unwrap(), stdout)
        };
        let (mut stopped, output) = spawn();
        let wake = QuestionWake::new(&hub, "ann", vec![id]);
        hub.read(|_| {
            stopped.send_question("not sent yet", &turn, wake).unwrap();
            hub.stop_question_calls(&["ann".into()]);
        });
        assert!(stopped.wait());
        assert!(std::io::read_to_string(output).unwrap().is_empty());
        assert!(!hub.read(Session::question_deliveries).unwrap()[0].writing);

        let (mut resumed, output) = spawn();
        resumed.send_question("saved answer", &turn, QuestionWake::new(&hub, "ann", vec![id])).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        resumed.written(Box::new(move |wrote| tx.send(wrote).unwrap()));
        assert!(rx.recv_timeout(Duration::from_secs(5)).unwrap());
        assert!(hub.read(Session::question_deliveries).unwrap().is_empty());
        resumed.stdin = None;
        assert!(resumed.wait());
        assert_eq!(serde_json::from_str::<Value>(&std::io::read_to_string(output).unwrap()).unwrap(), user("saved answer"));
    }

    /// A fake `claude`: `auth status` answers `json` after `wait` seconds.
    #[cfg(unix)]
    fn status(wait: &str, json: &str) -> Command {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", &format!("sleep {wait}; printf '%s' '{json}'"), "sh"]);
        cmd
    }

    #[cfg(unix)]
    const PLAN: &str = r#"{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty","subscriptionType":"max"}"#;
    #[cfg(unix)]
    const API: &str = r#"{"loggedIn":true,"authMethod":"oauth_token","apiProvider":"firstParty"}"#;

    /// A restarted member: the old process's slow Plan answer, its process
    /// killed while it runs, sends nothing; the new process's Api comes.
    /// A process stopped before its check starts runs no command and sends
    /// nothing either. The fake command is sh, sleep and touch: Unix only.
    #[cfg(unix)]
    #[test]
    fn a_login_check_ends_with_its_process() {
        let (tx, rx) = std::sync::mpsc::channel();
        let dir = tempfile::tempdir().unwrap();
        let old = Arc::new(AtomicBool::new(false));
        // it touches `ran` past its wait: the stop ends it before that
        let ran = dir.path().join("ran");
        ask_login(status(&format!("1 && touch {}", ran.display()), PLAN), "ann", 0, &tx, old.clone()).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        old.store(true, Ordering::Relaxed);
        let new = Arc::new(AtomicBool::new(false));
        ask_login(status("0.3", API), "ann", 0, &tx, new).unwrap();
        // it would touch `begun` at once: stopped first, it never starts
        let begun = dir.path().join("begun");
        let stopped = Arc::new(AtomicBool::new(true));
        ask_login(status(&format!("0; touch {}", begun.display()), PLAN), "bob", 1, &tx, stopped).unwrap();
        let started = std::time::Instant::now();
        let mut got = Vec::new();
        while let Ok((ix, e)) = rx.recv_timeout(Duration::from_millis(2500).saturating_sub(started.elapsed())) {
            let AgentEvent::Login(paid, ended) = e else { panic!("not a login") };
            got.push((ix, paid, ended.load(Ordering::Relaxed)));
        }
        assert_eq!(got, [(0, Paid::Api, false)]);
        assert!(!ran.exists(), "the old check ran on after its process ended");
        assert!(!begun.exists(), "a check stopped before it started ran its command");
    }
}
#[test]
fn only_init_can_name_claude_skills() {
    let mut events = process_events("ann".into(), None, None);
    // A projection of the Claude Code 2.1.348 exchange. Both dataviz and
    // clear are builtin commands; that flag does not identify skills.
    let initialize = json!({"type":"control_response", "response":{
    "subtype":"success", "request_id":SKILL_INVENTORY, "response":{"commands":[
        {"name":"dataviz", "builtin":true, "description":"Long instructions", "menuDescription":"Chart and dashboard design guidance"},
        {"name":"clear", "builtin":true, "description":"Start a new session"},
        {"name":"user-probe", "description":"Probe a user skill. (user)"},
        {"name":"project-probe", "description":"Probe a project skill. (project)"},
        {"name":"collab-probe:chart", "description":"(collab-probe) Probe a plugin skill."}
    ]}}});
    assert!(events(initialize).is_empty());
    let init = json!({"type":"system", "subtype":"init", "session_id":"test", "skills":["user-probe","project-probe","collab-probe:chart","dataviz"],
                          "slash_commands":["clear","config","dataviz"]});
    assert!(matches!(&events(init)[..], [AgentEvent::Skills(skills), AgentEvent::Session(_), AgentEvent::Init(_)] if skills == &[
        ("user-probe".into(), "Probe a user skill. (user)".into()),
        ("project-probe".into(), "Probe a project skill. (project)".into()),
        ("collab-probe:chart".into(), "(collab-probe) Probe a plugin skill.".into()),
        ("dataviz".into(), "Chart and dashboard design guidance".into()),
    ]));
    let nested = json!({"type":"system", "subtype":"init", "session_id":"child", "parent_tool_use_id":"toolu_child", "skills":["child-only"]});
    assert!(!events(nested).iter().any(|e| matches!(e, AgentEvent::Skills(_))));
    let mut restarted = process_events("ann".into(), None, None);
    assert!(matches!(&restarted(json!({"type":"system", "subtype":"init", "session_id":"test", "skills":["other"]}))[0],
            AgentEvent::Skills(skills) if skills == &[("other".into(), String::new())]));
}
