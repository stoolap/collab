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

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use tern_sdk::{Input, Session, SurfaceOptions, ui};

use super::trust::StopCommand;
use super::tsp::Msg;
use crate::platform::paths::Paths;
use crate::platform::proc;

const TICK: Duration = Duration::from_millis(50);
/// The file in the data directory that says the members share the root:
/// the question is not asked again.
pub(crate) const SHARED: &str = "shared";
const CANCELLED: &str = "Cancelled.";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    Create,
    Shared,
    Exit,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Action {
    Create,
    Shared,
    /// Esc: stops the commit, or exits when none is made.
    Cancel,
    Exit,
    Redraw,
}

/// What the root lacks for the members' worktrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Missing {
    Repository,
    Commit,
}

impl Missing {
    fn said(self, root: &Path) -> String {
        match self {
            Self::Repository => format!("{} is not a git repository.", root.display()),
            Self::Commit => format!("{} has no git commit yet.", root.display()),
        }
    }

    /// What the first choice makes, in one line.
    fn needs(self) -> &'static str {
        match self {
            Self::Repository => "That needs a git repository and an empty first commit.",
            Self::Commit => "That needs an empty first commit, with your git name.",
        }
    }

    fn create(self) -> &'static str {
        match self {
            Self::Repository => "Create a git repository and the first commit",
            Self::Commit => "Create the first commit",
        }
    }
}

// One short sentence per line, each within the branded column.
const WHY: &str = "Each member works on a branch; you review every merge.";
const UNTRACKED: &str = "Members see only the files you commit.";
const SHARE: &str = "Work in the shared directory";
/// What the shared choice gives up, said beside it.
const SHARED_NOTE: &str = "In the shared directory, members commit unreviewed.";
/// What the root lacks, when the person was not asked yet; none with git
/// missing, as no choice makes a worktree then.
pub fn needed(paths: &Paths) -> Option<Missing> {
    needed_with(paths, Command::status).unwrap_or_default()
}

pub(super) fn needed_stoppable(paths: &Paths, stop: &AtomicBool) -> io::Result<Option<Missing>> {
    check_stop(stop)?;
    let missing = needed_with(paths, |cmd| run_git(cmd, stop).map(|(status, _, _)| status))?;
    check_stop(stop)?;
    Ok(missing)
}

fn needed_with(paths: &Paths, mut run: impl FnMut(&mut Command) -> io::Result<ExitStatus>) -> io::Result<Option<Missing>> {
    if paths.data.join(SHARED).exists() {
        return Ok(None);
    }
    let mut git = |args: &[&str]| {
        let mut cmd = Command::new("git");
        cmd.arg("-C").arg(&paths.root).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        match run(&mut cmd) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => Err(e),
            result => Ok(result.ok().map(|status| status.success())),
        }
    };
    if git(&["rev-parse", "--verify", "HEAD"])? != Some(false) {
        return Ok(None);
    }
    Ok(Some(if git(&["rev-parse", "--git-dir"])? == Some(true) { Missing::Commit } else { Missing::Repository }))
}

/// Whether the root has files the first commit leaves out.
fn untracked(root: &Path, missing: Missing) -> bool {
    match missing {
        Missing::Repository => std::fs::read_dir(root).is_ok_and(|mut d| d.next().is_some()),
        Missing::Commit => Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["status", "--porcelain", "--untracked-files=normal"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .is_ok_and(|o| !o.stdout.is_empty()),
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
            let mut said = String::new();
            let _ = pipe.read_to_string(&mut said);
            said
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
    let commit = git(root, &[&["commit-tree", &tree, "-m", "Initial commit"][..], if sign { &["-S"] } else { &[] }].concat(), stop)?;
    // the empty old value: written only while HEAD has no commit
    match git(root, &["update-ref", "HEAD", &commit, ""], stop) {
        Err(_) if head() => Ok(()),
        r => r.map(drop),
    }
}

pub(super) fn apply(paths: &Paths, missing: Missing, decision: Decision, stop: &AtomicBool) -> io::Result<bool> {
    check_stop(stop)?;
    match decision {
        Decision::Create => first_commit(&paths.root, missing, stop).map_err(|e| {
            let kind = if e == CANCELLED { io::ErrorKind::Interrupted } else { io::ErrorKind::Other };
            io::Error::new(kind, e)
        })?,
        Decision::Shared => std::fs::write(paths.data.join(SHARED), "")?,
        Decision::Exit => return Ok(false),
    }
    Ok(true)
}

/// The first commit, made on a thread: dropped, it stops git and waits.
struct Making {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    result: Receiver<io::Result<bool>>,
}

impl Making {
    fn start(paths: &Paths, missing: Missing) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let (send, result) = std::sync::mpsc::channel();
        let (paths, check) = (paths.clone(), Arc::clone(&stop));
        let worker = thread::Builder::new().name("first-commit".into()).spawn(move || {
            let _ = send.send(apply(&paths, missing, Decision::Create, &check));
        })?;
        Ok(Self { stop, worker: Some(worker), result })
    }
}

impl Drop for Making {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// What the screen shows.
struct Shown<'a> {
    root: &'a Path,
    missing: Missing,
    untracked: bool,
    making: bool,
    error: Option<&'a str>,
}

impl Shown<'_> {
    fn lines(&self) -> Vec<&str> {
        let mut lines = vec![WHY, self.missing.needs()];
        if self.untracked {
            lines.push(UNTRACKED);
        }
        lines
    }
}

