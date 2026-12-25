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

//! A directory with no git commit: each member works in it, and its commits
//! reach the branch before a review. Asked before the first member starts:
//! collab makes an empty first commit, or the members share the directory.

use std::io::{self, Read as _};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tern_sdk::{Input, ui};

use super::key::{KeyCode, KeyEvent, KeyModifiers};
use super::trust::StopCommand;
use super::tsp::{Head, Msg, StartDialog, StartInput, StartNotice, StartScreen, keyed};
use crate::platform::git as platform_git;
use crate::platform::paths::{Paths, SHARED};
use crate::platform::proc;

pub(crate) mod identity;

pub(crate) const TICK: Duration = Duration::from_millis(50);
const CANCELLED: &str = "Cancelled.";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    Create,
    Shared,
    Exit,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Action {
    Create,
    Check,
    Install,
    Shared,
    /// Esc: stops the commit, or exits when none is made.
    Cancel,
    Exit,
    Redraw,
    Message,
}

/// What the root lacks for the members' worktrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Missing {
    Git,
    Repository,
    Commit,
}

impl Missing {
    pub(crate) fn said(self, root: &Path) -> String {
        match self {
            Self::Git => "Git is not available.".into(),
            Self::Repository => format!("{} is not a git repository.", root.display()),
            Self::Commit => format!("{} has no git commit yet.", root.display()),
        }
    }

    /// Why a start with nobody to ask ends here.
    pub(crate) fn unanswered(self, root: &Path) -> String {
        format!("{} Start Collab in a terminal to choose how to go on.", self.said(root))
    }

    /// What the first choice makes, in one line.
    fn needs(self) -> &'static str {
        match self {
            Self::Git => "Install Git, then check again.",
            Self::Repository => "That needs a git repository and an empty first commit.",
            Self::Commit => "That needs an empty first commit, with your git name.",
        }
    }

    pub(crate) fn create(self) -> &'static str {
        match self {
            Self::Git => "Check again",
            Self::Repository => "Create a git repository and the first commit",
            Self::Commit => "Create the first commit",
        }
    }

    pub(crate) fn title(self) -> &'static str {
        if self == Self::Git { "Git is not available." } else { "Create the first commit" }
    }
}

// One short sentence per line, each within the branded column.
const WHY: &str = "Each member works on a branch; you review every merge.";
const UNTRACKED: &str = "Members see only the files you commit.";
pub(crate) const SHARE: &str = "Use shared directory";
/// What the shared choice gives up, said beside it.
pub(crate) const SHARED_NOTE: &str = "In the shared directory, members commit unreviewed.";
/// What the root lacks, if the person has not already chosen shared work.
pub(super) fn needed_stoppable(paths: &Paths, stop: &AtomicBool) -> io::Result<Option<Missing>> {
    check_stop(stop)?;
    let mut run = |cmd: &mut Command| run_git(cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()), stop).map(|(status, _, _)| status);
    let missing = needed_with(paths, platform_git::apple_git_shim(), &mut run)?;
    check_stop(stop)?;
    Ok(missing)
}

pub fn needed(paths: &Paths) -> Option<Missing> {
    needed_stoppable(paths, &AtomicBool::new(false)).unwrap_or_default()
}

fn needed_with(paths: &Paths, apple_shim: bool, mut run: impl FnMut(&mut Command) -> io::Result<ExitStatus>) -> io::Result<Option<Missing>> {
    if paths.shared() {
        return Ok(None);
    }
    if apple_shim && !run(&mut platform_git::tools_probe())?.success() {
        return Ok(Some(Missing::Git));
    }
    let mut git = |args: &[&str]| run(Command::new("git").arg("-C").arg(&paths.root).args(args));
    match git(&["rev-parse", "--verify", "HEAD"]) {
        Ok(status) if status.success() => return Ok(None),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Some(Missing::Git)),
        Err(e) => return Err(e),
        Ok(_) => {}
    }
    Ok(Some(if git(&["rev-parse", "--git-dir"])?.success() { Missing::Commit } else { Missing::Repository }))
}

/// Whether the root has files the first commit leaves out.
fn untracked(root: &Path, missing: Missing, stop: &AtomicBool) -> io::Result<bool> {
    if missing == Missing::Git {
        return Ok(false);
    }
    if missing == Missing::Repository {
        return Ok(std::fs::read_dir(root).is_ok_and(|mut d| d.next().is_some()));
    }
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(root).args(["status", "--porcelain", "--untracked-files=normal"]);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    match run_git(&mut cmd, stop) {
        Err(e) if e.kind() == io::ErrorKind::Interrupted => Err(e),
        result => Ok(result.is_ok_and(|(_, out, _)| !out.is_empty())),
    }
}

