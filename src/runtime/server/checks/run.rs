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

//! One check's run: its worktree, its commands within the time limit and a
//! stop, the end of their output, and the receipt row of each.

use super::*;
use std::io::{Read, Seek, SeekFrom};
use std::process::{ExitStatus, Stdio};

const CHECK_LIMIT: Duration = Duration::from_secs(600);
pub(super) const WORKTREE_LIMIT: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(20);

pub(in crate::runtime::server) fn check_limit(data: &Path) -> Duration {
    let path = data.join("check-timeout");
    match std::fs::read_to_string(&path) {
        Ok(line) => {
            if let Ok(seconds) = line.trim().parse::<u64>()
                && seconds != 0
            {
                return Duration::from_secs(seconds);
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => return CHECK_LIMIT,
        Err(_) => {}
    }
    crate::log!("collab: {} must contain a positive number of seconds; using {}", path.display(), CHECK_LIMIT.as_secs());
    CHECK_LIMIT
}

/// Free space under which a failed check says its build may have run
/// out of room.
const LOW_SPACE: u64 = 1 << 30;

/// The line a failed check adds when its build directory has little
/// room left: a memory disk fills sooner than a drive.
pub(in crate::runtime::server) fn space_note(target: &Path, free: Option<u64>) -> String {
    match free {
        Some(n) if n < LOW_SPACE => format!("\n{}", space_line(target, n)),
        _ => String::new(),
    }
}

/// How much room the build directory `target` has, `free` bytes, and what to do.
pub(in crate::runtime::server) fn space_line(target: &Path, free: u64) -> String {
    format!("The build directory {} has {} MB free. Free space there or change build-dir.", target.display(), free >> 20)
}

pub(super) enum Outcome {
    Pass,
    Failed(String),
    Late(String),
    Signal(String),
}

/// The receipt rows of a check's commands, in their order; none for a check
/// with no recorded delivery.
pub(super) struct CommandRows<'a> {
    hub: &'a Hub,
    task: i64,
    delivery: Option<i64>,
    ids: Vec<i64>,
}

impl<'a> CommandRows<'a> {
    pub(super) fn of(hub: &'a Hub, task: i64, delivery: Option<i64>) -> Self {
        let ids = delivery.map_or(Ok(Vec::new()), |number| hub.read(|s| s.check_rows(task, number))).unwrap_or_else(|e| {
            crate::log!("collab: could not read task {task}'s receipt: {e}");
            Vec::new()
        });
        Self { hub, task, delivery, ids }
    }

    /// Writes the state of command `i`.
    fn set(&self, i: usize, result: ReceiptResult, reason: Option<&str>, took: Option<Duration>) {
        let Some(&row) = self.ids.get(i) else { return };
        let ms = took.map(|t| i64::try_from(t.as_millis()).unwrap_or(i64::MAX));
        self.hub.write_receipt(self.task, |s| s.set_receipt(row, result, reason, ms));
    }

    /// The commands run again from the first: what each said is no result.
    fn again(&self) {
        let Some(number) = self.delivery else { return };
        let none = ReceiptRows { sha: None, tree: None, rows: &[] };
        self.hub.write_receipt(self.task, |s| s.rearm_receipt(self.task, number, &none).map(|()| true));
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn check_work(
    hub: &Hub,
    root: &Path,
    data: &Path,
    id: i64,
    commit: &str,
    checks: &Checks,
    rows: &CommandRows,
    stop: &dyn Fn() -> bool,
) -> Result<Outcome, String> {
    if let Checks::Unreadable(why) = checks {
        return Err(why.clone());
    }
    let short = &commit[..commit.len().min(7)];
    let dir = data.join("checks").join(format!("{id}-{short}"));
    let d = dir.to_string_lossy();
    let remove = [worktree::remove(), &[&d]].concat();
    let git = |args: &[&str], stop: &dyn Fn() -> bool| {
        run_limited(Command::new("git").arg("-C").arg(root).args(args).env("GIT_TERMINAL_PROMPT", "0"), WORKTREE_LIMIT, stop)
    };
    let limit = check_limit(data);
    let target = crate::platform::scratch::check_build(data);
    let prepare = || {
        // also without its folder: git adds none over a locked record
        match git(&remove, stop).map_err(|e| format!("git worktree remove: {e}"))?.0 {
            End::Stopped => return Ok(false),
            End::Late => return Err("git worktree remove timed out".into()),
            _ => {}
        }
        let (end, tail) = git(&[worktree::add(), &["--detach", "--force", &d, commit]].concat(), stop).map_err(|e| format!("git worktree add: {e}"))?;
        match end {
            End::Exit(s) if s.success() => Ok(true),
            End::Stopped => Ok(false),
            End::Late => Err(format!("git worktree add timed out (limit: {} s)\n{tail}", WORKTREE_LIMIT.as_secs())),
            End::Exit(s) => Err(format!("git worktree add failed ({s})\n{tail}")),
        }
    };
    let commands = |budget: Duration, start: Instant| {
        for (i, cmd) in checks.commands().enumerate() {
            if stop() {
                return Ok(Outcome::Pass);
            }
            rows.set(i, ReceiptResult::Running, None, None);
            let began = Instant::now();
            let (end, tail) = run_counted(
                crate::platform::command_shell::command(cmd).current_dir(&dir).env("CARGO_TARGET_DIR", &target),
                budget.saturating_sub(start.elapsed()),
                stop,
                &|progress| hub.check_progress(id, commit, progress),
            )
            .map_err(|e| format!("could not run `{cmd}`: {e}"))?;
            let took = began.elapsed();
            let details = |why| format!("{why}{}\n```\n{tail}\n```", space_note(&target, crate::platform::scratch::free_bytes(&target)));
            let (row, reason, outcome) = match end {
                End::Exit(s) if s.success() => {
                    rows.set(i, ReceiptResult::Pass, None, Some(took));
                    continue;
                }
                End::Exit(s) => match crate::platform::proc::signal_of(s) {
                    Some(n) => {
                        let why = format!("`{cmd}` was killed by signal {n} from outside collab after {:.1} s", start.elapsed().as_secs_f64());
                        (ReceiptResult::Killed, format!("signal {n}"), Outcome::Signal(details(why)))
                    }
                    None => (ReceiptResult::Fail, s.to_string(), Outcome::Failed(details(format!("`{cmd}` failed ({s})")))),
                },
                End::Late => {
                    let limit = limit.as_secs();
                    let why = format!(
                        "The check timed out (limit: {limit} s) at `{cmd}`. To raise the limit, set `check-timeout` in the project data directory (seconds)."
                    );
                    // the check's, not this command's: the ones before used some of it
                    (ReceiptResult::TimedOut, format!("check limit: {limit} s"), Outcome::Late(details(why)))
                }
                // by /stop, or by collab's own stop, after which it runs again
                End::Stopped => return Ok(Outcome::Pass),
            };
            rows.set(i, row, Some(&reason), Some(took));
            return Ok(outcome);
        }
        Ok(Outcome::Pass)
    };
    // a memory disk that fills mid-build would fail it for no fault of its own
    super::builds::make_room(hub, data, &target, LOW_SPACE, stop)?;
    let mut budget = limit;
    let mut retried = false;
    loop {
        let prepared = prepare();
        let added = prepared == Ok(true);
        let start = Instant::now();
        let run = prepared.and_then(|ready| if ready { commands(budget, start) } else { Ok(Outcome::Pass) });
        budget = budget.saturating_sub(start.elapsed());
        // A stopped collab leaves its worktree for the next check to remove.
        // A command can remove the folder: its record goes all the same.
        if !hub.is_stopping() && (added || dir.exists()) {
            match git(&remove, &|| hub.is_stopping()) {
                Ok((End::Exit(s), _)) if s.success() => {}
                Ok((End::Stopped, _)) => {}
                _ => crate::log!("collab: could not remove check worktree {d}"),
            }
        }
        match run {
            Ok(Outcome::Signal(why)) if !retried && !stop() && !budget.is_zero() => {
                retried = true;
                rows.again();
                let text = format!("Task {id}'s check at {short} was interrupted. Retrying once within the same time limit.\n{why}");
                let about = About { task: Some(id), sha: Some(commit.to_owned()), step: Some("check.retry".into()), ..About::default() };
                hub.notice_to("check", &text, None, about).map_err(|e| e.to_string())?;
            }
            result => return result,
        }
    }
}

#[derive(Debug)]
pub(in crate::runtime::server) enum End {
    Exit(ExitStatus),
    Late,
    Stopped,
}

/// A file avoids a full output pipe blocking the child. Read only the end
/// so a noisy check cannot exhaust memory as it finishes.
pub(in crate::runtime::server) fn run_limited(cmd: &mut Command, limit: Duration, stop: &dyn Fn() -> bool) -> io::Result<(End, String)> {
    run_limited_with_clock(cmd, limit, stop, Instant::elapsed)
}

pub(in crate::runtime::server) fn run_limited_with_clock(
    cmd: &mut Command,
    limit: Duration,
    stop: &dyn Fn() -> bool,
    elapsed: impl FnMut(&Instant) -> Duration,
) -> io::Result<(End, String)> {
    run_watched(cmd, limit, stop, elapsed, None)
}

/// As `run_limited`, and `seen` gets each change of a nextest run's
/// progress in the output while it runs, then None once it ends.
pub(in crate::runtime::server) fn run_counted(
    cmd: &mut Command,
    limit: Duration,
    stop: &dyn Fn() -> bool,
    seen: &dyn Fn(Option<crate::nextest::Progress>),
) -> io::Result<(End, String)> {
    run_watched(cmd, limit, stop, Instant::elapsed, Some(seen))
}

/// How often a counted command's new output is read.
const COUNT_EVERY: Duration = Duration::from_millis(250);
/// The most output one read takes, so /stop and the limit wait no longer.
const COUNT_BYTES: u64 = 256 * 1024;

fn run_watched(
    cmd: &mut Command,
    limit: Duration,
    stop: &dyn Fn() -> bool,
    mut elapsed: impl FnMut(&Instant) -> Duration,
    seen: Option<&dyn Fn(Option<crate::nextest::Progress>)>,
) -> io::Result<(End, String)> {
    use crate::platform::proc;

    if stop() {
        return Ok((End::Stopped, String::new()));
    }
    if limit.is_zero() {
        return Ok((End::Late, String::new()));
    }
    // A second handle has its own offset: reading it does not move where
    // the command writes. Its path goes at once, so a crash leaves no file;
    // where an open file cannot lose its path, it goes at the end.
    let (mut out, mut count) = match seen {
        Some(seen) => {
            let named = tempfile::NamedTempFile::new()?;
            let reader = named.reopen()?;
            let (file, path) = named.into_parts();
            let path = match std::fs::remove_file(&path) {
                Ok(()) => {
                    let _ = path.keep();
                    None
                }
                Err(_) => Some(path),
            };
            (file, Some((seen, reader, path, crate::nextest::Nextest::default(), Vec::new(), Instant::now())))
        }
        None => (tempfile::tempfile()?, None),
    };
    cmd.stdin(Stdio::null()).stdout(out.try_clone()?).stderr(out.try_clone()?);
    let start = Instant::now();
    let mut child = proc::spawn_tied(cmd)?;
    let pid = child.id();
    let end = loop {
        if stop() {
            break Ok(End::Stopped);
        }
        if let Some((seen, reader, _, run, buf, at)) = &mut count
            && at.elapsed() >= COUNT_EVERY
        {
            *at = Instant::now();
            buf.clear();
            if Read::take(&*reader, COUNT_BYTES).read_to_end(buf).is_ok() && run.feed(buf) {
                seen(run.progress());
            }
        }
        match child.try_wait() {
            Ok(Some(s)) => break Ok(End::Exit(s)),
            Ok(None) if elapsed(&start) < limit => thread::sleep(POLL),
            Ok(None) => break Ok(End::Late),
            Err(e) => break Err(e),
        }
    };
    let reaped = matches!(end, Ok(End::Exit(_)));
    // A shell can exit successfully without waiting for its background
    // jobs. End its group before another command starts.
    if !reaped || proc::group_left(pid) {
        if let Err(e) = proc::kill_group(pid) {
            if proc::group_left(pid) {
                crate::log!("collab: could not kill check process group {pid}: {e}");
            }
            if !reaped {
                let _ = child.kill();
            }
        }
        if !reaped {
            let reaping = Instant::now();
            while !matches!(child.try_wait(), Ok(Some(_))) && reaping.elapsed() < Duration::from_secs(1) {
                thread::sleep(POLL);
            }
        }
    }
    proc::ended(pid);
    if let Some((seen, _, _, run, ..)) = &count
        && run.progress().is_some()
    {
        seen(None);
    }
    let mut bytes = Vec::new();
    out.seek(SeekFrom::Start(out.metadata()?.len().saturating_sub(TAIL_BYTES as u64)))?;
    out.take(TAIL_BYTES as u64).read_to_end(&mut bytes)?;
    Ok((end?, last_lines(&bytes)))
}
