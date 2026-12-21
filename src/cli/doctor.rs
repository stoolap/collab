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

//! `collab doctor`: whether what collab needs for a project is there, a
//! line each, with the fix for what is not. ✗ stops collab, ! only takes
//! something from it.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::{mcp_server, update};
use crate::harness::{antigravity, claude, others, provider};
use crate::platform::paths::Paths;
use crate::{mcp, mcp_config, mcp_tools, trust};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mark {
    Ok,
    /// collab runs without it, with less.
    Warn,
    /// collab cannot run.
    Bad,
}

#[derive(Debug, PartialEq)]
struct Line {
    mark: Mark,
    what: String,
    fix: String,
    /// The member a member's line is about.
    who: Option<String>,
}

fn line(mark: Mark, what: impl Into<String>, fix: impl Into<String>) -> Line {
    Line { mark, what: what.into(), fix: fix.into(), who: None }
}

/// Whether a provider can start a member, from local state only: Ready
/// checks no key, quota or endpoint over the network. The others carry
/// the fix.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Start {
    Ready,
    Cannot(&'static str),
    Unknown(&'static str),
}

const INSTALL_CLAUDE: &str = "install Claude Code: npm install -g @anthropic-ai/claude-code";
const LOGIN_OPENAI: &str = "collab login openai";
const LOGIN_OTHERS: &str = "/login others";

/// What each provider can start, read once for every member.
struct Starts {
    claude: Start,
    openai: Start,
    agy: Start,
    /// The Others endpoints collab can read.
    others: Vec<String>,
}

/// Member `name`'s line: whether the provider its model `model` picks, as
/// a start picks it, can start it.
fn member(name: &str, model: Option<&str>, starts: &Starts) -> Line {
    use crate::harness::Kind;
    let (provider, start) = match Kind::of(model) {
        Kind::Claude => ("Claude Code".to_owned(), starts.claude),
        Kind::OpenAi => ("OpenAI".to_owned(), starts.openai),
        // a start moves it to OpenAI once OpenAI is ready, but a move it
        // cannot keep leaves it on the wrapper, which starts not
        Kind::Wrapper => {
            let fix = if starts.openai == Start::Ready { "restart collab" } else { LOGIN_OPENAI };
            ("Codex wrapper".to_owned(), Start::Unknown(fix))
        }
        Kind::Antigravity => ("Antigravity".to_owned(), starts.agy),
        Kind::Others => match model.and_then(others::endpoint::split_model) {
            // its turn reads the same file: one collab cannot read fails it
            Some((e, _)) => (format!("Others, {e}"), if starts.others.iter().any(|s| s == e) { Start::Ready } else { Start::Cannot(LOGIN_OTHERS) }),
            None => ("Others".to_owned(), Start::Cannot(LOGIN_OTHERS)),
        },
    };
    let (mark, said, fix) = match start {
        Start::Ready => (Mark::Ok, "ready", ""),
        Start::Cannot(fix) => (Mark::Bad, "cannot start", fix),
        Start::Unknown(fix) => (Mark::Warn, "cannot tell", fix),
    };
    Line { who: Some(name.to_owned()), ..line(mark, format!("@{name} ({provider}): {said}"), fix) }
}

/// A line for each member of the group saved at `paths`, none with no
/// group. A start without --members runs these members on these models.
fn members(paths: &Paths, starts: &Starts) -> Vec<Line> {
    if !paths.has_group() {
        return Vec::new();
    }
    paths.members().iter().map(|n| member(n, paths.picks(n).0.as_deref(), starts)).collect()
}

/// The provider lines, then the members' lines under them. In a group the
/// members' lines say what stops a start: a provider no member uses only
/// takes something from collab.
fn with_members(mut providers: Vec<Line>, members: Vec<Line>) -> Vec<Line> {
    if !members.is_empty() {
        for l in providers.iter_mut().filter(|l| l.mark == Mark::Bad) {
            l.mark = Mark::Warn;
        }
    }
    providers.extend(members);
    providers
}

fn claude_start(status: ClaudeStatus) -> Start {
    match status {
        ClaudeStatus::Ready => Start::Ready,
        ClaudeStatus::Missing => Start::Cannot(INSTALL_CLAUDE),
        ClaudeStatus::SignInRequired => Start::Cannot("claude auth login"),
        ClaudeStatus::Unknown => Start::Unknown("claude auth status"),
    }
}

/// OpenAI's start by the credential its members would use; `given`: a
/// fake service's token, which needs none.
fn openai_start(given: bool, access: impl FnOnce() -> provider::Access) -> Start {
    if given {
        return Start::Ready;
    }
    match access() {
        provider::Access::Plan | provider::Access::Api(_) => Start::Ready,
        provider::Access::Missing => Start::Cannot(LOGIN_OPENAI),
        provider::Access::Unavailable => Start::Unknown(LOGIN_OPENAI),
    }
}

/// Checks the project in `dir` and prints a line a check; then the summary
/// line: Ok when nothing stops a member's start, Err naming what does.
pub fn run(dir: &Path) -> std::io::Result<Result<String, String>> {
    let paths = Paths::near(dir)?;
    let root = paths.root.as_path();
    let key = std::env::var_os("ANTHROPIC_API_KEY").is_some_and(|k| !k.is_empty());
    // found off PATH, its version line says where
    let exe = crate::platform::paths::claude();
    let off_path = exe.as_os_str() != "claude";
    let v = output(&exe, &["--version"], None).map(|(ok, v)| if off_path { (ok, format!("{} at {}", first(&v), exe.display())) } else { (ok, v) });
    let auth = output(&exe, &["auth", "status"], None);
    let claude_status = if v.is_some() { signed(auth.as_ref().map(|(_, a)| a.as_str()), key) } else { ClaudeStatus::Missing };
    let claude = claude(v, auth, key);
    let account = provider::Provider::group_account();
    let openai = [chatgpt(account.ready()), openai_key(account.key_configured())];
    let agy = std::env::var_os("PATH").and_then(|path| agy_on_path(&path));
    let (agy, agy_start) = agy_checks(agy.as_deref(), Duration::from_secs(5));
    let (others, saved) = others_checks(crate::platform::paths::collab_home().as_deref());
    let starts = Starts {
        claude: claude_start(claude_status),
        openai: openai_start(crate::harness::openai::auth::token_given(), || provider::Provider::Codex.access()),
        agy: agy_start,
        others: saved,
    };
    let providers = provider_checks(claude, openai, (agy, agy_start == Start::Ready), (others, !starts.others.is_empty()));
    let mut lines = with_members(providers, members(&paths, &starts));
    lines.push(session_env(&claude::session_env::configs(&paths)));
    lines.push(repository_trust(&paths));
    lines.extend(submodule_skills(root));
    lines.extend(mcp_checks(mcp_config::directory().as_deref(), &AtomicBool::new(false), Duration::from_secs(5)));
    lines.extend(git(output("git", &["--version"], None), output("git", &["rev-parse", "--verify", "HEAD"], Some(root)).is_some_and(|o| o.0), root));
    lines.extend(gh(output("gh", &["--version"], None), output("gh", &["auth", "status"], None).is_some_and(|o| o.0)));
    lines.push(version(update::latest(), update::automatic()));
    lines.push(data(&paths.data));
    lines.push(scratch(super::scratch::report(&paths, std::time::Instant::now() + Duration::from_secs(10))));
    if let Some(setting) = crate::platform::scratch::build_root(&paths.data) {
        let until = std::time::Instant::now() + Duration::from_secs(10);
        let size = |d: &Path| crate::platform::scratch::size(d, false, until, || false);
        let old = disk_builds(&paths.data).into_iter().filter_map(|d| Some((size(&d)?, d))).filter(|(n, _)| *n > 0);
        let room = setting.as_ref().ok().map(|root| {
            let quota = crate::platform::scratch::quota_left(root).is_some();
            (build_bytes(root, until), crate::platform::scratch::free_bytes(root), quota)
        });
        lines.extend(builds(setting, room.unwrap_or_default(), &paths.data, old.collect()));
    }
    let runs = crate::platform::ipc::connect(&paths.sock).is_ok();
    if paths.data.join("db").exists() {
        lines.push(size(&paths.data));
        lines.push(rows(table_rows(&paths, runs)));
    }
    lines.push(running(&paths.sock, runs));
    for l in &lines {
        println!("{}", shown(l));
    }
    Ok(summary(&lines))
}

fn build_bytes(root: &Path, until: std::time::Instant) -> u64 {
    use crate::platform::scratch::{bench_build, member_builds, size};

    std::iter::once(root.join("check-target"))
        .chain(member_builds(root).into_iter().map(|(_, dir)| dir))
        .chain(bench_build(root))
        .filter_map(|dir| size(&dir, false, until, || false))
        .sum()
}

/// The line under the checks. In a group only a member's line gives ✗: it
/// fails the command when no member can start. With no group only the
/// provider checks give it: no provider can start a member. A warning (!)
/// stops nothing, so it stays on its line and the summary only counts it.
fn summary(lines: &[Line]) -> Result<String, String> {
    let members = lines.iter().filter(|l| l.who.is_some()).count();
    let cannot: Vec<String> = lines.iter().filter(|l| l.mark == Mark::Bad).filter_map(|l| Some(format!("@{}", l.who.as_ref()?))).collect();
    if members == 0 && lines.iter().any(|l| l.mark == Mark::Bad) {
        return Err("no provider is ready, so no member can start. Fix one provider above.".into());
    }
    if members > 0 && cannot.len() == members {
        return Err("No member can start. Fix a line marked ✗ above.".into());
    }
    let warnings = match lines.iter().filter(|l| l.mark == Mark::Warn).count() {
        0 => String::new(),
        1 => " 1 warning above.".into(),
        n => format!(" {n} warnings above."),
    };
    Ok(match cannot.len() {
        0 => format!("No startup blocker found.{warnings}"),
        n => format!("{n} of {members} members cannot start: {}.{warnings}", cannot.join(", ")),
    })
}

/// Claude Code's session env files in each of `configs`: a session's files
/// run before each shell command, and near 128 KiB no command starts. A
/// session is large when its files stay over LARGE once collab shortens
/// them.
fn session_env(configs: &[PathBuf]) -> Line {
    use claude::session_env::{LARGE, after, size};
    let sessions = configs.iter().filter_map(|c| std::fs::read_dir(c.join("session-env")).ok()).flatten().flatten().map(|e| e.path());
    let large: Vec<(PathBuf, u64, u64)> =
        sessions.filter_map(|d| Some((size(&d)?, after(&d)?, d))).filter(|(n, ..)| *n > LARGE).map(|(n, a, d)| (d, n, a)).collect();
    let worst = large.iter().filter(|(.., a)| *a > LARGE).max_by_key(|(.., a)| *a);
    match (large.len(), worst) {
        (0, _) => line(Mark::Ok, "Claude Code session env: no large files", ""),
        (_, Some((d, _, a))) => line(
            Mark::Warn,
            format!("Claude Code session env: {} ({} KiB) stays large: collab cannot shorten it below {} KiB", d.display(), a >> 10, LARGE >> 10),
            "shorten its files, or /clear its member: near 128 KiB no shell command starts",
        ),
        (k, None) => line(Mark::Ok, format!("Claude Code session env: {k} over {} KiB; collab shortens a member's at its next start", LARGE >> 10), ""),
    }
}

fn repository_trust(paths: &Paths) -> Line {
    let sources = || -> io::Result<_> {
        let trees = trust::worktrees(paths)?;
        let mut snapshots = Vec::new();
        for dir in std::iter::once(&paths.root).chain(trees.keys()) {
            snapshots.extend(claude::trust_sources(&paths.root, dir, None)?);
            snapshots.extend(antigravity::trust_sources(dir, &[])?);
        }
        Ok(snapshots)
    };
    match trust::decide(paths, sources()) {
        Ok(keys) if keys.is_empty() => line(Mark::Ok, "Repository trust: no launch files", ""),
        Ok(_) => line(Mark::Ok, "Repository trust: trusted", ""),
        Err(trust::Blocked::Unreadable) => line(Mark::Warn, "Repository trust: unreadable", "check the trust record and launch files"),
        Err(_) => line(Mark::Warn, "Repository trust: not trusted", "review at startup"),
    }
}

/// The trust check lists files with `git ls-files`, which does not enter
/// submodules: their nested skills are not checked.
fn submodule_skills(root: &Path) -> Option<Line> {
    root.join(".gitmodules").symlink_metadata().is_ok().then(|| {
        line(Mark::Warn, "Repository trust: skills inside Git submodules are not checked", "review their .claude/skills before you trust the repository")
    })
}

fn mcp_checks(dir: Result<&Path, &io::Error>, stop: &AtomicBool, limit: Duration) -> Vec<Line> {
    let Ok(dir) = dir else {
        return vec![line(Mark::Warn, "MCP: cannot find personal settings", "")];
    };
    let Ok(names) = mcp_config::names(dir) else {
        return vec![line(Mark::Warn, "MCP: cannot list personal settings", "")];
    };
    names
        .iter()
        .flat_map(|name| {
            let (status, approvals) = match mcp_config::read(dir, name) {
                Err(_) => ("cannot read settings", Vec::new()),
                Ok(None) => ("removed", Vec::new()),
                Ok(Some(server)) => match mcp_server::check(dir, name, &server, stop, limit) {
                    Ok((status, tools)) => return checked(name, status, &tools),
                    Err(failed) => failed,
                },
            };
            std::iter::once(status)
                .chain(approvals.iter().map(String::as_str))
                .map(|said| line(Mark::Warn, format!("MCP {name}: {said}"), ""))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// A server that passed its check, then each of its approved tools that
/// the `collab` server does not offer to Claude Code and Antigravity
/// members: its full name there is longer than `mcp::NAME_MAX`.
fn checked(name: &str, status: &str, tools: &[mcp::Tool]) -> Vec<Line> {
    let long = tools.iter().filter(|t| !mcp::fits(mcp_tools::COLLAB, name, &t.name));
    std::iter::once(line(Mark::Ok, format!("MCP {name}: {status}"), ""))
        .chain(long.map(|t| {
            line(
                Mark::Warn,
                format!("MCP {name}: tool {} is not offered to Claude Code or Antigravity members", t.name),
                "its full name is longer than 64 characters",
            )
        }))
        .collect()
}

fn provider_checks(mut claude: Vec<Line>, openai: [Line; 2], (agy, agy_ready): (Vec<Line>, bool), (others, others_ready): (Vec<Line>, bool)) -> Vec<Line> {
    // Claude Code is optional when another provider can start a member.
    if agy_ready || others_ready || openai.iter().any(|l| l.mark == Mark::Ok) {
        for l in claude.iter_mut().filter(|l| l.mark == Mark::Bad) {
            l.mark = Mark::Warn;
        }
    }
    claude.extend(openai);
    claude.extend(agy);
    claude.extend(others);
    claude
}

/// A line for each endpoint saved for Others (`/login others`), from its
/// file only: no request goes to it, and no URL or key is shown. The
/// endpoints collab can read, each of which can start a member.
fn others_checks(home: Result<&Path, &io::Error>) -> (Vec<Line>, Vec<String>) {
    let Ok(home) = home else { return (Vec::new(), Vec::new()) };
    let mut saved = Vec::new();
    let lines = others::endpoint::list(home)
        .into_iter()
        .map(|(name, got)| match got {
            Ok(e) => {
                let models = match e.models.len() {
                    1 => "1 model".to_owned(),
                    n => format!("{n} models"),
                };
                let said = line(Mark::Ok, format!("Others {name}: saved, {models} (not checked)"), "");
                saved.push(name);
                said
            }
            // the cause names the endpoint and no value in its file
            Err(cause) => line(Mark::Warn, format!("Others {cause}"), LOGIN_OTHERS),
        })
        .collect();
    (lines, saved)
}

/// "✓ what", or "✗ what → fix".
fn shown(l: &Line) -> String {
    let mark = match l.mark {
        Mark::Ok => "✓",
        Mark::Warn => "!",
        Mark::Bad => "✗",
    };
    match l.fix.is_empty() {
        true => format!("{mark} {}", l.what),
        false => format!("{mark} {} → {}", l.what, l.fix),
    }
}

/// Whether `cmd` ran and succeeded, and the first line it wrote; None when
/// it is not there.
fn output(cmd: impl AsRef<std::ffi::OsStr>, args: &[&str], dir: Option<&Path>) -> Option<(bool, String)> {
    let mut c = Command::new(cmd);
    c.args(args).stdin(Stdio::null());
    if let Some(d) = dir {
        c.current_dir(d);
    }
    let o = c.output().ok()?;
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    Some((o.status.success(), text))
}

fn first(text: &str) -> &str {
    text.lines().next().unwrap_or_default().trim()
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

fn probe(exe: &Path, key: bool, timeout: Duration, stop: &AtomicBool) -> ClaudeStatus {
    if stop.load(Ordering::Relaxed) {
        return ClaudeStatus::Unknown;
    }
    match claude::auth_status(Command::new(exe), Instant::now() + timeout, stop) {
        Ok(Some(status)) => signed(Some(&status), key),
        Ok(None) => ClaudeStatus::Missing,
        Err(_) => ClaudeStatus::Unknown,
    }
}

/// An installed Claude Code's status by `claude auth status`'s output;
/// `key`: ANTHROPIC_API_KEY is set, which it runs on signed out.
fn signed(auth: Option<&str>, key: bool) -> ClaudeStatus {
    match (claude_auth(auth), key) {
        (Some((true, _)), _) | (_, true) => ClaudeStatus::Ready,
        (Some((false, _)), false) => ClaudeStatus::SignInRequired,
        (None, false) => ClaudeStatus::Unknown,
    }
}

fn claude_auth(auth: Option<&str>) -> Option<(bool, Option<String>)> {
    let json: serde_json::Value = serde_json::from_str(auth?).ok()?;
    Some((json["loggedIn"].as_bool()?, json["authMethod"].as_str().map(str::to_owned)))
}

/// Whether Claude Code is installed and signed in. With `ANTHROPIC_API_KEY`
/// set, it runs signed out too.
fn claude(version: Option<(bool, String)>, auth: Option<(bool, String)>, key: bool) -> Vec<Line> {
    let Some((_, v)) = version else {
        return vec![line(Mark::Bad, "claude: not found", INSTALL_CLAUDE)];
    };
    let auth = match claude_auth(auth.as_ref().map(|(_, a)| a.as_str())) {
        Some((true, method)) => line(Mark::Ok, format!("claude: signed in ({})", method.as_deref().unwrap_or("?")), ""),
        Some((false, _)) if key => line(Mark::Warn, "claude: not signed in: it runs on ANTHROPIC_API_KEY", "claude auth login"),
        Some((false, _)) => line(Mark::Bad, "claude: not signed in", "claude auth login"),
        None => line(Mark::Warn, "claude: could not tell whether it is signed in", "claude auth status"),
    };
    vec![line(Mark::Ok, format!("claude {}", first(&v)), ""), auth]
}

/// The ChatGPT sign-in, which only a Codex member needs, from local state
/// (`Provider::ready`): whether it is there, never what it holds.
fn chatgpt(ready: Result<bool, String>) -> Line {
    match ready {
        Ok(true) => line(Mark::Ok, "ChatGPT: signed in", ""),
        Ok(false) => line(Mark::Warn, "ChatGPT: not signed in", "collab login openai"),
        Err(e) => line(Mark::Warn, format!("ChatGPT: could not read the sign-in: {e}"), "collab login openai"),
    }
}

fn openai_key(configured: Result<bool, String>) -> Line {
    match configured {
        Ok(true) => line(Mark::Ok, "OpenAI API key: configured (not checked)", ""),
        Ok(false) => line(Mark::Warn, "OpenAI API key: not configured", "collab login openai --api-key or set OPENAI_API_KEY"),
        Err(error) => line(Mark::Warn, format!("OpenAI API key: {error}"), "collab login openai --api-key"),
    }
}

fn agy_on_path(path: &std::ffi::OsStr) -> Option<PathBuf> {
    let name = format!("{}{}", antigravity::PROGRAM, std::env::consts::EXE_SUFFIX);
    std::env::split_paths(path).filter_map(|dir| std::path::absolute(dir.join(&name)).ok()).find(|exe| {
        exe.metadata().is_ok_and(|m| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                m.is_file() && m.permissions().mode() & 0o111 != 0
            }
            #[cfg(not(unix))]
            m.is_file()
        })
    })
}

fn agy_checks(exe: Option<&Path>, limit: Duration) -> (Vec<Line>, Start) {
    let mut lines = Vec::new();
    let Some(exe) = exe else {
        lines.push(line(Mark::Warn, "agy: not found on PATH", antigravity::INSTALL_URL));
        return (lines, Start::Cannot(antigravity::INSTALL_URL));
    };
    let stop = AtomicBool::new(false);
    let version = provider::external_output(Command::new(exe).arg("--version"), &stop, limit)
        .ok()
        .and_then(|v| String::from_utf8(v).ok())
        .filter(|v| !first(v).is_empty());
    lines.push(match version {
        Some(v) => line(Mark::Ok, format!("agy: {} at {}", first(&v), exe.display()), ""),
        None => line(Mark::Warn, format!("agy at {}: could not read its version", exe.display()), "agy --version"),
    });
    let sign_in = provider::antigravity_sign_in(exe, &stop, limit);
    let (said, start) = match sign_in {
        Ok(true) => (line(Mark::Ok, "Antigravity: signed in", ""), Start::Ready),
        Ok(false) => (line(Mark::Warn, "Antigravity: not signed in", "agy login"), Start::Cannot("agy login")),
        Err(_) => (line(Mark::Warn, "Antigravity: could not check sign-in", "agy login --status"), Start::Unknown("agy login --status")),
    };
    lines.push(said);
    (lines, start)
}

/// git, and whether the project is a repository with a commit: each
/// member then works in its own worktree, on its own branch.
fn git(version: Option<(bool, String)>, committed: bool, dir: &Path) -> Vec<Line> {
    let Some((_, v)) = version else {
        return vec![line(Mark::Warn, "git: not found: the members all work in the one directory", "install git")];
    };
    let repo = match committed {
        true => line(Mark::Ok, format!("{}: a git repository: each member works in its own worktree", dir.display()), ""),
        false => line(
            Mark::Warn,
            format!("{}: no git repository with a commit: the members all work in this one directory", dir.display()),
            "git init && git add -A && git commit -m init",
        ),
    };
    vec![line(Mark::Ok, first(&v).to_owned(), ""), repo]
}

/// gh, which reads pull requests, issues and CI runs: collab runs without it.
fn gh(version: Option<(bool, String)>, signed: bool) -> Vec<Line> {
    let Some((_, v)) = version else {
        return vec![line(Mark::Warn, "gh: not found: pull requests, issues and CI runs go unread", "install it: https://cli.github.com")];
    };
    let auth = match signed {
        true => line(Mark::Ok, "gh: signed in", ""),
        false => line(Mark::Warn, "gh: not signed in: pull requests, issues and CI runs go unread", "gh auth login"),
    };
    vec![line(Mark::Ok, first(&v).to_owned(), ""), auth]
}

/// This collab against the newest release, and whether it updates itself.
fn version(latest: Result<Option<update::Version>, String>, automatic: bool) -> Line {
    let now = update::shown(update::current());
    let on_its_own = if automatic { "" } else { " (it does not update itself: built in a checkout, or COLLAB_NO_UPDATE set)" };
    match latest {
        Ok(Some(v)) if v > update::current() => line(Mark::Warn, format!("collab {now}: {} is out{on_its_own}", update::shown(v)), "collab update"),
        Ok(_) => line(Mark::Ok, format!("collab {now}, the newest release{on_its_own}"), ""),
        Err(e) => line(Mark::Warn, format!("collab {now}: could not look for a newer release: {e}"), ""),
    }
}

/// The project's data: only the user's to open.
fn data(dir: &Path) -> Line {
    #[cfg(unix)]
    let open = |m: &std::fs::Metadata| {
        use std::os::unix::fs::PermissionsExt;
        m.permissions().mode() & 0o077 != 0
    };
    // on Windows a directory under the user's profile is the user's alone
    #[cfg(windows)]
    let open = |_: &std::fs::Metadata| false;
    match std::fs::metadata(dir) {
        Err(_) => line(Mark::Ok, format!("data: {} (made on the first run)", dir.display()), ""),
        Ok(m) if open(&m) => line(
            Mark::Warn,
            format!("data: {} is open to other users (collab closes it on its next run)", dir.display()),
            format!("chmod 700 {}", dir.display()),
        ),
        Ok(_) => line(Mark::Ok, format!("data: {}", dir.display()), ""),
    }
}

/// The bytes on disk under `path`, its files and its directories' files.
/// A path that is not there has none; one that cannot be read is an error
/// that names it, so a part of the sum is never counted as empty.
fn bytes(path: &Path) -> Result<u64, String> {
    let err = |e: std::io::Error| format!("{}: {e}", path.display());
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => std::fs::read_dir(path).map_err(err)?.map(|e| bytes(&e.map_err(err)?.path())).sum(),
        Ok(m) => Ok(m.len()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(err(e)),
    }
}

/// "11.2 MB", "64 KB", "512 B".
fn sized(n: u64) -> String {
    match n {
        n if n >= 1 << 30 => format!("{:.1} GB", n as f64 / (1u64 << 30) as f64),
        n if n >= 1 << 20 => format!("{:.1} MB", n as f64 / (1u64 << 20) as f64),
        n if n >= 1 << 10 => format!("{} KB", n >> 10),
        n => format!("{n} B"),
    }
}

/// The database's size on disk, its tables, WAL and snapshots apart, and
/// each backup of the OpenAI rename beside it. Stoolap names
/// no table's files in its API, so the tables' bytes are one sum.
fn size(data: &Path) -> Line {
    let measure = || -> Result<String, String> {
        let db = data.join("db");
        let part = |name: &str| bytes(&db.join(name)).map(sized);
        let mut what = format!("database: {} on disk: tables {}, WAL {}, snapshots {}", sized(bytes(&db)?), part("volumes")?, part("wal")?, part("snapshots")?);
        let mut backups = Vec::new();
        for e in std::fs::read_dir(data).map_err(|e| format!("{}: {e}", data.display()))? {
            let e = e.map_err(|e| format!("{}: {e}", data.display()))?;
            if e.file_name().to_str().is_some_and(|n| n.starts_with(crate::store::BACKUP)) {
                backups.push((e.file_name().to_string_lossy().into_owned(), bytes(&e.path())?));
            }
        }
        backups.sort();
        for (name, n) in backups {
            what.push_str(&format!("; backup {name}: {}", sized(n)));
        }
        Ok(what)
    };
    match measure() {
        Ok(what) => line(Mark::Ok, what, ""),
        Err(e) => line(Mark::Warn, format!("database: size not measured: {e}"), ""),
    }
}

/// Each table's rows: from the collab that runs here, which holds the
/// database, or from the database itself.
fn table_rows(paths: &Paths, runs: bool) -> Result<Vec<(String, i64)>, String> {
    if !runs {
        let db = stoolap::Database::open(&paths.dsn).map_err(|e| e.to_string())?;
        return crate::store::table_rows(&db).map_err(|e| e.to_string());
    }
    let out = super::shim::ask(paths, "doctor", "tables", "", "").map_err(|e| e.to_string())?;
    Ok(out.lines().filter_map(|l| l.rsplit_once(' ')).filter_map(|(t, n)| Some((t.to_owned(), n.parse().ok()?))).collect())
}

/// "rows: agents 6, messages 11632, …"; a collab from before `tables`
/// says "no command".
fn rows(tables: Result<Vec<(String, i64)>, String>) -> Line {
    match tables {
        Ok(t) => line(Mark::Ok, format!("rows: {}", t.iter().map(|(name, n)| format!("{name} {n}")).collect::<Vec<_>>().join(", ")), ""),
        Err(e) if e.contains("no command") => line(Mark::Ok, "rows: the collab that runs here is older and does not count them", ""),
        Err(e) => line(Mark::Warn, format!("rows: not counted ({e})"), ""),
    }
}

/// "scratch: 12 GB, 9.1 GB can be deleted"; a scratch collab cannot use
/// says why, as no member is told of one then.
fn scratch(report: Result<super::scratch::Report, String>) -> Line {
    use crate::platform::scratch::bytes;
    match report {
        Ok(r) if r.tasks_unavailable => line(Mark::Warn, "scratch: cannot read the task states; no scratch directories can be deleted", ""),
        Ok(r) => {
            let some = if r.rows.iter().any(|row| row.size.is_none()) { "over " } else { "" };
            let fix = if r.deletable() > 0 { "collab scratch --clean" } else { "" };
            line(Mark::Ok, format!("scratch: {some}{}, {} can be deleted", bytes(r.total()), bytes(r.deletable())), fix)
        }
        Err(why) => line(Mark::Warn, format!("scratch: none for members ({why})"), "remove or fix that path, then restart collab"),
    }
}

/// The builds that stay in the data, on its drive, once build-dir moves
/// them: main's, the check's and each worktree's.
fn disk_builds(data: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![data.join("main").join("target"), data.join("check-target")];
    if let Ok(list) = std::fs::read_dir(data.join("worktrees")) {
        dirs.extend(list.flatten().map(|d| d.path().join("target")));
    }
    dirs.sort();
    dirs
}

/// Where builds go with a build-dir file: there, or the reason they stay
/// in the data. There, `room` is the bytes its builds hold, its free
/// bytes and whether a user quota was read into them. Then the old builds (bytes, path) left in the data, which
/// collab does not delete on its own.
fn builds(setting: Result<PathBuf, String>, room: (u64, Option<u64>, bool), data: &Path, old: Vec<(u64, PathBuf)>) -> Vec<Line> {
    use crate::platform::scratch::bytes;
    let root = match setting {
        Ok(root) => root,
        Err(why) => {
            let file = data.join(crate::platform::scratch::BUILD_FILE);
            return vec![line(
                Mark::Warn,
                format!("builds: in {}, as build-dir cannot be used ({why})", data.display()),
                format!("fix or remove {}", file.display()),
            )];
        }
    };
    let quota = if room.2 { "" } else { " (no user quota read)" };
    let free = room.1.map_or_else(String::new, |n| format!(", {} free{quota}", bytes(n)));
    let what = format!("builds: in {}, {} there{free}; a member uses build-dir from its next start", root.display(), bytes(room.0));
    let mut lines = vec![line(Mark::Ok, what, "")];
    if !old.is_empty() {
        let total = old.iter().map(|(n, _)| n).sum();
        let list = old.iter().map(|(_, d)| shell_word(&d.display().to_string())).collect::<Vec<_>>().join(" ");
        lines.push(line(Mark::Ok, format!("old builds in the data: {}", bytes(total)), format!("rm -rf {list}")));
    }
    lines
}

/// `s` as one word of a POSIX shell: as it is, or in single quotes when
/// a character in it is not plainly safe there.
fn shell_word(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+:@,".contains(c)) {
        return s.to_owned();
    }
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Whether a collab runs for the project: its socket answers.
fn running(sock: &Path, answers: bool) -> Line {
    match answers {
        true => line(Mark::Ok, format!("collab runs here ({})", sock.display()), ""),
        false => line(Mark::Ok, "collab does not run here now", ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doctor_counts_the_benchmark_target_once() {
        let root = tempfile::tempdir().unwrap();
        for (path, bytes) in [("check-target/bin", 1), ("ann/target/bin", 2), (".bench/target/bin", 4), (".bench/src/lib.rs", 8)] {
            let path = root.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, vec![b'x'; bytes]).unwrap();
        }
        let until = std::time::Instant::now() + Duration::from_secs(5);
        assert_eq!(build_bytes(root.path(), until), 7);
    }

    #[test]
    fn doctor_says_where_builds_go_and_what_old_ones_hold() {
        let data = Path::new("/d");
        let l = builds(Err("build-dir names tmp, not an absolute path".into()), (0, None, false), data, Vec::new());
        assert_eq!(l.len(), 1);
        assert!(matches!(l[0].mark, Mark::Warn));
        assert_eq!(l[0].what, "builds: in /d, as build-dir cannot be used (build-dir names tmp, not an absolute path)");
        assert_eq!(l[0].fix, format!("fix or remove {}", data.join("build-dir").display()));
        let l = builds(Ok("/tmp/collab-1/g-1".into()), (4_200_000_000, Some(11_000_000_000), true), data, Vec::new());
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].what, "builds: in /tmp/collab-1/g-1, 4.2 GB there, 11 GB free; a member uses build-dir from its next start");
        // with no quota read, the free bytes are the disk's
        let l = builds(Ok("/tmp/collab-1/g-1".into()), (0, Some(11_000_000_000), false), data, Vec::new());
        assert_eq!(l[0].what, "builds: in /tmp/collab-1/g-1, 0 B there, 11 GB free (no user quota read); a member uses build-dir from its next start");
        let l = builds(Ok("/tmp/collab-1/g-1".into()), (0, None, false), data, Vec::new());
        assert_eq!(l[0].what, "builds: in /tmp/collab-1/g-1, 0 B there; a member uses build-dir from its next start");
        let old = vec![(2_000_000_000, "/d/check-target".into()), (1_500_000_000, "/d/worktrees/ann/target".into())];
        let l = builds(Ok("/tmp/collab-1/g-1".into()), (0, None, false), data, old);
        assert_eq!((l[1].what.as_str(), l[1].fix.as_str()), ("old builds in the data: 3.5 GB", "rm -rf /d/check-target /d/worktrees/ann/target"));
        // a path with a space or a quote stays one word
        let old = vec![(1, "/my data/check-target".into()), (1, "/d/it's/target".into())];
        let l = builds(Ok("/tmp/collab-1/g-1".into()), (0, None, false), data, old);
        assert_eq!(l[1].fix, r"rm -rf '/my data/check-target' '/d/it'\''s/target'");
    }

    #[test]
    fn doctor_sums_the_scratch_or_says_why_members_have_none() {
        use crate::cli::scratch::{Report, Row};
        use crate::platform::scratch::Entry;

        let row = |task, size, deletable| Row { entry: Entry { member: "ann".into(), task, path: "/x".into() }, state: String::new(), size, deletable };
        let report = |rows| Ok(Report { root: "/x".into(), rows, tasks_unavailable: false });
        let s = scratch(report(vec![row(None, Some(2_000), false), row(Some(1), Some(3_000_000), true)]));
        assert_eq!((s.what.as_str(), s.fix.as_str()), ("scratch: 3.0 MB, 3.0 MB can be deleted", "collab scratch --clean"));
        let s = scratch(report(vec![row(Some(1), None, false)]));
        assert_eq!((s.what.as_str(), s.fix.as_str()), ("scratch: over 0 B, 0 B can be deleted", ""));
        let s = scratch(Err("/tmp/collab-1000 belongs to another user".into()));
        assert!(matches!(s.mark, Mark::Warn) && s.what == "scratch: none for members (/tmp/collab-1000 belongs to another user)", "{}", s.what);
    }

    #[test]
    fn doctor_reports_repository_trust_without_showing_paths_or_commands() {
        use std::fs;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("private-repo");
        fs::create_dir(&root).unwrap();
        let mut paths = Paths::new(crate::platform::paths::canonical(&root).unwrap(), tmp.path().join("sock"));
        paths.data = tmp.path().join("data");
        assert_eq!(shown(&repository_trust(&paths)), "✓ Repository trust: no launch files");
        assert_eq!(submodule_skills(&root), None);
        fs::write(root.join(".gitmodules"), "").unwrap();
        let submodules = submodule_skills(&root).unwrap();
        assert_eq!(
            shown(&submodules),
            "! Repository trust: skills inside Git submodules are not checked → review their .claude/skills before you trust the repository"
        );
        fs::remove_file(root.join(".gitmodules")).unwrap();

        let tree = paths.data.join("worktrees/member");
        fs::create_dir_all(tree.join(".agents")).unwrap();
        let launcher = tree.join(".agents/hooks.json");
        fs::write(&launcher, r#"{"hooks":{"SessionStart":[{"command":"private-command"}]}}"#).unwrap();
        let not_trusted = "! Repository trust: not trusted → review at startup";
        assert_eq!(shown(&repository_trust(&paths)), not_trusted);
        let seen = antigravity::trust_sources(&tree, &[]).unwrap();
        trust::Records::approve(&paths, seen.into_iter().map(|snapshot| snapshot.key)).unwrap();
        assert_eq!(shown(&repository_trust(&paths)), "✓ Repository trust: trusted");
        fs::write(&launcher, "{}").unwrap();
        assert_eq!(shown(&repository_trust(&paths)), not_trusted);

        let unreadable = "! Repository trust: unreadable → check the trust record and launch files";
        fs::remove_file(&launcher).unwrap();
        fs::create_dir(&launcher).unwrap();
        assert_eq!(shown(&repository_trust(&paths)), unreadable);
        fs::remove_dir(&launcher).unwrap();
        fs::write(paths.data.join(trust::FILE), "invalid").unwrap();
        assert_eq!(shown(&repository_trust(&paths)), unreadable);
    }

    #[test]
    fn doctor_checks_mcp_definitions_without_calling_tools_or_printing_secrets() {
        use crate::mcp::fake::{echo, recorded, serve};

        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("mcp");
        let token = "fake-secret-token-7Qx";
        let (address, requests) = serve(recorded("call_json"));
        mcp_config::save(&dir, "current", &address, Some(token), &[echo()]).unwrap();
        let mut old = echo();
        old.description.push_str(" (old)");
        mcp_config::save(&dir, "outdated", &address, Some(token), &[old]).unwrap();
        mcp_config::save(&dir, "added", &address, None, &[]).unwrap();
        std::fs::write(dir.join("broken.json"), token).unwrap();
        let (redirect, redirected_requests) =
            serve(move |_| Some(format!("HTTP/1.1 307 X\r\nLocation: https://example.invalid/private/{token}\r\nContent-Length: 0\r\n\r\n").into_bytes()));
        mcp_config::save(&dir, "redirect", &redirect, Some(token), &[echo()]).unwrap();

        let lines = mcp_checks(Ok(&dir), &AtomicBool::new(false), Duration::from_secs(5));
        assert!(summary(&lines).is_ok());
        assert_eq!(
            lines.iter().map(shown).collect::<Vec<_>>(),
            [
                "! MCP added: tools changed; reapproval required",
                "! MCP broken: cannot read settings",
                "✓ MCP current: tools unchanged",
                "! MCP outdated: tools changed; reapproval required",
                "! MCP redirect: could not check tools",
            ]
        );
        let seen = requests.lock().unwrap();
        let methods: Vec<_> = seen.iter().map(|request| request.json()["method"].clone()).collect();
        assert_eq!(methods, ["initialize", "notifications/initialized", "tools/list"].repeat(3));
        let auth = format!("Bearer {token}");
        assert!(seen[..3].iter().all(|request| request.header("Authorization").is_none()));
        assert!(seen[3..].iter().all(|request| request.header("Authorization") == Some(auth.as_str())));
        assert_eq!(redirected_requests.lock().unwrap().len(), 1);
    }

    /// A tool whose definition the server changed loses its Always Allow
    /// approval, and doctor names it; a tool the server offers as approved
    /// keeps its approval.
    #[test]
    fn doctor_removes_the_always_allow_approval_of_a_changed_tool() {
        use crate::mcp::fake::{echo, recorded, serve};
        use crate::mcp_tools::{COLLAB, full_name, pin};

        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("mcp");
        let (address, _) = serve(recorded("call_json"));
        let mut old = echo();
        old.description.push_str(" (old)");
        let gone = crate::mcp::Tool { name: "gone".into(), description: "Gone.".into(), input_schema: serde_json::json!({"type": "object"}) };
        mcp_config::save(&dir, "changed", &address, None, std::slice::from_ref(&old)).unwrap();
        mcp_config::save(&dir, "kept", &address, None, &[echo(), gone]).unwrap();
        for (server, tool) in [("changed", &old), ("kept", &echo())] {
            let full = full_name(COLLAB, server, &tool.name);
            pin(&dir, "ann", COLLAB, &full, &tool.description, &tool.input_schema, &serde_json::json!({})).unwrap().save_approval(&dir).unwrap();
        }

        let lines = mcp_checks(Ok(&dir), &AtomicBool::new(false), Duration::from_secs(5));
        assert_eq!(
            lines.iter().map(shown).collect::<Vec<_>>(),
            [
                "! MCP changed: tools changed; reapproval required",
                "! MCP changed: removed the Always Allow approval for tool fixture_echo",
                "! MCP kept: tools changed; reapproval required",
            ]
        );
        let read = |server| mcp_config::read(&dir, server).unwrap().unwrap();
        assert!(read("changed").always_allowed_fingerprint(&old.name).is_none());
        assert!(read("kept").always_allows(&echo().name, &mcp_config::fingerprint(&echo())));
    }

    /// A local server's saved program is looked at, not started, and not
    /// looked for in PATH again.
    #[test]
    #[cfg(unix)]
    fn doctor_checks_a_local_servers_saved_program_without_starting_it() {
        use crate::mcp::fake::{ANSWER, local, peek, script};

        let f = local("", ANSWER);
        let gone = f.seen.path().join("gone");
        let args = script(f.seen.path(), "", ANSWER);
        std::fs::copy("/bin/sh", &gone).unwrap();
        mcp_config::save_stdio(&f.dir, "removed", gone.to_str().unwrap(), &args, &[], &[peek()]).unwrap();
        std::fs::remove_file(&gone).unwrap();
        // fits mcp__long__<tool> (57) for OpenAI members, not
        // mcp__collab__long__<tool> (65)
        let long = mcp::Tool { name: "p".repeat(46), ..peek() };
        mcp_config::save_stdio(&f.dir, "long", "/bin/sh", &args, &[], &[peek(), long]).unwrap();

        let lines = mcp_checks(Ok(&f.dir), &AtomicBool::new(false), Duration::from_secs(5));
        let too_long =
            format!("! MCP long: tool {} is not offered to Claude Code or Antigravity members → its full name is longer than 64 characters", "p".repeat(46));
        assert_eq!(
            lines.iter().map(shown).collect::<Vec<_>>(),
            [
                "✓ MCP local: program present",
                "✓ MCP long: program present",
                too_long.as_str(),
                "! MCP removed: program gone or cannot run; remove the server and add it again",
            ]
        );
        assert!(f.pids().is_empty());
    }

    #[cfg(unix)]
    fn fake_cli(dir: &Path, name: &str, body: &str) -> PathBuf {
        let exe = dir.join(name);
        // written by a shell of its own: had this process the file open, a
        // child another test forks meanwhile would hold it too, and running
        // it would fail with "text file busy"
        let script = format!("#!/bin/sh\n{body}\n");
        let new = exe.with_extension("new");
        let ok = Command::new("/bin/sh").args(["-c", "printf '%s' \"$1\" > \"$2\" && chmod 700 \"$2\"", "sh", &script]).arg(&new).status().unwrap();
        assert!(ok.success());
        // renamed: a run never sees it half written
        std::fs::rename(&new, &exe).unwrap();
        exe
    }

    #[cfg(unix)]
    fn fake_claude(dir: &Path, body: &str) -> PathBuf {
        fake_cli(dir, "claude", &format!("[ \"$*\" = 'auth status' ] || exit 2\n{body}"))
    }

    #[test]
    #[cfg(unix)]
    fn doctor_uses_only_the_antigravity_login_exit_code() {
        let missing = tempfile::tempdir().unwrap();
        std::fs::write(missing.path().join("agy"), "not executable").unwrap();
        assert!(agy_on_path(missing.path().as_os_str()).is_none());
        let (without_agy, start) = agy_checks(None, Duration::ZERO);
        assert_eq!(
            (&without_agy[..], start),
            (&[line(Mark::Warn, "agy: not found on PATH", antigravity::INSTALL_URL)][..], Start::Cannot(antigravity::INSTALL_URL))
        );
        assert!(
            summary(&provider_checks(claude(None, None, false), [chatgpt(Ok(true)), openai_key(Ok(false))], (without_agy, false), (Vec::new(), false))).is_ok()
        );
        let without_others = |agy| provider_checks(claude(None, None, false), [chatgpt(Ok(false)), openai_key(Ok(false))], agy, (Vec::new(), false));

        let dir = tempfile::tempdir().unwrap();
        let path = std::env::join_paths([missing.path(), dir.path()]).unwrap();
        let limit = Duration::from_secs(2);
        for (status, login) in [(0, "Antigravity: signed in"), (1, "Antigravity: not signed in")] {
            let exe = fake_cli(
                dir.path(),
                "agy",
                &format!(
                    "case \"$*\" in\n--version) printf '1.2.3\\n' ;;\n'login --status') printf 'PRIVATE_ACCOUNT\\n'; printf 'PRIVATE_ACCOUNT_ERR\\n' >&2; exit {status} ;;\n*) exit 2 ;;\nesac"
                ),
            );
            assert_eq!(agy_on_path(&path).as_deref(), Some(exe.as_path()));
            let (checks, start) = agy_checks(Some(&exe), limit);
            assert_eq!(checks[0], line(Mark::Ok, format!("agy: 1.2.3 at {}", exe.display()), ""));
            assert_eq!(checks[1], if status == 0 { line(Mark::Ok, login, "") } else { line(Mark::Warn, login, "agy login") });
            assert_eq!(start, if status == 0 { Start::Ready } else { Start::Cannot("agy login") });
            assert!(!format!("{checks:?}").contains("PRIVATE_ACCOUNT"));
            let unix = without_others((checks, start == Start::Ready));
            assert_eq!(unix[0].mark, if status == 0 { Mark::Warn } else { Mark::Bad });
            assert_eq!(summary(&unix).is_ok(), status == 0);
        }
        let exe = fake_cli(dir.path(), "agy", "[ \"$*\" = '--version' ] && { printf '1.2.3\\n'; exit; }; exec /bin/sleep 30");
        let (checks, start) = agy_checks(Some(&exe), Duration::from_millis(250));
        assert_eq!(checks[1], line(Mark::Warn, "Antigravity: could not check sign-in", "agy login --status"));
        assert_eq!(start, Start::Unknown("agy login --status"));
    }

    #[test]
    #[cfg(unix)]
    fn local_claude_probe_distinguishes_missing_signed_out_and_ready() {
        let dir = tempfile::tempdir().unwrap();
        let stop = AtomicBool::new(false);
        let check = |exe: &Path, key| probe(exe, key, Duration::from_secs(2), &stop);
        assert_eq!(check(&dir.path().join("claude"), true), ClaudeStatus::Missing);
        let exe = fake_claude(dir.path(), "printf '%s' '{\"loggedIn\":false}'; exit 1");
        assert_eq!(check(&exe, false), ClaudeStatus::SignInRequired);
        assert_eq!(check(&exe, true), ClaudeStatus::Ready);
        let exe = fake_claude(dir.path(), "printf '%s' '{\"loggedIn\":true}'");
        assert_eq!(check(&exe, false), ClaudeStatus::Ready);
        let exe = fake_claude(dir.path(), "printf '%s' '{}'");
        assert_eq!(check(&exe, false), ClaudeStatus::Unknown);
    }

    #[test]
    #[cfg(unix)]
    fn local_claude_probe_reaps_on_timeout_and_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        // the pid file appears whole or not at all
        let exe = fake_claude(dir.path(), "printf '%s' \"$$\" > \"${0%/*}/pid.new\"; mv \"${0%/*}/pid.new\" \"${0%/*}/pid\"; exec /bin/sleep 30");
        let stop = AtomicBool::new(true);
        assert_eq!(probe(&exe, false, Duration::from_secs(2), &stop), ClaudeStatus::Unknown);
        assert!(!pid_file.exists());
        stop.store(false, Ordering::Relaxed);
        let assert_gone = || {
            let pid = std::fs::read_to_string(&pid_file).unwrap().parse().unwrap();
            assert!(!crate::platform::proc::group_left(pid));
        };
        let start = Instant::now();
        assert_eq!(probe(&exe, false, Duration::from_millis(500), &stop), ClaudeStatus::Unknown);
        assert!(start.elapsed() < Duration::from_secs(2));
        // under load the timeout may kill the script before it writes its
        // pid: then no process of it was left to reap
        if pid_file.exists() {
            assert_gone();
            std::fs::remove_file(&pid_file).unwrap();
        }
        std::thread::scope(|scope| {
            // only the stop ends it; a loaded machine may start the script late
            let run = scope.spawn(|| probe(&exe, false, Duration::from_secs(30), &stop));
            let start = Instant::now();
            while !std::fs::read_to_string(&pid_file).is_ok_and(|s| !s.is_empty()) {
                assert!(start.elapsed() < Duration::from_secs(10));
                std::thread::sleep(Duration::from_millis(5));
            }
            let start = Instant::now();
            stop.store(true, Ordering::Relaxed);
            assert_eq!(run.join().unwrap(), ClaudeStatus::Unknown);
            assert!(start.elapsed() < Duration::from_secs(1));
            assert_gone();
        });
    }

    #[test]
    fn the_summary_names_the_blocker_and_counts_only_warnings() {
        let ok = |s: &str| Some((true, s.to_owned()));
        let signed = || ok(r#"{"loggedIn": true, "authMethod": "claude.ai"}"#);
        let openai = || [chatgpt(Ok(false)), openai_key(Ok(false))];
        let agy = || (vec![line(Mark::Warn, "agy: not found on PATH", "")], false);
        let dir = Path::new("/repo");
        // the lines a run gives: providers, then git and gh
        let run = |claude: Vec<Line>, committed: bool, gh_signed: Option<bool>| {
            let mut lines = provider_checks(claude, openai(), agy(), (Vec::new(), false));
            lines.extend(git(ok("git version 2.53.0"), committed, dir));
            lines.extend(gh(gh_signed.map(|_| (true, "gh version 2.80.0".to_owned())), gh_signed == Some(true)));
            summary(&lines)
        };
        let blocked = Err("no provider is ready, so no member can start. Fix one provider above.".to_owned());
        // no provider: the blocker, with or without a commit and gh
        assert_eq!(run(claude(None, None, false), false, None), blocked);
        assert_eq!(run(claude(ok("2.1.0"), Some((false, r#"{"loggedIn": false}"#.into())), false), true, Some(true)), blocked);
        // a provider: no commit and no gh only count, as do ChatGPT, the key and agy
        assert_eq!(run(claude(ok("2.1.0"), signed(), false), false, None), Ok("No startup blocker found. 5 warnings above.".into()));
        assert_eq!(run(claude(ok("2.1.0"), signed(), false), true, Some(false)), Ok("No startup blocker found. 4 warnings above.".into()));
        assert_eq!(summary(&[line(Mark::Ok, "git", ""), line(Mark::Warn, "gh: not found", "")]), Ok("No startup blocker found. 1 warning above.".into()));
        assert_eq!(summary(&[line(Mark::Ok, "git", "")]), Ok("No startup blocker found.".into()));
    }

    #[test]
    fn a_readable_others_endpoint_is_a_ready_provider_and_shows_no_secret() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("others");
        let none = || {
            let (lines, saved) = others_checks(Ok(home.path()));
            provider_checks(claude(None, None, false), [chatgpt(Ok(false)), openai_key(Ok(false))], (Vec::new(), false), (lines, !saved.is_empty()))
        };
        // nothing saved: no line, and today's blocker
        assert!(others_checks(Ok(home.path())).0.is_empty());
        assert_eq!(summary(&none()), Err("no provider is ready, so no member can start. Fix one provider above.".into()));
        // a file collab cannot read starts no member
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("broken.json"), r#"{"v":1,"url":"https://fake-host.example/v1","key":"fake-key-broken","models":[{"id":"m"#).unwrap();
        let (lines, saved) = others_checks(Ok(home.path()));
        assert!(saved.is_empty());
        assert_eq!(lines, [line(Mark::Warn, "Others broken: the endpoint's file is not valid (line 1, column 86).", "/login others")]);
        assert!(summary(&none()).is_err());
        // a readable one starts a member: Claude Code's ✗ becomes a warning
        let file = r#"{"v":1,"url":"https://fake-host.example/v1","key":"fake-key-local","models":[{"id":"m1","name":"M1"},{"id":"m2","name":"M2"}]}"#;
        std::fs::write(dir.join("local.json"), file).unwrap();
        let (lines, saved) = others_checks(Ok(home.path()));
        assert_eq!(saved, ["local"]);
        assert_eq!(lines[1], line(Mark::Ok, "Others local: saved, 2 models (not checked)", ""));
        let all = none();
        assert!(all.iter().all(|l| l.mark != Mark::Bad), "{all:?}");
        assert!(summary(&all).is_ok());
        let shown: String = all.iter().map(shown).collect();
        for secret in ["fake-key", "fake-host", "m1", "M1"] {
            assert!(!shown.contains(secret), "{secret} in {shown}");
        }
        // no home: no line, no provider
        assert_eq!(others_checks(Err(&io::Error::other("no HOME"))), (Vec::new(), Vec::new()));
    }

    /// A group saved at a new temporary root, with these members and picks.
    fn group(members: Option<&[&str]>, picks: &[(&str, &str)]) -> (tempfile::TempDir, Paths) {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::new(root.path().to_owned(), root.path().join("sock"));
        std::fs::create_dir_all(&paths.data).unwrap();
        if let Some(m) = members {
            paths.keep_members(&m.iter().map(|n| n.to_string()).collect::<Vec<_>>()).unwrap();
        }
        paths.keep_picks(picks.iter().map(|&(n, m)| (n, Some(m), None))).unwrap();
        (root, paths)
    }

    fn starts(claude: Start, openai: Start, agy: Start, others: &[&str]) -> Starts {
        Starts { claude, openai, agy, others: others.iter().map(|s| s.to_string()).collect() }
    }

    #[test]
    fn a_group_of_signed_out_claude_members_cannot_start_though_openai_is_ready() {
        let (_root, paths) = group(Some(&["ann", "ben"]), &[]);
        let signed_out = || claude(Some((true, "2.1.0".into())), Some((false, r#"{"loggedIn": false}"#.into())), false);
        let providers = || provider_checks(signed_out(), [chatgpt(Ok(true)), openai_key(Ok(false))], (Vec::new(), false), (Vec::new(), false));
        // the providers alone: the unused OpenAI sign-in hid the blocker
        assert_eq!(summary(&providers()), Ok("No startup blocker found. 2 warnings above.".into()));
        let s = starts(claude_start(signed(Some(r#"{"loggedIn": false}"#), false)), Start::Ready, Start::Cannot("agy login"), &[]);
        let lines = with_members(providers(), members(&paths, &s));
        let shown: Vec<String> = lines.iter().map(shown).collect();
        assert_eq!(
            shown,
            [
                "✓ claude 2.1.0",
                "! claude: not signed in → claude auth login",
                "✓ ChatGPT: signed in",
                "! OpenAI API key: not configured → collab login openai --api-key or set OPENAI_API_KEY",
                "✗ @ann (Claude Code): cannot start → claude auth login",
                "✗ @ben (Claude Code): cannot start → claude auth login",
            ]
        );
        assert_eq!(summary(&lines), Err("No member can start. Fix a line marked ✗ above.".into()));
    }

    #[test]
    fn each_member_runs_on_the_provider_its_pick_names() {
        let (_root, paths) = group(
            Some(&["ann", "ben", "cem", "dan", "eve", "fay", "gus"]),
            &[
                ("ben", "openai/gpt-5.5"),
                ("cem", "google/gemini-3-pro"),
                ("dan", "others/local/m"),
                ("eve", "others/gone/m"),
                ("fay", "codex/gpt-5"),
                ("gus", "others/local/unlisted"),
            ],
        );
        let names = |s: &Starts| members(&paths, s).iter().map(shown).collect::<Vec<_>>();
        // every provider ready; a model the endpoint does not list goes on
        let ready = starts(Start::Ready, Start::Ready, Start::Ready, &["local"]);
        assert_eq!(
            names(&ready),
            [
                "✓ @ann (Claude Code): ready",
                "✓ @ben (OpenAI): ready",
                "✓ @cem (Antigravity): ready",
                "✓ @dan (Others, local): ready",
                "✗ @eve (Others, gone): cannot start → /login others",
                "! @fay (Codex wrapper): cannot tell → restart collab",
                "✓ @gus (Others, local): ready",
            ]
        );
        // each provider's other states, with the provider line's fix
        let cannot = starts(Start::Cannot(INSTALL_CLAUDE), Start::Cannot(LOGIN_OPENAI), Start::Cannot(antigravity::INSTALL_URL), &[]);
        let n = names(&cannot);
        assert_eq!(n[0], format!("✗ @ann (Claude Code): cannot start → {INSTALL_CLAUDE}"));
        assert_eq!(n[1], "✗ @ben (OpenAI): cannot start → collab login openai");
        assert_eq!(n[2], format!("✗ @cem (Antigravity): cannot start → {}", antigravity::INSTALL_URL));
        assert_eq!(n[3], "✗ @dan (Others, local): cannot start → /login others");
        assert_eq!(n[5], "! @fay (Codex wrapper): cannot tell → collab login openai");
        let unknown = starts(Start::Unknown("claude auth status"), Start::Unknown(LOGIN_OPENAI), Start::Unknown("agy login --status"), &["local"]);
        let n = names(&unknown);
        assert_eq!(
            &n[..3],
            [
                "! @ann (Claude Code): cannot tell → claude auth status",
                "! @ben (OpenAI): cannot tell → collab login openai",
                "! @cem (Antigravity): cannot tell → agy login --status"
            ]
        );
        assert!(n.iter().all(|l| !l.contains("doctor")), "{n:?}");
    }

    #[test]
    fn each_provider_state_maps_to_a_start() {
        assert_eq!(claude_start(ClaudeStatus::Missing), Start::Cannot(INSTALL_CLAUDE));
        assert_eq!(claude_start(signed(Some(r#"{"loggedIn": false}"#), false)), Start::Cannot("claude auth login"));
        assert_eq!(claude_start(signed(Some(r#"{"loggedIn": false}"#), true)), Start::Ready);
        assert_eq!(claude_start(signed(Some(r#"{"loggedIn": true}"#), false)), Start::Ready);
        assert_eq!(claude_start(signed(None, false)), Start::Unknown("claude auth status"));
        use provider::Access;
        assert_eq!(openai_start(false, || Access::Plan), Start::Ready);
        assert_eq!(openai_start(false, || Access::Api(None)), Start::Ready);
        assert_eq!(openai_start(false, || Access::Missing), Start::Cannot(LOGIN_OPENAI));
        assert_eq!(openai_start(false, || Access::Unavailable), Start::Unknown(LOGIN_OPENAI));
        assert_eq!(openai_start(true, || unreachable!("a fake service's token needs no sign-in")), Start::Ready);
    }

    #[test]
    fn the_last_line_follows_from_the_members() {
        let ready = starts(Start::Ready, Start::Cannot(LOGIN_OPENAI), Start::Unknown("agy login --status"), &[]);
        // no members file: the members a start runs, on Claude Code
        let (_root, paths) = group(None, &[("bob", "openai/gpt-5.5"), ("carol", "google/gemini-3-pro")]);
        let lines = with_members(vec![line(Mark::Warn, "gh: not found", "")], members(&paths, &ready));
        assert_eq!(lines.iter().filter_map(|l| l.who.as_deref()).collect::<Vec<_>>(), ["alice", "bob", "carol"]);
        assert_eq!(summary(&lines), Ok("1 of 3 members cannot start: @bob. 2 warnings above.".into()));
        // no state read: warnings, and no blocker
        let unknown = starts(Start::Unknown("claude auth status"), Start::Unknown(LOGIN_OPENAI), Start::Unknown("agy login --status"), &[]);
        let lines = with_members(Vec::new(), members(&paths, &unknown));
        assert_eq!(summary(&lines), Ok("No startup blocker found. 3 warnings above.".into()));
        // a lone member left on the codex wrapper: OpenAI ready or not, no
        // start is sure, and none is ruled out
        let (_root, fay) = group(Some(&["fay"]), &[("fay", "codex/gpt-5")]);
        for openai in [Start::Ready, Start::Cannot(LOGIN_OPENAI)] {
            let s = starts(Start::Ready, openai, Start::Ready, &[]);
            assert_eq!(summary(&with_members(Vec::new(), members(&fay, &s))), Ok("No startup blocker found. 1 warning above.".into()));
        }
        // no group: no member line, and the providers decide
        let (_root, none) = group(None, &[]);
        std::fs::remove_dir_all(&none.data).unwrap();
        assert!(members(&none, &ready).is_empty());
    }

    #[test]
    fn each_check_says_what_it_found_and_the_fix() {
        let ok = |s: &str| Some((true, s.to_owned()));
        // Claude Code: there and signed in; not signed in; not there
        let signed = r#"{"loggedIn": true, "authMethod": "claude.ai"}"#;
        let lines: Vec<String> = claude(ok("2.1.0 (Claude Code)\n"), ok(signed), false).iter().map(shown).collect();
        assert_eq!(lines, ["✓ claude 2.1.0 (Claude Code)", "✓ claude: signed in (claude.ai)"]);
        let out = claude(ok("2.1.0"), Some((false, r#"{"loggedIn": false}"#.into())), false);
        assert_eq!(shown(&out[1]), "✗ claude: not signed in → claude auth login");
        // signed out on an API key still runs
        assert_eq!(claude(ok("2.1.0"), Some((false, r#"{"loggedIn": false}"#.into())), true)[1].mark, Mark::Warn);
        assert_eq!(claude(ok("2.1.0"), Some((false, "error".into())), false)[1].mark, Mark::Warn);
        let none = claude(None, None, false);
        assert!(none.len() == 1 && none[0].mark == Mark::Bad && none[0].fix.contains("npm install"));
        // ChatGPT: signed in; not signed in; not readable
        assert_eq!(shown(&chatgpt(Ok(true))), "✓ ChatGPT: signed in");
        assert_eq!(shown(&chatgpt(Ok(false))), "! ChatGPT: not signed in → collab login openai");
        assert_eq!(chatgpt(Err("denied".into())).mark, Mark::Warn);
        // git: a repository, or not; gh: signed in or not, or not there
        assert_eq!(git(ok("git version 2.53.0"), true, Path::new("/r"))[1].mark, Mark::Ok);
        let bare = git(ok("git version 2.53.0"), false, Path::new("/r"));
        assert!(bare[1].mark == Mark::Warn && bare[1].fix.starts_with("git init"));
        assert_eq!(gh(ok("gh version 2.106.0 (2026-11-25)\nhttps://…"), false)[1].fix, "gh auth login");
        assert_eq!(gh(None, false)[0].mark, Mark::Warn);
        // the release: newest, older, or offline; never one that stops collab
        let now = update::current();
        assert_eq!(version(Ok(Some(now)), true).mark, Mark::Ok);
        let newer = version(Ok(Some((now.0, now.1, now.2 + 1))), true);
        assert!(newer.mark == Mark::Warn && newer.fix == "collab update");
        assert!(version(Ok(None), false).what.contains("does not update itself"));
        assert_eq!(version(Err("offline".into()), true).mark, Mark::Warn);
    }

    #[test]
    fn a_large_session_env_collab_cannot_shorten_is_said() {
        let config = tempfile::tempdir().unwrap();
        let session = |id: &str, text: &str| {
            let d = config.path().join("session-env").join(id);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("sessionstart-hook-0.sh"), text).unwrap();
        };
        let configs = [config.path().to_owned()];
        assert_eq!(session_env(&[]).what, "Claude Code session env: no large files");
        session("small", "export A='1'\n");
        assert_eq!(session_env(&configs).mark, Mark::Ok);
        session("plain", &"export A='1'\n".repeat(6000));
        let l = session_env(&configs);
        if cfg!(windows) {
            // there collab shortens nothing
            assert_eq!(l.mark, Mark::Warn);
        } else {
            assert_eq!((l.mark, l.what.as_str()), (Mark::Ok, "Claude Code session env: 1 over 64 KiB; collab shortens a member's at its next start"));
        }
        // one plain value of 80 KiB: nothing to shorten, it stays large
        // (80 KiB is over plain's 76 KiB, which Windows does not shorten)
        session("one", &format!("export A='{}'\n", "x".repeat(80 << 10)));
        let l = session_env(&configs);
        assert!(l.mark == Mark::Warn && l.what.contains("one (80 KiB) stays large") && l.fix.contains("/clear"), "{l:?}");
        session("stuck", &"export PATH=\"$PATH:/x\"\n".repeat(4000));
        let l = session_env(&configs);
        assert!(l.mark == Mark::Warn && l.what.contains("stuck (89 KiB) stays large"), "{l:?}");
        // a member's own config directory is looked at too
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().into(), dir.path().join("sock"));
        std::fs::create_dir_all(paths.data.join("env")).unwrap();
        std::fs::write(paths.data.join("env").join("ann"), format!("CLAUDE_CONFIG_DIR={}\n", config.path().display())).unwrap();
        assert!(claude::session_env::configs(&paths).contains(&config.path().to_owned()));
    }

    #[test]
    #[cfg(unix)]
    fn data_open_to_others_is_said() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().join("d");
        assert!(data(&d).what.ends_with("(made on the first run)"));
        std::fs::create_dir(&d).unwrap();
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(data(&d).mark, Mark::Warn);
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(data(&d).mark, Mark::Ok);
    }

    #[test]
    fn the_database_says_its_size_and_each_tables_rows() {
        // collab does not run: doctor counts on the database itself
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().into(), dir.path().join("sock"));
        {
            let db = stoolap::Database::open(&paths.dsn).unwrap();
            crate::store::init_schema(&db).unwrap();
            db.execute("INSERT INTO messages (id, author, kind, body) VALUES (1, 'robin', 'say', 'hi')", ()).unwrap();
        }
        let r = rows(table_rows(&paths, false));
        assert_eq!(r.mark, Mark::Ok);
        assert!(r.what.starts_with("rows: ") && r.what.contains("messages 1") && r.what.contains("tasks 0"), "{}", r.what);
        // a backup of the rename is named apart; no word says a size frees
        std::fs::create_dir(paths.data.join("openai-rename-backup-1")).unwrap();
        std::fs::write(paths.data.join("openai-rename-backup-1/f"), [0; 2048]).unwrap();
        let s = size(&paths.data).what;
        assert!(s.starts_with("database: ") && s.contains(" on disk: tables ") && s.contains(", WAL ") && s.contains(", snapshots "), "{s}");
        assert!(s.ends_with("; backup openai-rename-backup-1: 2 KB") && !s.contains("free"), "{s}");
        // a collab from before the command, and one that fails
        assert_eq!(rows(Err("no command \"tables\"".into())).what, "rows: the collab that runs here is older and does not count them");
        assert_eq!(rows(Err("locked".into())).mark, Mark::Warn);
        assert_eq!((sized(512), sized(64 << 10), sized(11 << 20)), ("512 B".into(), "64 KB".into(), "11.0 MB".into()));
    }

    #[cfg(unix)]
    #[test]
    fn a_part_it_cannot_read_is_a_warning_not_zero_bytes() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("db/volumes")).unwrap();
        let backup = dir.path().join("openai-rename-backup-1");
        std::fs::create_dir(&backup).unwrap();
        std::fs::write(backup.join("f"), [0; 2048]).unwrap();
        std::fs::set_permissions(&backup, std::fs::Permissions::from_mode(0o000)).unwrap();
        let unreadable = std::fs::read_dir(&backup).is_err(); // root reads it anyway
        let s = size(dir.path());
        std::fs::set_permissions(&backup, std::fs::Permissions::from_mode(0o700)).unwrap();
        if unreadable {
            assert_eq!(s.mark, Mark::Warn, "{}", s.what);
            assert!(s.what.starts_with("database: size not measured: ") && s.what.contains("openai-rename-backup-1"), "{}", s.what);
        }
        // a WAL or snapshots directory that is not there has no bytes
        let s = size(dir.path());
        assert_eq!(s.mark, Mark::Ok, "{}", s.what);
        assert!(s.what.contains("WAL 0 B, snapshots 0 B"), "{}", s.what);
    }
}
