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

//! An OpenAI member's command: run in a group of its own (`proc`), its
//! input closed, its output and errors together; the group ends with it,
//! so background work in the group ends with it, and /stop or its time
//! ends the group at once.

use std::io::{self, PipeReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::platform::{
    capture::{Capture, Open, Output, Sink},
    proc,
};

/// The output a call keeps; the rest is counted.
const KEEP: usize = 64 << 10;
const CUT: &str = "[Output stopped before EOF. A process may still hold the pipe open. Send its output to a file to read it later.]";

/// How a command ended.
#[derive(Debug, PartialEq, Eq)]
pub enum End {
    Exited(Option<i32>),
    TimedOut,
    Stopped,
    /// Its move was asked (`Move`): it runs on, `Ran::held`.
    Handed,
}

#[derive(Debug)]
pub struct Ran {
    pub output: String,
    pub end: End,
    /// A command handed over: it runs, and its reader with it.
    pub held: Option<Held>,
}

/// A command still running, and the reader of its output.
pub struct Held {
    pub child: Child,
    pub(crate) capture: Capture,
}

impl std::fmt::Debug for Held {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Held").field("pid", &self.child.id()).finish()
    }
}

/// How a running command may move to the background: `asked` once the
/// person asks for it; `open` opens its output file.
pub struct Move<'a> {
    pub asked: &'a AtomicBool,
    pub(crate) open: Open,
}

#[derive(Clone, Copy, Default)]
pub struct Env<'a> {
    pub member: Option<&'a str>,
    pub target: Option<&'a Path>,
    pub vars: &'a [(String, String)],
}

impl Env<'_> {
    pub(super) fn apply(self, cmd: &mut Command) {
        crate::platform::run::inherit(cmd);
        cmd.envs(self.vars.iter().map(|(k, v)| (k, v)));
        if let Some(member) = self.member {
            cmd.env("COLLAB_MEMBER", member);
        }
        if let Some(target) = self.target {
            cmd.env(crate::harness::TARGET_VAR, target);
        }
    }

    pub(super) fn var(self, name: &str) -> Option<String> {
        use crate::platform::run::{env_key, var_os};
        let named = |key: &str| env_key(key.as_ref(), name);
        if let Some(member) = self.member.filter(|_| named("COLLAB_MEMBER")) {
            return Some(member.into());
        }
        if let Some(target) = self.target.filter(|_| named(crate::harness::TARGET_VAR)) {
            return target.to_str().map(str::to_owned);
        }
        match self.vars.iter().rev().find(|(key, _)| named(key)) {
            Some((_, value)) => Some(value.clone()),
            None => var_os(name).and_then(|v| v.into_string().ok()),
        }
    }
}

/// Runs `cmd` in the shell in `dir` until it exits, `timeout` passes or
/// `stop` is set; then whatever is left of its group is killed. `started`
/// is told its group's pid as it starts, to keep it; if it cannot, the
/// command is ended and that is the error. Stopped before it starts, it
/// never starts. `target`, when given, is its CARGO_TARGET_DIR.
pub fn run(cmd: &str, dir: &Path, target: Option<&Path>, timeout: Duration, stop: &AtomicBool, started: impl FnOnce(u32) -> io::Result<()>) -> io::Result<Ran> {
    run_moving(cmd, dir, Env { target, ..Env::default() }, timeout, stop, None, started)
}

/// `run`; with `moving`, a move asked while it runs returns it running
/// (`End::Handed`). A stop or its end comes first.
pub fn run_moving(
    cmd: &str,
    dir: &Path,
    env: Env<'_>,
    timeout: Duration,
    stop: &AtomicBool,
    moving: Option<Move>,
    started: impl FnOnce(u32) -> io::Result<()>,
) -> io::Result<Ran> {
    if stop.load(Ordering::Relaxed) {
        return Ok(Ran { output: String::new(), end: End::Stopped, held: None });
    }
    let (out, write) = io::pipe()?;
    let mut cmd = crate::platform::command_shell::merged(cmd);
    cmd.current_dir(dir).stdin(Stdio::null()).stdout(Stdio::from(write)).stderr(Stdio::null());
    env.apply(&mut cmd);
    run_piped(cmd, out, timeout, stop, moving, started)
}

