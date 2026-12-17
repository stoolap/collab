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

//! An OpenAI member's command collab died under: at collab's next start,
//! before any member resumes, each command kept as started is looked at
//! Only a group proven its own is killed: its leader
//! alive, started when it was kept; else it is left and the member told.
//! On Windows the job of a command ends with collab (`proc`), so none is
//! left to look at.

use crate::store::Session;

/// What collab's start found of a command kept as started.
#[derive(Debug, PartialEq, Eq)]
pub enum Swept {
    /// Its group was still running, and it was killed.
    Stopped,
    /// No process of its group was left.
    Gone,
    /// It may still run: its group's leader is gone or not the one kept,
    /// but the group is not, so it is not proven ours.
    Unknown(i64),
    /// collab died before its group was kept.
    NoGroup,
}

impl Swept {
    /// What the member reads as the call's output.
    pub fn note(&self) -> String {
        match self {
            Swept::Stopped => "[collab] collab restarted while this command still ran, and stopped it. Check what it left before you run it again.".into(),
            Swept::Gone => "[collab] collab restarted after this command started; no process of it was left, so its result is unknown. Check the files and state before you run it again.".into(),
            Swept::Unknown(pgid) => format!(
                "[collab] collab restarted while this command may still run (process group {pgid}): it was not stopped, as it could not be proven this command. Check before you run it again."
            ),
            Swept::NoGroup => "[collab] collab restarted as this command started; whether it runs still is unknown. Check the files and state before you run it again.".into(),
        }
    }

    /// What the member reads of background job `id`, running `command`
    /// into `output`, that collab stopped running under.
    pub fn job_note(&self, id: &str, command: &str, output: &str) -> String {
        let command = command.trim().lines().next().unwrap_or_default();
        let command: String = command.chars().take(200).collect();
        let job = format!("Background job {id} (`{command}`, output in {output})");
        match self {
            Swept::Stopped => format!(
                "[collab] {job} was stopped: collab ended unexpectedly while it ran, and stopped it at its next start. Run it again if you still need it."
            ),
            Swept::Gone => format!(
                "[collab] {job} has an unknown result: collab ended unexpectedly while it ran, and no process of it was left. Read its output file before you run it again."
            ),
            Swept::Unknown(pgid) => format!(
                "[collab] {job} may still run (process group {pgid}): collab ended unexpectedly, and the group could not be proven the job's, so it was not stopped. Check before you run it again."
            ),
            Swept::NoGroup => {
                format!("[collab] {job} has an unknown result: collab ended unexpectedly as it started. Check the files and state before you run it again.")
            }
        }
    }
}

/// Linux counts a start in ticks since boot, the same again after a reboot
/// for an early process: the low 40 bits hold them (348 years at 100 Hz),
/// the bits above this boot's.
#[cfg(target_os = "linux")]
const TICKS: u32 = 40;

/// This boot, as 23 bits of its boot id; 0 if it cannot be read, as every
/// boot then, so a start is told apart by its ticks alone.
#[cfg(target_os = "linux")]
fn boot() -> i64 {
    static BOOT: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    *BOOT.get_or_init(|| {
        let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok();
        id.and_then(|s| i64::from_str_radix(s.get(..6)?, 16).ok()).map_or(0, |b| b & 0x7f_ffff)
    })
}

