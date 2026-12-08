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

use std::io::{self, Read, Seek};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::paths::Paths;
use crate::update;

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
}

fn line(mark: Mark, what: impl Into<String>, fix: impl Into<String>) -> Line {
    Line { mark, what: what.into(), fix: fix.into() }
}

/// Checks the project in `dir` and prints a line a check; false when one
/// stops collab.
pub fn run(dir: &Path) -> std::io::Result<bool> {
    let paths = Paths::near(dir)?;
    let root = paths.root.as_path();
    let key = std::env::var_os("ANTHROPIC_API_KEY").is_some_and(|k| !k.is_empty());
    // found off PATH, its version line says where
    let exe = crate::paths::claude();
    let off_path = exe.as_os_str() != "claude";
    let v = output(&exe, &["--version"], None).map(|(ok, v)| if off_path { (ok, format!("{} at {}", first(&v), exe.display())) } else { (ok, v) });
    let mut lines = claude(v, output(&exe, &["auth", "status"], None), key);
    // only auth_mode is read from it, never the tokens
    let codex_home = std::env::var_os("CODEX_HOME").map(std::path::PathBuf::from).or_else(|| std::env::home_dir().map(|h| h.join(".codex")));
    let mode = codex_home.and_then(|h| std::fs::read_to_string(h.join("auth.json")).ok()).and_then(|a| auth_mode(&a));
    lines.extend(codex(output("codex", &["--version"], None), mode));
    lines.extend(git(output("git", &["--version"], None), output("git", &["rev-parse", "--verify", "HEAD"], Some(root)).is_some_and(|o| o.0), root));
    lines.extend(gh(output("gh", &["--version"], None), output("gh", &["auth", "status"], None).is_some_and(|o| o.0)));
    lines.push(version(update::latest(), update::automatic()));
    lines.push(data(&paths.data));
    lines.push(running(&paths.sock, crate::ipc::connect(&paths.sock).is_ok()));
    for l in &lines {
        println!("{}", shown(l));
    }
    Ok(lines.iter().all(|l| l.mark != Mark::Bad))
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
    probe(&crate::paths::claude(), key, Duration::from_secs(2), stop)
}

fn probe(exe: &Path, key: bool, timeout: Duration, stop: &AtomicBool) -> ClaudeStatus {
    if stop.load(Ordering::Relaxed) {
        return ClaudeStatus::Unknown;
    }
    match auth_status(exe, Instant::now() + timeout, stop) {
        Ok(Some(status)) => match (claude_auth(Some(&status)), key) {
            (Some((true, _)), _) | (_, true) => ClaudeStatus::Ready,
            (Some((false, _)), false) => ClaudeStatus::SignInRequired,
            (None, false) => ClaudeStatus::Unknown,
        },
        Ok(None) => ClaudeStatus::Missing,
        Err(_) => ClaudeStatus::Unknown,
    }
}