/// The front ends share the choice: true to go on, false to exit.
fn choose(
    paths: &Paths,
    mut missing: Missing,
    mut show: impl FnMut(&Shown) -> io::Result<()>,
    mut input: impl FnMut() -> io::Result<Option<Action>>,
) -> io::Result<bool> {
    let mut making: Option<Making> = None;
    let mut error: Option<String> = None;
    let mut has_files = untracked(&paths.root, missing);
    let mut dirty = true;
    loop {
        if let Some(m) = &making {
            let done = match m.result.try_recv() {
                Ok(r) => Some(r),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err(io::Error::other("The commit stopped."))),
            };
            match done {
                Some(Ok(go)) => return Ok(go),
                Some(Err(e)) => {
                    making = None;
                    error = Some(e.to_string());
                    // a repository git init made stays: the commit is what is missing
                    missing = needed(paths).unwrap_or(missing);
                    has_files = untracked(&paths.root, missing);
                    dirty = true;
                }
                None => {}
            }
        }
        if dirty {
            let root = paths.root.as_path();
            show(&Shown { root, missing, untracked: has_files, making: making.is_some(), error: error.as_deref() })?;
            dirty = false;
        }
        let Some(action) = input()? else { continue };
        dirty = true;
        match action {
            Action::Exit => return apply(paths, missing, Decision::Exit, &AtomicBool::new(false)),
            Action::Cancel if making.is_some() => {
                making = None;
                error = Some(CANCELLED.into());
                missing = needed(paths).unwrap_or(missing);
            }
            Action::Cancel => return apply(paths, missing, Decision::Exit, &AtomicBool::new(false)),
            Action::Create if making.is_none() => {
                error = None;
                making = Some(Making::start(paths, missing)?);
            }
            Action::Shared if making.is_none() => return apply(paths, missing, Decision::Shared, &AtomicBool::new(false)),
            _ => {}
        }
    }
}

/// The keys drawn on Tern's buttons, each one `key_action` reads.
const CREATE_KEY: event::KeyEvent = event::KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
const SHARE_KEY: event::KeyEvent = event::KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE);
const ESC: event::KeyEvent = event::KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);

fn key_action(command: &mut StopCommand, key: event::KeyEvent) -> Option<Action> {
    if key.kind == KeyEventKind::Release {
        return None;
    }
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
    match key.code {
        KeyCode::Enter => Some(Action::Create),
        KeyCode::Char('s' | 'S') => Some(Action::Shared),
        _ => None,
    }
}

fn terminal_lines(shown: &Shown) -> Vec<Line<'static>> {
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let mut lines = vec![Line::styled(shown.missing.said(shown.root), bold).centered(), Line::default()];
    lines.extend(shown.lines().into_iter().map(|l| Line::from(l.to_owned())));
    lines.push(Line::default());
    if let Some(error) = shown.error {
        lines.extend(error.lines().map(|l| Line::styled(l.to_owned(), Style::default().fg(Color::Red))));
        lines.push(Line::default());
    }
    if shown.making {
        lines.extend(["Creating the first commit…".into(), Line::from("Esc  Cancel").centered()]);
    } else {
        lines.push(Line::styled(format!("Enter  {}", shown.missing.create()), Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)).centered());
        lines.push(Line::from(format!("(S) {SHARE}    Esc  Exit")).centered());
        lines.push(Line::default());
        lines.push(Line::styled(SHARED_NOTE, Style::default().add_modifier(Modifier::DIM)));
    }
    lines
}

