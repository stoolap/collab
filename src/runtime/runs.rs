//! The long runs a member starts from its shell: tests, builds and CI
//! watches. collab puts a folder of its own first in the PATH of the
//! member's shell calls. The folder has `gh`, `cargo` and `go`, each a link
//! to this binary, which tells collab of the run on the project's socket and
//! runs the real program (`cli::watched`). Here are the lines it sends and
//! the runs that the group keeps in memory.
//!
//! The first line is `collab-run ` and a `Report`. A `gh` call ends the
//! connection there. The others keep it open for the run: each next line is
//! a `Progress`, and the close is the end of the run. collab answers nothing.
//! No line has text of the output or an argument other than those the
//! `Report` names.

use std::io::{self, BufRead, Read};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};

use crate::platform::ipc::{self, Stream};
use crate::platform::{paths::Paths, proc};
use crate::runtime::hub::Hub;

pub const HELLO: &str = "collab-run ";
/// The folder in the group's data.
pub const DIR: &str = "collab-run-bin";
pub const TOOLS: [&str; 3] = ["cargo", "gh", "go"];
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase", deny_unknown_fields)]
pub enum Progress {
    Testing { done: u32, total: u32, failed: u32 },
}

impl Progress {
    fn valid(self) -> bool {
        let Progress::Testing { done, total, failed } = self;
        failed <= done && done <= total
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
    pub report: Report,
    /// The session of the shell call that started it, as the kernel says it:
    /// all programs of one call are in it, also those `timeout` puts in a
    /// group of their own.
    pub session: u32,
    pub progress: Option<Progress>,
}

/// The group's runs, the oldest first. A CI entry stays after its `gh` call
/// has ended, until the same call comes again or newer ones need its place.
#[derive(Default)]
pub struct Runs(Mutex<State>);

#[derive(Default)]
struct State {
    last: u64,
    kept: Vec<(u64, Run)>,
}

/// A run whose connection is open.
struct Open<'a> {
    runs: &'a Runs,
    id: u64,
}

impl Drop for Open<'_> {
    fn drop(&mut self) {
        self.runs.state().kept.retain(|(id, _)| *id != self.id);
    }
}

impl Runs {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn list(&self) -> Vec<Run> {
        self.state().kept.iter().map(|(_, run)| run.clone()).collect()
    }

    /// Keeps `run`; none when only open runs are kept and there is no room.
    fn keep(&self, run: Run) -> Option<u64> {
        let mut state = self.state();
        if run.report.run.is_ci() {
            state.kept.retain(|(_, old)| (old.session, &old.report) != (run.session, &run.report));
        }
        if state.kept.len() >= KEPT {
            let oldest = state.kept.iter().position(|(_, old)| old.report.run.is_ci())?;
            state.kept.remove(oldest);
        }
        state.last += 1;
        let id = state.last;
        state.kept.push((id, run));
        Some(id)
    }

    fn progress(&self, id: u64, progress: Progress) {
        if let Some((_, run)) = self.state().kept.iter_mut().find(|(kept, _)| *kept == id) {
            run.progress = Some(progress);
        }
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
    // A short `gh` call can have ended.
    let Some(session) = ipc::peer_pid(stream).and_then(proc::session_of) else { return Ok(()) };
    let ci = report.run.is_ci();
    let runs: Arc<Runs> = hub.runs.clone();
    let Some(id) = runs.keep(Run { report, session, progress: None }) else { return refused("too many runs") };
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

/// Makes the folder for the group at `paths`. It has only the tools that
/// this machine has, so `command -v` finds no other.
#[cfg_attr(windows, expect(unused_variables, reason = "runs are watched on Unix only"))]
pub(crate) fn install(paths: &Paths, collab: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use crate::platform::{command_shell::link, search_path};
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

/// What a member's shell has beside its own environment `vars`, to stand
/// after it. The names are always set: a collab that a member starts for a
/// trial must not pass on the socket and the mark of the group around it.
/// An empty value is as none.
pub(crate) fn vars(data: &Path, vars: &[(String, String)]) -> Vec<(String, String)> {
    if cfg!(windows) {
        return Vec::new();
    }
    let dir = data.join(DIR);
    let found = || {
        let socket = std::fs::read_link(dir.join(SOCKET_LINK)).ok()?.into_os_string().into_string().ok()?;
        let path = match vars.iter().rfind(|(key, _)| key == "PATH") {
            Some((_, path)) => path.clone(),
            None => std::env::var("PATH").ok()?,
        };
        Some((socket, format!("{}:{path}", dir.to_str()?)))
    };
    let (socket, path) = found().unzip();
    let mut set = vec![(SOCKET.to_owned(), socket.unwrap_or_default()), (INSIDE.to_owned(), String::new())];
    set.extend(path.map(|path| ("PATH".to_owned(), path)));
    set
}

#[cfg(all(test, unix))]
mod tests;
