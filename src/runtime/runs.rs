//! The long runs a member starts from its shell: tests, builds and CI
//! watches. collab puts a folder of its own first in the PATH of the
//! member's shell calls. The folder has `gh`, `cargo` and `go`, each a link
//! to this binary, which tells collab of the run on the project's socket and
//! runs the real program (`cli::watched`). Here are the lines it sends and
//! the runs that the group keeps in memory.
//!
//! The first line is `collab-run ` and a `Report`. For a `gh` call the
//! connection ends there: a process beside `gh` makes it and waits for the
//! close. The others keep it open for the run: each next line is a
//! `Progress`, and the close is the end of the run. collab answers nothing.
//! No line has text of the output or an argument other than those the
//! `Report` names.

use std::io::{self, BufRead, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::platform::ipc::{self, Stream};
use crate::platform::{paths::Paths, proc, run};
use crate::runtime::hub::Hub;

pub const HELLO: &str = "collab-run ";
/// The folder in the group's data.
pub const DIR: &str = "collab-run-bin";
pub const TOOLS: [&str; 3] = ["cargo", "gh", "go"];
/// On Unix, the folder in the group's data that has only `collab`, a link to the
/// group's program: a member's shell must not find an older one. It is apart
/// from `DIR`, which a member whose runs are not watched does not get.
const OWN_DIR: &str = "collab-bin";
const OWN: &str = "collab";
/// The group's socket.
pub const SOCKET: &str = "COLLAB_RUN_SOCKET";
/// Set for what a watched run starts, and for collab's own `gh` queries.
pub const INSIDE: &str = "COLLAB_RUN_INSIDE";
/// `0` in a member's own environment: its runs are not watched.
pub const WATCH: &str = "COLLAB_RUN_WATCH";
/// A link in the folder to the group's socket.
const SOCKET_LINK: &str = ".socket";
const LINE_BYTES: u64 = 1024;
/// The most runs kept at once.
const KEPT: usize = 64;
/// Whether members' shells report their runs on this system.
pub const WATCHED: bool = cfg!(unix);

/// In `gh run view` a job selector overrides the positional run number.
pub(crate) fn gh_job_flag(arg: &str) -> bool {
    arg == "--job" || arg.starts_with("--job=") || arg.strip_prefix('-').is_some_and(|short| short.trim_start_matches(['v', 'w']).starts_with('j'))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum What {
    #[serde(rename = "cargo nextest run")]
    CargoNextest,
    #[serde(rename = "cargo test")]
    CargoTest,
    #[serde(rename = "cargo clippy")]
    CargoClippy,
    #[serde(rename = "cargo build")]
    CargoBuild,
    #[serde(rename = "cargo check")]
    CargoCheck,
    #[serde(rename = "go test")]
    GoTest,
    #[serde(rename = "go build")]
    GoBuild,
    #[serde(rename = "go vet")]
    GoVet,
    #[serde(rename = "gh run watch")]
    GhRunWatch,
    #[serde(rename = "gh run view")]
    GhRunView,
    #[serde(rename = "gh pr checks")]
    GhPrChecks,
}

impl What {
    /// A CI run or pull request on GitHub, which goes on without the call.
    pub fn is_ci(self) -> bool {
        matches!(self, What::GhRunWatch | What::GhRunView | What::GhPrChecks)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub member: String,
    pub run: What,
    /// Cargo's one `-p`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    /// The CI run's or the pull request's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u64>,
    /// `OWNER/REPO`, when the call names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// The device and inode of the file that takes the output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out: Option<(u64, u64)>,
}

impl Report {
    fn valid(&self) -> bool {
        let names = self.package.as_deref().is_none_or(valid_package) && self.repo.as_deref().is_none_or(valid_repo);
        let fits = if self.run.is_ci() { self.number.is_some_and(|n| n > 0) && self.package.is_none() } else { self.number.is_none() && self.repo.is_none() };
        names && fits
    }
}

/// What a build does now, or how it ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Step {
    Compiling,
    Checking,
    Finished,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase", deny_unknown_fields)]
pub enum Progress {
    /// Tests. `total` is only there when the tool tells it.
    Testing {
        done: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total: Option<u32>,
        failed: u32,
    },
    /// Packages of tests.
    Packages { done: u32, failed: u32 },
    /// Crates. A quiet cargo tells no step.
    Building {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        step: Option<Step>,
        /// The last one that started, until the end.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[serde(rename = "crate")]
        name: Option<String>,
        warnings: u32,
        errors: u32,
    },
}

impl Progress {
    fn valid(&self) -> bool {
        match self {
            Progress::Testing { done, total, failed } => failed <= done && total.is_none_or(|total| *done <= total),
            Progress::Packages { done, failed } => failed <= done,
            Progress::Building { step, name, .. } => match (step, name) {
                (Some(Step::Compiling | Step::Checking), Some(name)) => valid_package(name),
                (Some(Step::Finished | Step::Failed) | None, None) => true,
                _ => false,
            },
        }
    }
}

/// The characters of a crate's name.
pub fn valid_package(name: &str) -> bool {
    (1..=64).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// `OWNER/REPO` as GitHub names them.
pub fn valid_repo(repo: &str) -> bool {
    let Some((owner, name)) = repo.split_once('/') else { return false };
    (1..=39).contains(&owner.len())
        && owner.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !owner.starts_with('-')
        && (1..=100).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && !matches!(name, "." | "..")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    /// Given by `Runs`, from 1.
    pub id: u64,
    pub report: Report,
    /// The session of the shell call that started it, as the kernel says it:
    /// all programs of one call are in it, also those `timeout` puts in a
    /// group of their own.
    pub session: u32,
    /// When that session's leader, the call's shell, started.
    started: Option<i64>,
    /// The device and inode of the file that takes the shell's own output.
    pub log: Option<(u64, u64)>,
    /// Where a CI call without a repository's name works. Memory only.
    pub folder: Option<PathBuf>,
    pub since: Instant,
    pub progress: Option<Progress>,
    /// Its CI run has ended: the calls that still ask for it open no view.
    pub over: bool,
}

/// What a CI call asks for. A run's number is the only one on GitHub; a pull
/// request's is its repository's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ci {
    pub pull_request: bool,
    pub number: u64,
    place: Option<(Option<String>, Option<PathBuf>)>,
}

impl Ci {
    pub fn new(pull_request: bool, number: u64, repo: Option<String>, folder: Option<PathBuf>) -> Self {
        Self { pull_request, number, place: pull_request.then_some((repo, folder)) }
    }
}

impl Run {
    /// The run that process `peer` reports; none for a CI run whose shell
    /// has ended or whose place collab cannot tell.
    pub(crate) fn of(report: Report, peer: u32) -> Option<Self> {
        let session = proc::session_of(peer)?;
        let started = proc::started_at(session);
        let log = proc::stdout_file(session);
        let folder = (report.run.is_ci() && report.repo.is_none()).then(|| proc::folder_of(peer)).flatten();
        let mut run = Self { id: 0, report, session, started, log, folder, since: Instant::now(), progress: None, over: false };
        if !run.shell_lives() {
            // The number of an ended process can be another's by now.
            run.log = None;
            return (!run.report.run.is_ci()).then_some(run);
        }
        (!run.report.run.is_ci() || run.report.repo.is_some() || run.folder.is_some()).then_some(run)
    }

    fn shell_lives(&self) -> bool {
        self.started.is_some() && proc::started_at(self.session) == self.started
    }

    pub fn ci(&self) -> Option<Ci> {
        let number = self.report.number.filter(|_| self.report.run.is_ci())?;
        Some(Ci::new(self.report.run == What::GhPrChecks, number, self.report.repo.clone(), self.folder.clone()))
    }

    /// The tool, its subcommand and the fields that `Report` checks.
    pub fn label(&self) -> String {
        let Report { run, package, number, .. } = &self.report;
        let name = match run {
            What::GhRunWatch | What::GhRunView => "gh run".into(),
            run => serde_json::to_value(run).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default(),
        };
        match (package, number) {
            (Some(package), _) => format!("{name} -p {package}"),
            (None, Some(number)) => format!("{name} {number}"),
            (None, None) => name,
        }
    }
}

/// The group's runs, the oldest first. A CI entry stays after its `gh` call
/// has ended, until the shell that called it ends or newer ones need its
/// place.
#[derive(Default)]
pub struct Runs {
    state: Mutex<State>,
    screen: OnceLock<Sender<()>>,
    /// The screen was told of a change that it has not read.
    told: AtomicBool,
}

#[derive(Default)]
struct State {
    last: u64,
    kept: Vec<Run>,
}

/// A run whose connection is open.
struct Open<'a> {
    runs: &'a Runs,
    id: u64,
}

impl Drop for Open<'_> {
    fn drop(&mut self) {
        self.runs.end(self.id);
    }
}

impl Runs {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sends one `()` for all the changes since the last `list`.
    pub fn set_screen(&self, tx: Sender<()>) {
        let _ = self.screen.set(tx);
    }

    fn tell(&self) {
        if let Some(tx) = self.screen.get()
            && !self.told.swap(true, Ordering::AcqRel)
        {
            let _ = tx.send(());
        }
    }

    /// The runs now, without the CI entries whose shell has ended.
    pub fn list(&self) -> Vec<Run> {
        self.told.store(false, Ordering::Release);
        let mut state = self.state();
        state.kept.retain(|run| !run.report.run.is_ci() || run.shell_lives());
        state.kept.clone()
    }

    /// Keeps `run`; none when only open runs are kept and there is no room.
    /// A CI run that its shell asked for before is the entry it was.
    pub(crate) fn keep(&self, mut run: Run) -> Option<u64> {
        let mut state = self.state();
        if let Some(ci) = run.ci() {
            let same =
                |old: &&Run| (old.session, old.started, &old.report.member) == (run.session, run.started, &run.report.member) && old.ci().as_ref() == Some(&ci);
            if let Some(old) = state.kept.iter().find(same) {
                return Some(old.id);
            }
        }
        if state.kept.len() >= KEPT {
            let oldest = state.kept.iter().position(|old| old.report.run.is_ci())?;
            state.kept.remove(oldest);
        }
        state.last += 1;
        run.id = state.last;
        state.kept.push(run);
        let id = state.last;
        drop(state);
        self.tell();
        Some(id)
    }

    /// The CI run `ci` that `member`'s shells ask for has ended.
    pub fn end_ci(&self, member: &str, ci: &Ci) {
        for run in self.state().kept.iter_mut().filter(|run| run.report.member == member && run.ci().as_ref() == Some(ci)) {
            run.over = true;
        }
    }

    pub(crate) fn progress(&self, id: u64, progress: Progress) {
        if let Some(run) = self.state().kept.iter_mut().find(|run| run.id == id) {
            run.progress = Some(progress);
        }
        self.tell();
    }

    pub(crate) fn end(&self, id: u64) {
        self.state().kept.retain(|run| run.id != id);
        self.tell();
    }
}

/// Serves one connection whose first line had `request` after `HELLO`. A
/// refusal does not repeat the line: it can hold what must not be kept.
pub(crate) fn serve(hub: &Hub, request: &[u8], mut reader: impl BufRead, stream: &Stream) -> io::Result<()> {
    let refused = |what| Err(io::Error::new(io::ErrorKind::InvalidData, format!("refused a member's run: {what}")));
    let Some(report) = parse::<Report>(request).filter(Report::valid) else { return refused("invalid report") };
    if !hub.may_join(&report.member) {
        return refused("not a member");
    }
    let ci = report.run.is_ci();
    // The process that connected, or the shell of its call, can have ended.
    let Some(run) = ipc::peer_pid(stream).and_then(|peer| Run::of(report, peer)) else { return Ok(()) };
    let runs: Arc<Runs> = hub.runs.clone();
    let Some(id) = runs.keep(run) else { return refused("too many runs") };
    if ci {
        return Ok(());
    }
    let run = Open { runs: &runs, id };
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.by_ref().take(LINE_BYTES).read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        let Some(progress) = parse::<Progress>(&line).filter(|progress| progress.valid()) else { return refused("invalid progress") };
        runs.progress(run.id, progress);
    }
}

