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
//! so nothing it left in the background outlives the call, and /stop or
//! its time ends the group at once.

use std::io::{self, Read};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::platform::proc;

/// The output a call keeps; the rest is counted.
const KEEP: usize = 64 << 10;

/// How a command ended.
#[derive(Debug, PartialEq, Eq)]
pub enum End {
    Exited(Option<i32>),
    TimedOut,
    Stopped,
}

#[derive(Debug)]
pub struct Ran {
    pub output: String,
    pub end: End,
}

/// What the reader thread gives: the output kept and the bytes past it.
type Kept = io::Result<(Vec<u8>, usize)>;

/// Runs `cmd` in the shell in `dir` until it exits, `timeout` passes or
/// `stop` is set; then whatever is left of its group is killed. `started`
/// is told its group's pid as it starts, to keep it; if it cannot, the
/// command is ended and that is the error. Stopped before it starts, it
/// never starts.
pub fn run(cmd: &str, dir: &Path, timeout: Duration, stop: &AtomicBool, started: impl FnOnce(u32) -> io::Result<()>) -> io::Result<Ran> {
    if stop.load(Ordering::Relaxed) {
        return Ok(Ran { output: String::new(), end: End::Stopped });
    }
    let mut c = crate::platform::command_shell::merged(cmd);
    c.current_dir(dir).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = proc::spawn_tied(&mut c)?;
    let pid = child.id();
    let watched = watch(&mut child, pid, timeout, stop, started);
    // every way out once it runs: its leader or what it left, the group
    // ends here, and the reader then sees its output close
    let _ = proc::kill_groups(&[pid], false);
    let _ = child.wait();
    proc::ended(pid);
    let (end, reader) = watched?;
    let (kept, more) = reader.join().map_err(|_| io::Error::other("the command's output reader panicked"))??;
    // valid UTF-8, the usual case, is taken as it is, not copied
    let mut output = String::from_utf8(kept).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    if more > 0 {
        output.push_str(&format!("\n[{more} bytes more not shown]"));
    }
    Ok(Ran { output, end })
}

/// `child` told to `started`, its output read on a thread of its own, and
/// waited on until it exits, `timeout` passes or `stop` is set; `run` ends
/// its group whatever comes of this.
fn watch(
    child: &mut std::process::Child,
    pid: u32,
    timeout: Duration,
    stop: &AtomicBool,
    started: impl FnOnce(u32) -> io::Result<()>,
) -> io::Result<(End, std::thread::JoinHandle<Kept>)> {
    started(pid)?;
    let mut out = child.stdout.take().ok_or_else(|| io::Error::other("the command's output was not piped"))?;
    let reader = std::thread::Builder::new().spawn(move || -> Kept {
        let (mut kept, mut more, mut buf) = (Vec::new(), 0usize, [0u8; 8192]);
        loop {
            let n = match out.read(&mut buf) {
                Ok(0) => return Ok((kept, more)),
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            let room = KEEP.saturating_sub(kept.len()).min(n);
            kept.extend_from_slice(&buf[..room]);
            more += n - room;
        }
    })?;
    let start = Instant::now();
    let end = loop {
        if let Some(status) = child.try_wait()? {
            break End::Exited(status.code());
        }
        if stop.load(Ordering::Relaxed) {
            break End::Stopped;
        }
        if start.elapsed() >= timeout {
            break End::TimedOut;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    Ok((end, reader))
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
        let ran = run("echo hi; echo err >&2; exit 3", dir.path(), Duration::from_secs(10), &AtomicBool::new(false), |_| Ok(())).unwrap();
        assert_eq!(ran.end, End::Exited(Some(3)));
        assert_eq!(ran.output, "hi\nerr\n");
        assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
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
        let ran = run("sleep 300 & echo $$ $! > pids; sleep 300", dir.path(), Duration::from_secs(60), &stop, |_| Ok(())).unwrap();
        let (leader, child) = setter.join().unwrap();
        assert_eq!(ran.end, End::Stopped);
        assert!(!alive(-leader), "group {leader} lives on");
        assert!(!alive(child), "its background child {child} lives on");
    }

    #[test]
    fn a_command_stopped_before_it_starts_never_runs() {
        let dir = tempfile::tempdir().unwrap();
        let mut told = false;
        let ran = run("touch ran", dir.path(), Duration::from_secs(10), &AtomicBool::new(true), |_| {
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
        let err = run("sleep 1; touch ran", dir.path(), Duration::from_secs(60), &AtomicBool::new(false), |pid| {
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
        let ran = run("sleep 300", dir.path(), Duration::from_millis(200), &AtomicBool::new(false), |_| Ok(())).unwrap();
        assert_eq!(ran.end, End::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn what_a_command_leaves_in_the_background_ends_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let ran = run("sleep 300 & echo $$ $! > pids", dir.path(), Duration::from_secs(60), &AtomicBool::new(false), |_| Ok(())).unwrap();
        assert_eq!(ran.end, End::Exited(Some(0)));
        let (leader, child) = pids(&dir.path().join("pids"));
        assert!(!alive(-leader), "group {leader} lives on");
        assert!(!alive(child), "its background child {child} lives on");
    }

    #[test]
    fn output_past_the_limit_is_counted_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let ran = run("head -c 70000 /dev/zero | tr '\\0' a", dir.path(), Duration::from_secs(10), &AtomicBool::new(false), |_| Ok(())).unwrap();
        assert!(ran.output.starts_with(&"a".repeat(KEEP)));
        assert!(ran.output.ends_with(&format!("[{} bytes more not shown]", 70000 - KEEP)), "{}", &ran.output[KEEP..]);
    }
}