/// Asks, before the first member starts, when the root has no commit.
/// True to go on: the commit is made, or the members share the root.
pub(super) fn ask(paths: &Paths, missing: Missing, session: Option<&mut Session<Msg>>) -> io::Result<bool> {
    if let Some(session) = session {
        return tern(paths, missing, session);
    }
    let mut term = ratatui::try_init()?;
    let mut out = io::stdout();
    let mut command = StopCommand::default();
    let result = crossterm::execute!(out, event::EnableBracketedPaste).and_then(|()| {
        choose(
            paths,
            missing,
            |shown| {
                term.draw(|f| {
                    f.render_widget(super::setup::branded(terminal_lines(shown)), f.area());
                })?;
                Ok(())
            },
            || {
                if !event::poll(TICK)? {
                    return Ok(None);
                }
                match event::read()? {
                    Event::Key(key) => Ok(key_action(&mut command, key)),
                    Event::Paste(text) => Ok(command.paste(&text).then_some(Action::Exit)),
                    Event::Resize(..) => Ok(Some(Action::Redraw)),
                    _ => Ok(None),
                }
            },
        )
    });
    let paste = crossterm::execute!(out, event::DisableBracketedPaste);
    let restored = ratatui::try_restore();
    result.and_then(|go| paste.and(restored).map(|()| go))
}

fn tern(paths: &Paths, missing: Missing, session: &mut Session<Msg>) -> io::Result<bool> {
    use super::tsp::{SHEET, brand, buttons_row, keyed, logo_blob};
    let logo = logo_blob(session);
    let session = std::cell::RefCell::new(session);
    let surface = std::cell::Cell::new(None);
    let mut command = StopCommand::default();
    let result = choose(
        paths,
        missing,
        |shown| {
            let mut session = session.borrow_mut();
            let sf = match surface.get() {
                Some(sf) => sf,
                None => {
                    let sf = session.open(SurfaceOptions::screen().title("collab").role("omp.session")).map_err(io::Error::other)?;
                    surface.set(Some(sf));
                    session.stylesheet(sf, "collab", Some(SHEET)).map_err(io::Error::other)?;
                    sf
                }
            };
            // as the setup screen: the brand above the middle, the body below it
            let brand = brand(ui::col().key("brand").role("collab.setup.brand"), logo.as_ref());
            let mut body = ui::col()
                .key("body")
                .role("collab.brand.body")
                .gap(ui::Gap::Sm)
                .prop("align", "center")
                .child(ui::text(shown.missing.said(shown.root)).key("title").role("collab.setup.title"));
            for (i, line) in shown.lines().into_iter().enumerate() {
                body = body.child(ui::text(line).key(format!("line-{i}")));
            }
            if let Some(error) = shown.error {
                body = body.child(ui::text(error).key("error"));
            }
            let mut buttons = buttons_row("actions").role("collab.setup.actions");
            if shown.making {
                body = body.child(ui::text("Creating the first commit…").key("making"));
                buttons = buttons.child(keyed("Cancel", ESC).key("cancel").on_click(Msg::NoCommit(Action::Cancel)));
            } else {
                // Exit is Esc's Cancel: with no commit being made, it exits
                buttons = buttons
                    .child(keyed(shown.missing.create(), CREATE_KEY).key("create").variant(ui::ButtonVariant::Primary).on_click(Msg::NoCommit(Action::Create)))
                    .child(keyed(SHARE, SHARE_KEY).key("shared").on_click(Msg::NoCommit(Action::Shared)))
                    .child(keyed("Exit", ESC).key("exit").on_click(Msg::NoCommit(Action::Cancel)));
            }
            body = body.child(buttons);
            if !shown.making {
                body = body.child(ui::text(SHARED_NOTE).key("shared-note").role("collab.setup.note"));
            }
            let view = ui::View::new().main(ui::col().child(ui::col().key("nocommit").role("collab.setup").child(brand).child(body)));
            session.render(sf, view).map_err(io::Error::other)
        },
        || match session.borrow_mut().next(Some(TICK)) {
            Ok(Some(Input::Msg(Msg::NoCommit(action), _))) => Ok(Some(action)),
            Ok(Some(Input::Msg(Msg::StopAll, _))) => Ok(Some(Action::Exit)),
            Ok(Some(Input::Msg(Msg::Send(text), _))) => Ok(command.paste(&text).then_some(Action::Exit)),
            Ok(Some(Input::Key(key))) if key.name == "paste" => Ok(key.text.is_some_and(|text| command.paste(&text)).then_some(Action::Exit)),
            Ok(Some(Input::Key(key))) => Ok(super::tsp::key_event(&key).and_then(|key| key_action(&mut command, key))),
            Ok(_) => Ok(None),
            Err(tern_sdk::Error::InputClosed) => Ok(Some(Action::Exit)),
            Err(e) => Err(io::Error::other(e)),
        },
    );
    if let Some(sf) = surface.get() {
        let closed = session.into_inner().close_surface(sf, false).map_err(io::Error::other);
        return result.and_then(|go| closed.map(|()| go));
    }
    result
}

#[cfg(test)]
mod tests;