fn parse<'a, T: Deserialize<'a>>(line: &'a [u8]) -> Option<T> {
    serde_json::from_slice(line.strip_suffix(b"\n")?).ok()
}

/// Makes the folders for the group at `paths`. The one of the watched tools
/// has only those that this machine has, so `command -v` finds no other.
/// Windows needs none: `path` takes the folder of the group's program.
#[cfg_attr(windows, expect(unused_variables, reason = "the folders have links, on Unix only"))]
pub(crate) fn install(paths: &Paths, collab: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use crate::platform::{command_shell::link, search_path};
        let own = paths.data.join(OWN_DIR);
        std::fs::create_dir_all(&own)?;
        // macOS names a program by the link that started it: no link to itself
        if collab != own.join(OWN) {
            link(&own.join(OWN), collab)?;
        }
        let dir = paths.data.join(DIR);
        std::fs::create_dir_all(&dir)?;
        let path = std::env::var_os("PATH").unwrap_or_default();
        for tool in TOOLS {
            let at = dir.join(tool);
            match search_path::program(tool, &path, DIR) {
                Some(_) => link(&at, collab)?,
                None => _ = std::fs::remove_file(&at),
            }
        }
        link(&dir.join(SOCKET_LINK), &paths.sock)?;
    }
    Ok(())
}

