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

//! Only one Branch preview reads Git at a time. A later choice replaces
//! the queued request, not the job that is still stopping.

use super::*;
use crate::app::DiffFile;
use crate::platform::paths::MainFlow;
use crate::runtime::server::stack::fork_point;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
pub(super) struct State {
    active: Option<Arc<AtomicBool>>,
    next: Option<Request>,
    note: Option<String>,
}

impl Drop for State {
    fn drop(&mut self) {
        if let Some(stop) = &self.active {
            stop.store(true, Ordering::Relaxed);
        }
    }
}

struct Request {
    id: String,
    root: PathBuf,
    dir: Option<PathBuf>,
    flow: MainFlow,
}

impl App {
    pub(crate) fn pick_branch_row(&mut self, id: &str) {
        if !id.is_empty()
            && !self.review.branch_query.is_empty()
            && !id
                .strip_prefix("c:")
                .is_some_and(|short| self.log.iter().flat_map(|log| &log.0).any(|commit| commit.short == short && self.branch_commit_matches(commit)))
        {
            return;
        }
        if id == "c:more" {
            self.review.branch_all = true;
            return;
        }
        // Tern can send a select and an activate for the same row.
        if self.branch_pick == id && (self.branch_preview_reading() || self.diff.as_ref().is_some_and(|d| d.0.is_none() && d.1 == id)) {
            return;
        }
        self.stop_branch_preview(false);
        self.review.preview.note = None;
        self.branch_pick = id.to_owned();
        self.diff = None;
        let dir = if let Some(name) = id.strip_prefix("m:") {
            let Some(a) = self.agents.iter().find(|a| a.name == name && !a.removed) else { return };
            Some(a.dir.clone())
        } else if id.starts_with("c:") {
            None
        } else {
            return;
        };
        self.review.preview.next = Some(Request { id: id.to_owned(), root: self.paths.root.clone(), dir, flow: self.hub.main_flow });
        self.start_branch_preview();
    }

    fn start_branch_preview(&mut self) {
        if self.review.preview.active.is_some() {
            return;
        }
        let Some(req) = self.review.preview.next.take() else { return };
        let stop = Arc::new(AtomicBool::new(false));
        self.review.preview.active = Some(stop.clone());
        let Some(tx) = self.tx.clone() else {
            // Static screen fixtures do not have an event loop.
            let got = req.read(&stop);
            return self.branch_preview_ready(req.id, got);
        };
        if let Err(e) = crate::platform::log::spawn(std::thread::Builder::new().name("branch preview".into()), move || {
            let got = req.read(&stop);
            let _ = tx.send(Ev::BranchPreview(req.id, got));
        }) {
            self.branch_preview_ready(self.branch_pick.clone(), Err(e.to_string()));
        }
    }

    fn branch_preview_reading(&self) -> bool {
        let state = &self.review.preview;
        state.next.is_some() || state.active.as_ref().is_some_and(|s| !s.load(Ordering::Relaxed))
    }

    pub(in crate::app) fn branch_preview_ready(&mut self, id: String, got: Result<Vec<DiffFile>, String>) {
        let active = self.review.preview.active.take();
        if self.panel.is_some_and(|(p, _)| p == Panel::Branch) {
            if id == self.branch_pick && active.is_some_and(|s| !s.load(Ordering::Relaxed)) {
                match got {
                    Ok(files) => self.diff = Some((None, id, files, 0)),
                    Err(reason) => self.review.preview.note = Some(error_note(&reason)),
                }
            }
            self.start_branch_preview();
        } else {
            self.stop_branch_preview(false);
        }
    }

    pub(crate) fn stop_branch_preview(&mut self, show: bool) {
        if show && self.branch_preview_reading() {
            self.review.preview.note = Some("Preview stopped.".into());
        }
        self.review.preview.next = None;
        if let Some(stop) = &self.review.preview.active {
            stop.store(true, Ordering::Relaxed);
        }
    }

    pub(crate) fn branch_preview_note(&self) -> Option<&str> {
        if self.branch_preview_reading() { Some("Reading changes…") } else { self.review.preview.note.as_deref() }
    }
}

impl Request {
    fn read(&self, stop: &AtomicBool) -> Result<Vec<DiffFile>, String> {
        self.read_diff(stop).map_err(|e| e.to_string())
    }

    fn read_diff(&self, stop: &AtomicBool) -> io::Result<Vec<DiffFile>> {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let git = |dir: &Path, args: &[&str], diff| git(dir, args, diff, &|| stop.load(Ordering::Relaxed) || std::time::Instant::now() >= deadline);
        let out = if let Some(dir) = &self.dir {
            let in_root = |args: &[&str]| git(&self.root, args, false).ok();
            let head = git(dir, &["rev-parse", "HEAD"], false).ok();
            let base = match head.and_then(|head| fork_point(&in_root, head.trim(), self.flow)) {
                Some(fork) => fork.at,
                None => git(&self.root, &["rev-parse", "HEAD"], false)?,
            };
            let mut out = git(dir, &["diff", base.trim()], false)?;
            // New files are not in `git diff`. --no-index exits 1 when
            // it finds a difference; -z leaves names unquoted.
            for path in git(dir, &["ls-files", "-z", "--others", "--exclude-standard"], false)?.split('\0').filter(|p| !p.is_empty()) {
                out.push('\n');
                out.push_str(&git(dir, &["diff", "--no-index", "--", "/dev/null", path], true)?);
            }
            out
        } else if let Some(hash) = self.id.strip_prefix("c:") {
            git(&self.root, &["show", "--format=", hash], false)?
        } else {
            String::new()
        };
        Ok(super::text::split_diff(&out))
    }
}

pub(in crate::app) fn git(dir: &Path, args: &[&str], diff: bool, stopped: &dyn Fn() -> bool) -> io::Result<String> {
    let interrupted = || io::Error::new(io::ErrorKind::Interrupted, "Git did not finish.");
    if stopped() {
        return Err(interrupted());
    }
    if !crate::platform::git::apple_tools_available(stopped) {
        return Err(if stopped() { interrupted() } else { io::Error::other("Install the Apple command line tools to use Git.") });
    }
    let mut stderr = tempfile::tempfile()?;
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C").arg(dir).args(args).env("GIT_TERMINAL_PROMPT", "0").stderr(stderr.try_clone()?);
    let (out, status) = crate::platform::proc::run_command_polling(&mut cmd, stopped, Duration::from_millis(2))?.ok_or_else(interrupted)?;
    if status.success() || (diff && status.code() == Some(1)) {
        return Ok(String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()));
    }
    stderr.seek(SeekFrom::Start(0))?;
    let mut line = Vec::new();
    BufReader::new(stderr.take(4096)).read_until(b'\n', &mut line)?;
    let reason = String::from_utf8_lossy(&line);
    Err(io::Error::other(if reason.trim().is_empty() { format!("git {}: {status}", args[0]) } else { reason.trim().to_owned() }))
}

fn error_note(why: &str) -> String {
    let mut why = crate::text::secrets::mask(why.lines().next().unwrap_or_default());
    why.retain(|c| !c.is_control());
    if why.len() > 180 {
        why.truncate(why.floor_char_boundary(180));
        why.push('…');
    }
    format!("Could not read changes: {why}")
}