fn run_piped(
    mut cmd: Command,
    out: PipeReader,
    timeout: Duration,
    stop: &AtomicBool,
    moving: Option<Move>,
    started: impl FnOnce(u32) -> io::Result<()>,
) -> io::Result<Ran> {
    if stop.load(Ordering::Relaxed) {
        return Ok(Ran { output: String::new(), end: End::Stopped, held: None });
    }
    let mut child = proc::spawn_tied(&mut cmd)?;
    drop(cmd);
    let pid = child.id();
    let (asked, open) = moving.map_or((None, None), |m| (Some(m.asked), Some(m.open)));
    let watched = started(pid).and_then(|()| {
        let capture = Capture::into(out, Sink::memory(KEEP, open))?;
        Ok((watch(&mut child, timeout, stop, asked), capture))
    });
    let watched = match watched {
        Ok((Ok(End::Handed), capture)) => return Ok(Ran { output: String::new(), end: End::Handed, held: Some(Held { child, capture }) }),
        watched => watched,
    };
    // End the group even when setup or the wait fails.
    let _ = proc::kill_groups(&[pid], false);
    let _ = child.wait();
    proc::ended(pid);
    let (end, capture) = watched?;
    Ok(Ran { output: output(capture)?, end: end?, held: None })
}

/// Ends a held command's group: its output so far, as a call keeps it.
pub fn end(mut held: Held) -> io::Result<String> {
    let pid = held.child.id();
    let _ = proc::kill_groups(&[pid], false);
    let _ = held.child.wait();
    proc::ended(pid);
    output(held.capture)
}

/// The output a call keeps: what the reader kept, and what it did not.
fn output(capture: Capture) -> io::Result<String> {
    let Output { kept, more, cut } = capture.finish()?;
    // valid UTF-8, the usual case, is taken as it is, not copied
    let mut output = String::from_utf8(kept).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    if more > 0 {
        output.push_str(&format!("\n[{more} bytes more not shown]"));
    }
    if cut {
        output.push('\n');
        output.push_str(CUT);
    }
    Ok(output)
}