/// `name` in a member's own environment `vars`, else in collab's.
fn var(vars: &[(String, String)], name: &str) -> Option<String> {
    match vars.iter().rfind(|(key, _)| run::env_key(key, name)) {
        Some((_, value)) => Some(value.clone()),
        None => std::env::var(name).ok(),
    }
}

/// The socket for a member whose runs are watched, from its own environment
/// `vars`. None for a member whose runs are not: its shell and its brief
/// both follow this.
pub(crate) fn watched(data: &Path, vars: &[(String, String)]) -> Option<String> {
    if !WATCHED || var(vars, WATCH).is_some_and(|watch| watch == "0") {
        return None;
    }
    std::fs::read_link(data.join(DIR).join(SOCKET_LINK)).ok()?.into_os_string().into_string().ok()
}

/// The member's PATH after collab's folders: the group's own `collab`, and
/// the watched tools when `watched`. None when no folder is there.
fn path(data: &Path, vars: &[(String, String)], watched: bool) -> Option<String> {
    let tools = watched.then(|| data.join(DIR));
    let own = if cfg!(windows) { run::get().windows_path_dir() } else { Some(data.join(OWN_DIR)).filter(|dir| dir.join(OWN).is_symlink()) };
    let mut dirs: Vec<PathBuf> = tools.into_iter().chain(own).collect();
    if dirs.is_empty() {
        return None;
    }
    // an empty last one, for the separator before the member's PATH
    dirs.push(PathBuf::new());
    let path = std::env::join_paths(dirs).ok()?.into_string().ok()?;
    Some(path + &var(vars, "PATH")?)
}

/// What a member's shell has beside its own environment `vars`, to stand
/// after it. Where runs are watched, their names are always set: a collab
/// that a member starts for a trial must not pass on the socket and the mark
/// of the group around it. An empty value is as none.
pub(crate) fn vars(data: &Path, vars: &[(String, String)]) -> Vec<(String, String)> {
    let socket = watched(data, vars);
    let path = path(data, vars, socket.is_some());
    let mut set = Vec::with_capacity(3);
    if WATCHED {
        set.extend([(SOCKET.to_owned(), socket.unwrap_or_default()), (INSIDE.to_owned(), String::new())]);
    }
    set.extend(path.map(|path| ("PATH".to_owned(), path)));
    set
}

#[cfg(all(test, unix))]
mod tests;
#[cfg(all(test, windows))]
mod windows_tests;
