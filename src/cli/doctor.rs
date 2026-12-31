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
use std::sync::atomic::AtomicBool;
#[cfg(all(test, unix))]
use std::sync::atomic::Ordering;
use std::time::Duration;
#[cfg(all(test, unix))]
use std::time::Instant;

use super::mcp_server;
#[cfg(all(test, unix))]
use crate::harness::claude::probe;
use crate::harness::claude::{ClaudeStatus, claude_auth, signed};
use crate::harness::{antigravity, claude, others, provider};
use crate::platform::paths::Paths;
use crate::platform::scratch::{FreeSpace, free_space};
use crate::runtime::member::sign_in::Provider;
use crate::{mcp, mcp_config, settings_paths, trust, update};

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
    let mut out = Vec::new();
    for n in paths.members() {
        let model = paths.picks(&n).0;
        out.push(member(&n, model.as_deref(), starts));
    }
    out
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
    let account = Provider::group_account();
    let openai = [chatgpt(account.ready()), openai_key(account.key_configured())];
    let agy = std::env::var_os("PATH").and_then(|path| agy_on_path(&path));
    let (agy, agy_start) = agy_checks(agy.as_deref(), Duration::from_secs(5));
    let (others, saved) = others_checks(crate::platform::paths::collab_home().as_deref());
    let starts = Starts {
        claude: claude_start(claude_status),
        openai: openai_start(crate::harness::openai::auth::token_given(), || Provider::Codex.access()),
        agy: agy_start,
        others: saved,
    };
    let providers = provider_checks(claude, openai, (agy, agy_start == Start::Ready), (others, !starts.others.is_empty()));
    let mut lines = with_members(providers, members(&paths, &starts));
    lines.push(session_env(&claude::session_env::configs(&paths)));
    lines.push(repository_trust(&paths));
    lines.extend(submodule_skills(root));
    lines.extend(mcp_checks(settings_paths::mcp_directory().as_deref(), &AtomicBool::new(false), Duration::from_secs(5)));
    lines.extend(git(output("git", &["--version"], None), output("git", &["rev-parse", "--verify", "HEAD"], Some(root)).is_some_and(|o| o.0), root));
    lines.extend(gh(output("gh", &["--version"], None), output("gh", &["auth", "status"], None).is_some_and(|o| o.0)));
    lines.push(if crate::platform::run::container() {
        line(Mark::Ok, format!("collab {}: {}", update::shown(update::current()), update::IN_CONTAINER), "")
    } else {
        version(update::latest(), update::automatic())
    });
    lines.push(data(&paths.data));
    let report = super::scratch::report(&paths, std::time::Instant::now() + Duration::from_secs(10));
    let free = report.as_ref().ok().and_then(|r| free_space(&r.root));
    lines.push(scratch(report, free));
    if let Some(setting) = crate::platform::scratch::build_root(&paths.data) {
        let until = std::time::Instant::now() + Duration::from_secs(10);
        let size = |d: &Path| crate::platform::scratch::size(d, false, until, || false);
        let old = disk_builds(&paths.data).into_iter().filter_map(|d| Some((size(&d)?, d))).filter(|(n, _)| *n > 0);
        let room = setting.as_ref().ok().map(|root| (build_bytes(root, until), free_space(root)));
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
    let long = tools.iter().filter(|t| !mcp::fits(mcp::COLLAB, name, &t.name));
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
    std::env::split_paths(path).filter_map(|dir| std::path::absolute(dir.join(&name)).ok()).find(|exe| crate::platform::files::runnable(exe))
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
    match std::fs::metadata(dir) {
        Err(_) => line(Mark::Ok, format!("data: {} (made on the first run)", dir.display()), ""),
        // On Windows a directory under the user's profile is the user's alone.
        Ok(m) if crate::platform::files::has_mode_bits(&m, 0o077) => line(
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
fn scratch(report: Result<super::scratch::Report, String>, free: Option<FreeSpace>) -> Line {
    use crate::platform::scratch::{bytes, free_text, low_space};
    match report {
        Ok(r) if r.tasks_unavailable => line(Mark::Warn, "scratch: cannot read the task states; no scratch directories can be deleted", ""),
        Ok(r) => {
            let some = if r.rows.iter().any(|row| row.size.is_none()) { "over " } else { "" };
            let mut what = format!("scratch: {some}{}, {} can be deleted", bytes(r.total()), bytes(r.deletable()));
            if free.is_some_and(|space| low_space(space.bytes)) {
                what.push_str(&format!("; {}", free_text(free)));
                return line(Mark::Warn, what, "collab scratch");
            }
            let fix = if r.deletable() > 0 { "collab scratch --clean" } else { "" };
            line(Mark::Ok, what, fix)
        }
        Err(why) => line(Mark::Warn, format!("scratch: none for members ({why})"), "remove or fix that path, then restart collab"),
    }
}

/// The builds that stay in the data, on its drive, once build-dir moves
/// them: main's, the check's and each worktree's.
fn disk_builds(data: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![data.join("main").join("target"), data.join("check-target")];
    if let Ok(list) = std::fs::read_dir(data.join("worktrees")) {
        dirs.extend(list.flatten().map(|d| d.path()).filter(|d| d.is_dir()).map(|d| d.join("target")));
    }
    dirs.sort();
    dirs
}

/// Where builds go with a build-dir file: there, or the reason they stay
/// in the data. There, `room` is the bytes its builds hold and its free
/// space. Then the old builds (bytes, path) left in the data, which
/// collab does not delete on its own.
fn builds(setting: Result<PathBuf, String>, room: (u64, Option<FreeSpace>), data: &Path, old: Vec<(u64, PathBuf)>) -> Vec<Line> {
    use crate::platform::scratch::{bytes, free_text, low_space};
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
    let free = room.1.map_or_else(String::new, |space| format!(", {}", free_text(Some(space))));
    let what = format!("builds: in {}, {} there{free}; a member uses build-dir from its next start", root.display(), bytes(room.0));
    let mut lines = vec![if room.1.is_some_and(|space| low_space(space.bytes)) { line(Mark::Warn, what, "collab scratch") } else { line(Mark::Ok, what, "") }];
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
mod tests;