fn auth_status(exe: &Path, deadline: Instant, stop: &AtomicBool) -> io::Result<Option<String>> {
    // A file cannot block waiting for an inherited stdout pipe to close.
    let mut stdout = tempfile::tempfile()?;
    let mut cmd = Command::new(exe);
    cmd.args(["auth", "status"]).stdin(Stdio::null()).stderr(Stdio::null()).stdout(stdout.try_clone()?);
    let mut child = match crate::proc::spawn_tied(&mut cmd) {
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
    let _ = crate::proc::kill_group(pid);
    let _ = child.wait();
    crate::proc::ended(pid);
    result?;
    stdout.rewind()?;
    let mut text = String::new();
    stdout.take(8192).read_to_string(&mut text)?;
    Ok(Some(text))
}

fn claude_auth(auth: Option<&str>) -> Option<(bool, Option<String>)> {
    let json: serde_json::Value = serde_json::from_str(auth?).ok()?;
    Some((json["loggedIn"].as_bool()?, json["authMethod"].as_str().map(str::to_owned)))
}

/// Claude Code, which every member is, and whether it is signed in; with
/// `key` (ANTHROPIC_API_KEY set) it runs signed out too.
fn claude(version: Option<(bool, String)>, auth: Option<(bool, String)>, key: bool) -> Vec<Line> {
    let Some((_, v)) = version else {
        return vec![line(Mark::Bad, "claude: not found", "install Claude Code: npm install -g @anthropic-ai/claude-code")];
    };
    let auth = match claude_auth(auth.as_ref().map(|(_, a)| a.as_str())) {
        Some((true, method)) => line(Mark::Ok, format!("claude: signed in ({})", method.as_deref().unwrap_or("?")), ""),
        Some((false, _)) if key => line(Mark::Warn, "claude: not signed in: it runs on ANTHROPIC_API_KEY", "claude auth login"),
        Some((false, _)) => line(Mark::Bad, "claude: not signed in", "claude auth login"),
        None => line(Mark::Warn, "claude: could not tell whether it is signed in", "claude auth status"),
    };
    vec![line(Mark::Ok, format!("claude {}", first(&v)), ""), auth]
}

/// How codex is signed in ("chatgpt", "apikey"), from its auth.json.
fn auth_mode(json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    v["auth_mode"].as_str().filter(|m| !m.is_empty()).map(str::to_owned)
}

/// The codex CLI, which only a Codex member needs, and how it is signed in.
fn codex(version: Option<(bool, String)>, mode: Option<String>) -> Vec<Line> {
    let Some((_, v)) = version else {
        return vec![line(Mark::Warn, "codex: not found: members can only be Claude Code", "install it: npm install -g @openai/codex")];
    };
    let auth = match mode {
        Some(m) => line(Mark::Ok, format!("codex: signed in ({m})"), ""),
        None => line(Mark::Warn, "codex: not signed in: a Codex member cannot start", "codex login"),
    };
    vec![line(Mark::Ok, first(&v).to_owned(), ""), auth]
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

    #[cfg(unix)]
    fn fake_claude(dir: &Path, body: &str) -> std::path::PathBuf {
        let exe = dir.join("claude");
        // written by a shell of its own: had this process the file open, a
        // child another test forks meanwhile would hold it too, and running
        // it would fail with "text file busy" (task 979)
        let script = format!("#!/bin/sh\n[ \"$*\" = 'auth status' ] || exit 2\n{body}\n");
        let new = dir.join("claude.new");
        let ok = Command::new("/bin/sh").args(["-c", "printf '%s' \"$1\" > \"$2\" && chmod 700 \"$2\"", "sh", &script]).arg(&new).status().unwrap();
        assert!(ok.success());
        // renamed: a run never sees it half written
        std::fs::rename(&new, &exe).unwrap();
        exe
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
            assert!(!crate::proc::group_left(pid));
        };
        let start = Instant::now();
        assert_eq!(probe(&exe, false, Duration::from_millis(500), &stop), ClaudeStatus::Unknown);
        assert!(start.elapsed() < Duration::from_secs(2));
        // under load the timeout may kill the script before it writes its
        // pid (task 979): then no process of it was left to reap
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
        // codex: signed in from auth.json's auth_mode; not signed in; not there
        let mode = auth_mode(r#"{"auth_mode": "chatgpt", "tokens": {"id_token": "x"}}"#);
        assert_eq!(codex(ok("codex-cli 0.172.0\n"), mode).iter().map(shown).collect::<Vec<_>>(), ["✓ codex-cli 0.172.0", "✓ codex: signed in (chatgpt)"]);
        assert_eq!(auth_mode(r#"{"OPENAI_API_KEY": null}"#), None);
        assert_eq!(auth_mode("not json"), None);
        assert_eq!(shown(&codex(ok("codex-cli 0.172.0"), None)[1]), "! codex: not signed in: a Codex member cannot start → codex login");
        assert_eq!(codex(None, None)[0].mark, Mark::Warn);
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
}