/// git `args` in `root`, its stdin closed, in a process group of its own
/// that `stop` kills: what it printed, or its error as git wrote it.
fn git(root: &Path, args: &[&str], stop: &AtomicBool) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(root).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let (status, out, said) =
        run_git(&mut cmd, stop).map_err(|e| if e.kind() == io::ErrorKind::Interrupted { CANCELLED.into() } else { format!("git: {e}") })?;
    if status.success() {
        return Ok(out.trim().to_owned());
    }
    let said = said.trim();
    Err(if said.is_empty() { format!("git {} failed.", args.join(" ")) } else { said.to_owned() })
}

fn check_stop(stop: &AtomicBool) -> io::Result<()> {
    if stop.load(Ordering::Relaxed) { Err(io::Error::new(io::ErrorKind::Interrupted, CANCELLED)) } else { Ok(()) }
}

fn run_git(cmd: &mut Command, stop: &AtomicBool) -> io::Result<(ExitStatus, String, String)> {
    check_stop(stop)?;
    let mut child = proc::spawn_group(cmd)?;
    let pid = child.id();
    // read while git runs: a full pipe would stop it before it ends
    let drain = |mut pipe: Box<dyn io::Read + Send>| {
        thread::spawn(move || {
            let mut said = Vec::new();
            let _ = pipe.by_ref().take(32 * 1024 + 1).read_to_end(&mut said);
            let truncated = said.len() > 32 * 1024;
            said.truncate(32 * 1024);
            let _ = io::copy(&mut pipe, &mut io::sink());
            // a file name may not be UTF-8
            let mut text = String::from_utf8_lossy(&said).into_owned();
            if truncated {
                text.push_str("\n…");
            }
            text
        })
    };
    let out = child.stdout.take().map(|p| drain(Box::new(p)));
    let err = child.stderr.take().map(|p| drain(Box::new(p)));
    let result = (|| {
        let status = loop {
            check_stop(stop)?;
            if let Some(status) = child.try_wait()? {
                break status;
            }
            thread::sleep(Duration::from_millis(20));
        };
        while [&out, &err].into_iter().any(|pipe| pipe.as_ref().is_some_and(|worker| !worker.is_finished())) {
            check_stop(stop)?;
            thread::sleep(Duration::from_millis(20));
        }
        Ok(status)
    })();
    if result.is_err() {
        let _ = proc::kill_group(pid);
        let _ = child.wait();
    }
    proc::ended(pid);
    let read = |pipe: Option<JoinHandle<String>>| pipe.and_then(|worker| worker.join().ok()).unwrap_or_default();
    result.map(|status| (status, read(out), read(err)))
}

/// The repository when `missing` says so, then an empty first commit, made
/// with no index: what the person staged stays out of it and staged. git
/// signs it as the person set. A first commit already there, made before or
/// while this runs, stays as it is: none is made over it.
fn first_commit(root: &Path, missing: Missing, stop: &AtomicBool) -> Result<(), String> {
    if !platform_git::apple_tools_available(&|| stop.load(Ordering::Relaxed)) {
        check_stop(stop).map_err(|_| CANCELLED.to_owned())?;
        return Err("Git is not available.".into());
    }
    if missing == Missing::Repository {
        git(root, &["init", "-q"], stop)?;
    }
    let head = || git(root, &["rev-parse", "--verify", "-q", "HEAD"], stop).is_ok();
    if head() {
        return Ok(());
    }
    let tree = git(root, &["mktree"], stop)?;
    // commit-tree signs only when told to, unlike commit
    // a setting git cannot read is said, not taken as no signature
    let sign = git(root, &["config", "--type=bool", "--default=false", "--get", "commit.gpgSign"], stop)? == "true";
    let commit =
        git(root, &[&["-c", "user.useConfigOnly=true", "commit-tree", &tree, "-m", "Initial commit"][..], if sign { &["-S"] } else { &[] }].concat(), stop)?;
    // the empty old value: written only while HEAD has no commit
    match git(root, &["update-ref", "HEAD", &commit, ""], stop) {
        Err(_) if head() => Ok(()),
        r => r.map(drop),
    }
}

