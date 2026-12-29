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

//! How a member's Claude Code starts: its arguments, tools, brief and
//! settings, the project files it trusts, and its process.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Sender;

use serde_json::json;

use super::auth::ask_login;
use super::events::events_for;
use super::{BeforeFirstWrite, Claude, FirstDelivery, FirstTurn, McpNotice, SKILL_INVENTORY, search, session_env, sessions};
use crate::harness::{Harness as _, Launch, Speed, Started, hook_command, own_env, runs_watched, spawn};
use crate::runtime::member::{AgentEvent, permissions::allowed};
use crate::runtime::worktree::{prompt_file, workdir_for};
use crate::trust::{self, Blocked, Snapshot};

/// Claude Code's switch for the claude.ai connectors (Claude Docs, Gmail...),
/// off in a member unless the person set it: the MCP servers of the project
/// and the user's own config still load.
pub(crate) const NO_CONNECTORS: (&str, &str) = ("ENABLE_CLAUDEAI_MCP_SERVERS", "false");
pub(super) const USER_SETTINGS: [&str; 2] = ["--setting-sources", "user"];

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
pub(super) const TOOL_SETS: [(&str, &str); 17] = [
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
pub(super) fn newest_set() -> Option<(&'static str, &'static str)> {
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
    let watched = if begins { runs_watched(&l.paths.data, l.name) } else { kept.contains(crate::runtime::mcp::WATCH_CI) };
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
    if l.speed == Some(Speed::Fast) {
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
    let extra = added_dir(l);
    if let Some(extra) = &extra {
        cmd.arg("--add-dir").arg(extra);
    }
    let blocked = match project_settings(l, extra.as_deref()) {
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

/// The worktree of a member that continues an outside session: it runs in
/// the root, where its session is, and its worktree is its own to change,
/// unasked.
pub(super) fn added_dir(l: &Launch) -> Option<PathBuf> {
    l.origin.map(|_| workdir_for(l.paths, l.name, l.hub.map(Arc::as_ref))).filter(|w| w != &l.paths.root)
}

/// The approved project settings of member `l`, or why it runs without them.
pub(super) fn project_settings(l: &Launch, extra: Option<&Path>) -> Result<Vec<trust::Key>, Blocked> {
    trust::decide(l.paths, trust_sources(&l.paths.root, l.dir, extra))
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
pub(super) fn place(cmd: &mut Command, l: &Launch) {
    cmd.current_dir(l.dir).env("COLLAB_MEMBER", l.name);
    // no claude.ai connectors: they reconnect on most wakes, each time a
    // notice in its context (GitHub #2); the person's own setting wins
    if std::env::var_os(NO_CONNECTORS.0).is_none() {
        cmd.env(NO_CONNECTORS.0, NO_CONNECTORS.1);
    }
    own_env(cmd, l.paths, l.name);
}

/// The member's process as it starts, and what of it its session keeps.
pub(crate) fn member(l: &Launch) -> io::Result<(Command, String, Option<Blocked>, Option<String>)> {
    member_with_first(l, None)
}

pub(super) fn member_with_first(l: &Launch, first: Option<&FirstTurn>) -> io::Result<(Command, String, Option<Blocked>, Option<String>)> {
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
    let other_address = super::address::command_other(&cmd);
    let (child, stdin, stdout) = spawn(cmd, l, "claude")?;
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
    Ok(Started { proc: Box::new(proc), prompt: Some(prompt), first_note_brief, resuming: l.session.is_some(), other_address })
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

/// How a process goes on with `session`: whole, or (/rewind) a copy of it
/// that ends at reply `at`, so the session stays as it was.
pub(crate) fn resume_args(session: &str, at: Option<&str>) -> Vec<String> {
    let mut args = vec!["--resume".to_owned(), session.to_owned()];
    if let Some(u) = at {
        args.extend(["--resume-session-at".to_owned(), u.to_owned(), "--fork-session".to_owned()]);
    }
    args
}