/// Wait for the child, the deadline, cancellation or a move. `run_piped`
/// ends the group on every return but a move.
fn watch(child: &mut Child, timeout: Duration, stop: &AtomicBool, asked: Option<&AtomicBool>) -> io::Result<End> {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(End::Exited(status.code()));
        }
        if stop.load(Ordering::Relaxed) {
            return Ok(End::Stopped);
        }
        if asked.is_some_and(|asked| asked.load(Ordering::SeqCst)) {
            return Ok(End::Handed);
        }
        if start.elapsed() >= timeout {
            return Ok(End::TimedOut);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// Whether `kill(target, 0)` finds a process: `-pgid` a group. A killed
    /// process is gone once its parent reaps it, so this waits a little.
    fn alive(target: i32) -> bool {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            // SAFETY: signal 0 only asks whether the target exists
            let found = unsafe { libc::kill(target, 0) } == 0 || io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH);
            if !found || Instant::now() >= deadline {
                return found;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The leader's pid (its group) and its background child's, as the
    /// command wrote them to `f`.
    fn pids(f: &Path) -> (i32, i32) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let s = std::fs::read_to_string(f).unwrap_or_default();
            if let Some((a, b)) = s.trim().split_once(' ') {
                return (a.parse().unwrap(), b.parse().unwrap());
            }
            assert!(Instant::now() < deadline, "the command never wrote its pids");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_command_runs_and_its_output_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let start = Instant::now();
        let ran = run("echo hi; echo err >&2; exit 3", dir.path(), None, Duration::from_secs(10), &AtomicBool::new(false), |_| Ok(())).unwrap();
        assert_eq!(ran.end, End::Exited(Some(3)));
        assert_eq!(ran.output, "hi\nerr\n");
        assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
    }

    #[test]
    fn a_command_builds_in_the_target_it_is_given() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("build");
        let ran = run("printf %s \"$CARGO_TARGET_DIR\"", dir.path(), Some(&target), Duration::from_secs(10), &AtomicBool::new(false), |_| Ok(())).unwrap();
        assert_eq!(ran.output, target.to_str().unwrap());
    }

    #[test]
    fn stop_ends_the_command_and_what_it_started() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("pids");
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let (stop2, f2) = (stop.clone(), f.clone());
        let setter = std::thread::spawn(move || {
            let p = pids(&f2);
            stop2.store(true, Ordering::Relaxed);
            p
        });
        let ran = run("sleep 300 & echo $$ $! > pids; sleep 300", dir.path(), None, Duration::from_secs(60), &stop, |_| Ok(())).unwrap();
        let (leader, child) = setter.join().unwrap();
        assert_eq!(ran.end, End::Stopped);
        assert!(!alive(-leader), "group {leader} lives on");
        assert!(!alive(child), "its background child {child} lives on");
    }

    #[test]
    fn a_command_stopped_before_it_starts_never_runs() {
        let dir = tempfile::tempdir().unwrap();
        let mut told = false;
        let ran = run("touch ran", dir.path(), None, Duration::from_secs(10), &AtomicBool::new(true), |_| {
            told = true;
            Ok(())
        })
        .unwrap();
        assert_eq!(ran.end, End::Stopped);
        assert!(!told, "started was told of a command that never ran");
        std::thread::sleep(Duration::from_millis(200));
        assert!(!dir.path().join("ran").exists());
    }

    #[test]
    fn a_command_whose_group_cannot_be_kept_is_ended() {
        let dir = tempfile::tempdir().unwrap();
        let mut told = None;
        let err = run("sleep 1; touch ran", dir.path(), None, Duration::from_secs(60), &AtomicBool::new(false), |pid| {
            told = Some(pid);
            Err(io::Error::other("no db"))
        })
        .unwrap_err();
        assert_eq!(err.to_string(), "no db");
        let pid = told.unwrap() as i32;
        assert!(!alive(-pid), "group {pid} lives on");
        std::thread::sleep(Duration::from_millis(1200));
        assert!(!dir.path().join("ran").exists());
    }

    #[test]
    fn a_command_past_its_time_is_ended() {
        let dir = tempfile::tempdir().unwrap();
        let start = Instant::now();
        let ran = run("sleep 300", dir.path(), None, Duration::from_millis(200), &AtomicBool::new(false), |_| Ok(())).unwrap();
        assert_eq!(ran.end, End::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_write_end_left_open_does_not_hold_a_completed_cancelled_or_timed_out_command() {
        use std::io::Write;
        use std::sync::{Arc, mpsc};
        for (cmd, limit, expected) in [
            ("exit 0", Duration::from_secs(30), End::Exited(Some(0))),
            ("sleep 30", Duration::from_secs(30), End::Stopped),
            ("sleep 30", Duration::from_millis(100), End::TimedOut),
        ] {
            let (read, mut write) = io::pipe().unwrap();
            write.write_all(b"kept output\n").unwrap();
            let mut command = crate::platform::command_shell::merged(cmd);
            command.stdin(Stdio::null()).stdout(Stdio::from(write.try_clone().unwrap())).stderr(Stdio::null());
            let stop = Arc::new(AtomicBool::new(false));
            let worker_stop = stop.clone();
            let (begun, started) = mpsc::channel();
            let (done, result) = mpsc::channel();
            let worker = std::thread::spawn(move || {
                let ran = run_piped(command, read, limit, &worker_stop, None, |_| begun.send(()).map_err(io::Error::other));
                let _ = done.send(ran);
            });
            started.recv_timeout(Duration::from_secs(5)).unwrap();
            if expected == End::Stopped {
                stop.store(true, Ordering::Relaxed);
            }
            let got = result.recv_timeout(Duration::from_secs(3));
            drop(write); // Release the reader even when the assertion fails.
            worker.join().unwrap();
            let got = got.expect("the open pipe kept the command from returning").unwrap();
            assert_eq!(got.end, expected);
            assert!(got.output.starts_with("kept output\n"), "{}", got.output);
            assert!(got.output.ends_with(CUT), "{}", got.output);
        }
    }

    #[test]
    fn what_a_command_leaves_in_the_background_ends_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let ran = run("sleep 300 & echo $$ $! > pids", dir.path(), None, Duration::from_secs(60), &AtomicBool::new(false), |_| Ok(())).unwrap();
        assert_eq!(ran.end, End::Exited(Some(0)));
        let (leader, child) = pids(&dir.path().join("pids"));
        assert!(!alive(-leader), "group {leader} lives on");
        assert!(!alive(child), "its background child {child} lives on");
    }

    #[test]
    fn output_past_the_limit_is_counted_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let ran = run("head -c 70000 /dev/zero | tr '\\0' a", dir.path(), None, Duration::from_secs(10), &AtomicBool::new(false), |_| Ok(())).unwrap();
        assert!(ran.output.starts_with(&"a".repeat(KEEP)));
        assert!(ran.output.ends_with(&format!("[{} bytes more not shown]", 70000 - KEEP)), "{}", &ran.output[KEEP..]);
    }
}