pub(super) fn apply(paths: &Paths, missing: Missing, decision: Decision, stop: &AtomicBool) -> io::Result<bool> {
    check_stop(stop)?;
    match decision {
        Decision::Create if missing == Missing::Git => return Err(io::Error::new(io::ErrorKind::NotFound, "Git is not available.")),
        Decision::Create => first_commit(&paths.root, missing, stop).map_err(|e| {
            let kind = if e == CANCELLED { io::ErrorKind::Interrupted } else { io::ErrorKind::Other };
            io::Error::new(kind, e)
        })?,
        Decision::Shared => std::fs::write(paths.data.join(SHARED), "")?,
        Decision::Exit => return Ok(false),
    }
    Ok(true)
}

/// A start screen command. On drop, stop the command and wait for it.
struct Work<T> {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    result: Receiver<io::Result<T>>,
}

impl<T: Send + 'static> Work<T> {
    fn start(run: impl FnOnce(&AtomicBool) -> io::Result<T> + Send + 'static) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let (send, result) = std::sync::mpsc::channel();
        let check = Arc::clone(&stop);
        let worker = thread::Builder::new().name("first-commit".into()).spawn(move || {
            let _ = send.send(run(&check));
        })?;
        Ok(Self { stop, worker: Some(worker), result })
    }
}

impl<T> Drop for Work<T> {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

enum Outcome {
    Commit(bool),
    Probe(Option<Missing>),
    Install,
}

fn install(installer: platform_git::Installer, stop: &AtomicBool) -> io::Result<Outcome> {
    let mut cmd = (installer.command)().ok_or_else(|| io::Error::other("No installer action."))?;
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if !run_git(&mut cmd, stop)?.0.success() {
        return Err(io::Error::other("Could not open the Git installer."));
    }
    Ok(Outcome::Install)
}

/// What the screen shows.
pub(crate) struct Shown<'a> {
    pub(crate) root: &'a Path,
    pub(crate) missing: Missing,
    pub(crate) untracked: bool,
    pub(crate) making: bool,
    pub(crate) error: Option<&'a str>,
    pub(crate) message_open: bool,
}