/// When process `pid` started, as the system counts it, on Linux with the
/// boot it started in; none if it is gone or this system cannot say.
pub fn started_at(pid: u32) -> Option<i64> {
    #[cfg(target_os = "linux")]
    {
        // field 22, starttime: after the name's closing paren, the 20th
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let ticks: i64 = stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.parse().ok()?;
        Some(boot() << TICKS | ticks & ((1 << TICKS) - 1))
    }
    #[cfg(target_os = "macos")]
    {
        let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        // SAFETY: info is a proc_bsdinfo of `size` bytes, which this fills
        let n = unsafe { libc::proc_pidinfo(pid as libc::c_int, libc::PROC_PIDTBSDINFO, 0, info.as_mut_ptr().cast(), size) };
        // SAFETY: a full answer filled it
        (n == size).then(|| unsafe { info.assume_init() }).map(|i| i.pbi_start_tvsec as i64 * 1_000_000 + i.pbi_start_tvusec as i64)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
}

/// Looks at group `pgid` whose leader started at `started`; kills it if it
/// is proven the one kept.
#[cfg(unix)]
pub fn sweep_group(pgid: i64, started: i64) -> Swept {
    let Ok(pid) = i32::try_from(pgid) else { return Swept::Gone };
    if pid <= 1 {
        return Swept::Gone;
    }
    // kept in another boot: nothing of it can run now, whatever has its pid
    #[cfg(target_os = "linux")]
    if started >> TICKS != boot() {
        return Swept::Gone;
    }
    if started_at(pid as u32) == Some(started) {
        // SAFETY: a signal to a group proven the command's
        unsafe { libc::kill(-pid, libc::SIGKILL) };
        return Swept::Stopped;
    }
    // SAFETY: signal 0 only asks whether the group has a process
    let none = unsafe { libc::kill(-pid, 0) } != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
    if none { Swept::Gone } else { Swept::Unknown(pgid) }
}

/// Every shell call kept as started, looked at and kept done with what the
/// member is to read; at collab's start, before members resume.
pub fn sweep(s: &Session) -> stoolap::Result<usize> {
    let mut open = Vec::new();
    s.calls_started("shell", &mut open)?;
    for (session, call, group) in &open {
        let swept = match *group {
            None => Swept::NoGroup,
            #[cfg(unix)]
            Some((pgid, started)) => sweep_group(pgid, started),
            // a job ends with collab
            #[cfg(windows)]
            Some(_) => Swept::Gone,
        };
        // not the command's own answer: the model reads it as an error
        s.call_done(session, call, &swept.note(), true)?;
    }
    let shells = open.len();
    open.clear();
    // a background job collab died under: its end, which the member reads
    // as its next turn begins (`jobs::Jobs::load`)
    s.calls_started("job", &mut open)?;
    for (session, call, group) in &open {
        let swept = match *group {
            None => Swept::NoGroup,
            #[cfg(unix)]
            Some((pgid, started)) => sweep_group(pgid, started),
            #[cfg(windows)]
            Some(_) => Swept::Gone,
        };
        let (command, output) = s.job_of(session, call)?.unwrap_or_default();
        s.call_done(session, call, &swept.job_note(call, &command, &output), true)?;
    }
    Ok(shells + open.len())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::Command;
    use std::time::{Duration, Instant};

    /// Whether `target` (-pgid: a group) exists now.
    fn exists(target: i32) -> bool {
        // SAFETY: signal 0 only asks whether the target exists
        let r = unsafe { libc::kill(target, 0) };
        r == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }

    /// Whether `target` is still there after a killed one had time to be
    /// reaped.
    fn alive(target: i32) -> bool {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let found = exists(target);
            if !found || Instant::now() >= deadline {
                return found;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A group led by `sh`, with a background `sleep` of its own: (leader,
    /// child), the leader's child reaped by a thread.
    fn group(dir: &std::path::Path) -> (i32, i32) {
        let f = dir.join("pids");
        let mut c = Command::new("sh");
        c.arg("-c").arg(format!("sleep 300 & echo $$ $! > {}; wait", f.display()));
        let mut child = crate::platform::proc::spawn_group(&mut c).unwrap();
        std::thread::spawn(move || child.wait());
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some((a, b)) = std::fs::read_to_string(&f).unwrap_or_default().trim().split_once(' ') {
                return (a.parse().unwrap(), b.parse().unwrap());
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_group_proven_the_command_s_is_killed_whole() {
        let dir = tempfile::tempdir().unwrap();
        let (leader, child) = group(dir.path());
        let started = started_at(leader as u32).unwrap();
        assert_eq!(sweep_group(leader as i64, started), Swept::Stopped);
        assert!(!alive(-leader) && !alive(child));
    }

    #[test]
    fn a_group_not_proven_is_left_and_said_to_maybe_run() {
        let dir = tempfile::tempdir().unwrap();
        // a leader that started at another time: its pid used again
        let (leader, child) = group(dir.path());
        let started = started_at(leader as u32).unwrap();
        assert_eq!(sweep_group(leader as i64, started + 1), Swept::Unknown(leader as i64));
        assert!(exists(leader));
        // its leader gone, its child on: not proven either
        unsafe { libc::kill(leader, libc::SIGKILL) };
        assert!(!alive(leader));
        assert_eq!(sweep_group(leader as i64, started), Swept::Unknown(leader as i64));
        assert!(exists(child), "the child was killed");
        unsafe { libc::kill(-leader, libc::SIGKILL) };
        assert!(!alive(-leader));
        assert_eq!(sweep_group(leader as i64, started), Swept::Gone);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_group_kept_in_another_boot_is_gone_and_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let (leader, child) = group(dir.path());
        // the same pid and ticks, kept in another boot
        let other = started_at(leader as u32).unwrap() ^ 1 << TICKS;
        assert_eq!(sweep_group(leader as i64, other), Swept::Gone);
        assert!(exists(leader) && exists(child), "a group of this boot was killed");
        unsafe { libc::kill(-leader, libc::SIGKILL) };
        assert!(!alive(-leader));
    }

    #[test]
    fn collab_s_start_answers_each_command_it_died_under() {
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let s = Session::new(db).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (leader, child) = group(dir.path());
        s.call_started("s", "running", "shell").unwrap();
        s.call_group("s", "running", leader as i64, started_at(leader as u32).unwrap()).unwrap();
        // died before its group was kept
        s.call_started("s", "ungrouped", "shell").unwrap();
        s.call_started("s", "done", "shell").unwrap();
        s.call_done("s", "done", "exit 0", false).unwrap();
        assert_eq!(sweep(&s).unwrap(), 2);
        assert!(!alive(-leader) && !alive(child));
        let note = |call| match s.call_of("s", call).unwrap() {
            Some(crate::store::Call::Done { text, .. }) => text,
            other => panic!("{other:?}"),
        };
        assert_eq!(note("running"), Swept::Stopped.note());
        assert_eq!(note("ungrouped"), Swept::NoGroup.note());
        assert_eq!(note("done"), "exit 0");
        assert_eq!(sweep(&s).unwrap(), 0);
    }
}