impl Shown<'_> {
    pub(crate) fn create_label(&self) -> &'static str {
        if self.error.is_some_and(|error| error != CANCELLED) && self.missing != Missing::Git { "Try again" } else { self.missing.create() }
    }

    pub(crate) fn notice(&self) -> Option<(&'static str, &'static str)> {
        Some(match self.error? {
            CANCELLED => ("Cancelled", "Choose how to continue."),
            _ if self.missing == Missing::Git => ("Could not check Git", "Check your Git installation, then try again."),
            _ => ("Could not create the first commit", "Check Git's message, then try again."),
        })
    }

    pub(crate) fn message_label(&self) -> Option<&'static str> {
        (self.missing != Missing::Git && self.error.is_some_and(|error| error != CANCELLED)).then_some(if self.message_open {
            "Hide Git's message"
        } else {
            "Show Git's message"
        })
    }

    pub(crate) fn lines(&self) -> Vec<&str> {
        if self.missing == Missing::Git {
            return vec![self.missing.needs()];
        }
        let mut lines = vec![WHY, self.missing.needs()];
        if self.untracked {
            lines.push(UNTRACKED);
        }
        lines
    }

    pub(crate) fn shared_note(&self) -> &'static str {
        if self.missing == Missing::Git { "Members work without separate branches." } else { SHARED_NOTE }
    }

    pub(crate) fn progress(&self) -> &'static str {
        if self.missing == Missing::Git { "Waiting for Git…" } else { "Creating the first commit…" }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Next {
    Go,
    Exit,
    VerifyIdentity(Missing),
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum CommitMode {
    Ask,
    Create,
    #[cfg(test)]
    AskWithoutIdentity,
}

/// The first choice hands off to the identity step before writing a commit.
/// Once verified, start the commit and keep its progress cancellable.
pub(crate) fn choose(
    paths: &Paths,
    mut missing: Missing,
    mode: CommitMode,
    stop: &AtomicBool,
    mut show: impl FnMut(&Shown) -> io::Result<()>,
    mut input: impl FnMut() -> io::Result<Option<Action>>,
) -> io::Result<Next> {
    let mut making: Option<Work<Outcome>> = None;
    let mut error: Option<String> = None;
    let mut message_open = false;
    let mut has_files = mode != CommitMode::Create && untracked(&paths.root, missing, stop)?;
    let mut dirty = true;
    let mut create = mode == CommitMode::Create;
    loop {
        check_stop(stop)?;
        if let Some(m) = &making {
            let done = match m.result.try_recv() {
                Ok(r) => Some(r),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err(io::Error::other("The command stopped."))),
            };
            match done {
                Some(Ok(Outcome::Commit(go))) => return Ok(if go { Next::Go } else { Next::Exit }),
                Some(Ok(Outcome::Probe(None))) => return Ok(Next::Go),
                Some(done) => {
                    making = None;
                    match done {
                        Ok(Outcome::Probe(Some(next))) => missing = next,
                        Err(e) => {
                            error = Some(clean_git_message(&e.to_string()));
                            // A repository git init made stays.
                            if missing != Missing::Git {
                                missing = needed_stoppable(paths, stop)?.unwrap_or(missing);
                            }
                        }
                        _ => {}
                    }
                    has_files = untracked(&paths.root, missing, stop)?;
                    dirty = true;
                }
                None => {}
            }
        }
        if dirty && !create {
            let root = paths.root.as_path();
            show(&Shown { root, missing, untracked: has_files, making: making.is_some(), error: error.as_deref(), message_open })?;
            dirty = false;
        }
        let Some(action) = (if std::mem::take(&mut create) { Some(Action::Create) } else { input()? }) else { continue };
        dirty = true;
        match action {
            Action::Message if missing != Missing::Git && error.as_deref().is_some_and(|error| error != CANCELLED) => {
                message_open = !message_open;
            }
            Action::Exit => return Ok(Next::Exit),
            Action::Cancel if making.is_some() => {
                making = None;
                error = Some(CANCELLED.into());
                if missing != Missing::Git {
                    missing = needed_stoppable(paths, stop)?.unwrap_or(missing);
                }
            }
            Action::Cancel => return Ok(Next::Exit),
            Action::Create if mode == CommitMode::Ask && making.is_none() && missing != Missing::Git => return Ok(Next::VerifyIdentity(missing)),
            Action::Create if making.is_none() && missing != Missing::Git => {
                error = None;
                message_open = false;
                let paths = paths.clone();
                making = Some(Work::start(move |stop| apply(&paths, missing, Decision::Create, stop).map(Outcome::Commit))?);
            }
            Action::Check if making.is_none() && missing == Missing::Git => {
                error = None;
                let paths = paths.clone();
                making = Some(Work::start(move |stop| needed_stoppable(&paths, stop).map(Outcome::Probe))?);
            }
            Action::Install if making.is_none() && missing == Missing::Git => {
                if let Some(installer) = platform_git::installer() {
                    error = None;
                    making = Some(Work::start(move |stop| install(installer, stop))?);
                }
            }
            Action::Shared if making.is_none() => return apply(paths, missing, Decision::Shared, stop).map(|_| Next::Go),
            _ => {}
        }
    }
}

/// The keys drawn on Tern's buttons, each one `key_action` reads.
const CREATE_KEY: KeyEvent = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
const CHECK_KEY: KeyEvent = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE);
const INSTALL_KEY: KeyEvent = KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE);
const SHARE_KEY: KeyEvent = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE);
const MESSAGE_KEY: KeyEvent = KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE);
const ESC: KeyEvent = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);

pub(crate) fn key_action(command: &mut StopCommand, key: KeyEvent) -> Option<Action> {
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        return Some(Action::Exit);
    }
    if key.code == KeyCode::Esc {
        *command = StopCommand::default();
        return Some(Action::Cancel);
    }
    if let Some(stop) = command.feed(key) {
        return stop.then_some(Action::Exit);
    }
    if key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER) {
        return None;
    }
    match key.code {
        KeyCode::Enter => Some(Action::Create),
        KeyCode::Char('r' | 'R') => Some(Action::Check),
        KeyCode::Char('i' | 'I') => Some(Action::Install),
        KeyCode::Char('s' | 'S') => Some(Action::Shared),
        KeyCode::Char('g' | 'G') => Some(Action::Message),
        _ => None,
    }
}

/// Keep line breaks, but not terminal control sequences from Git or its children.
fn clean_git_message(text: &str) -> String {
    let mut chars = text.chars().peekable();
    let mut clean = String::new();
    while let Some(c) = chars.next() {
        let escape = if c == '\x1b' { chars.next() } else { None };
        match (c, escape) {
            ('\x1b', Some('[')) | ('\u{009b}', _) => {
                for c in chars.by_ref() {
                    if ('\x40'..='\x7e').contains(&c) {
                        break;
                    }
                }
            }
            ('\x1b', Some(']' | 'P' | 'X' | '^' | '_')) | ('\u{0090}' | '\u{0098}' | '\u{009d}'..='\u{009f}', _) => {
                while let Some(c) = chars.next() {
                    if matches!(c, '\x07' | '\u{009c}') || c == '\x1b' && chars.next_if_eq(&'\\').is_some() {
                        break;
                    }
                }
            }
            ('\x1b', Some(' '..='/')) => {
                while chars.next_if(|c| (' '..='/').contains(c)).is_some() {}
                chars.next_if(|c| ('0'..='~').contains(c));
            }
            ('\n', _) => clean.push('\n'),
            ('\t', _) => clean.push(' '),
            (c, _) if !c.is_control() => clean.push(c),
            _ => {}
        }
    }
    clean
}

fn view(shown: &Shown, head: &Head) -> ui::View<Msg> {
    let button = |label, key, id, action| keyed(label, key).key(id).on_click(Msg::NoCommit(action));
    let mut content: Vec<_> = shown.lines().into_iter().enumerate().map(|(i, line)| ui::text(line).key(format!("line-{i}")).into()).collect();
    if let Some((title, next)) = shown.notice() {
        let mut notice = StartScreen::notice(StartNotice { title, next, detail: None });
        if let Some(label) = shown.message_label() {
            notice = notice.child(
                ui::col()
                    .key("fold")
                    .prop("align", "start")
                    .child(button(label, MESSAGE_KEY, "git-message", Action::Message).variant(ui::ButtonVariant::Quiet)),
            );
            if let Some(error) = shown.error.filter(|_| shown.message_open) {
                notice = notice.child(ui::code(error).wrap(true).key("git-output"));
            }
        }
        content.push(notice.into());
    }
    let mut secondary = Vec::new();
    let main = if shown.making {
        content.push(ui::text(shown.progress()).key("making").into());
        None
    } else {
        if shown.missing == Missing::Git
            && let Some(installer) = platform_git::installer()
        {
            secondary.push(button(installer.label, INSTALL_KEY, "install", Action::Install));
        }
        secondary.push(button(SHARE, SHARE_KEY, "shared", Action::Shared));
        let (key, shortcut, action) = if shown.missing == Missing::Git { ("check", CHECK_KEY, Action::Check) } else { ("create", CREATE_KEY, Action::Create) };
        Some(button(shown.create_label(), shortcut, key, action))
    };
    StartScreen::dialog(
        Some(head),
        StartDialog {
            title: shown.missing.title(),
            context: Some(ui::text(super::trust::plain(&shown.root.to_string_lossy(), 250)).key("project").role("collab.setup.project").into()),
            notice: None,
            content,
            main,
            danger: false,
            secondary,
            exit: if shown.making { button("Cancel", ESC, "cancel", Action::Cancel) } else { button("Exit", ESC, "exit", Action::Cancel) },
            foot: (!shown.making).then(|| shown.shared_note()),
            wide: false,
        },
    )
}

pub(super) fn show(paths: &Paths, missing: Missing, mode: CommitMode, screen: StartScreen<'_>) -> io::Result<Next> {
    let never = AtomicBool::new(false);
    let stop = screen.stop().unwrap_or(&never);
    let screen = std::cell::RefCell::new(screen);
    let mut command = StopCommand::default();
    let result = choose(
        paths,
        missing,
        mode,
        stop,
        |shown| screen.borrow_mut().render(|head| view(shown, head), None),
        || {
            Ok(match screen.borrow_mut().next()? {
                StartInput::Input(input) => match *input {
                    Input::Msg(Msg::NoCommit(action), _) => Some(action),
                    Input::Msg(Msg::StopAll, _) => Some(Action::Exit),
                    Input::Msg(Msg::Send(text), _) => command.paste(&text).then_some(Action::Exit),
                    Input::Key(key) if key.name == "paste" => key.text.is_some_and(|text| command.paste(&text)).then_some(Action::Exit),
                    Input::Key(key) => super::tsp::key_event(&key).and_then(|key| key_action(&mut command, key)),
                    _ => None,
                },
                StartInput::Idle => None,
                StartInput::Redraw => Some(Action::Redraw),
                StartInput::Closed => Some(Action::Exit),
            })
        },
    );
    let closed = screen.into_inner().close();
    result.and_then(|go| closed.map(|()| go))
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(super) use tests::{record_commit, record_missing_git};
