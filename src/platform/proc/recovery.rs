//! A command that outlived its collab or its wrapper: it is killed only when
//! its start time proves that it is the one kept.

#[cfg(target_os = "linux")]
use super::info::{TICKS, boot};
#[cfg(unix)]
use super::kill_group;
use super::{kill_tree_of, parent_of, started_at};

/// The child of another process, to kill once that process is gone. A
/// SIGKILL of a wrapper leaves its command running on Unix.
pub(crate) struct Ward {
    pid: u32,
    started: i64,
}

impl Ward {
    /// None when `pid` is not `parent`'s child, or on Windows, where the
    /// child's job ends with its parent.
    pub(crate) fn of(pid: u32, parent: u32) -> Option<Self> {
        let started = started_at(pid)?;
        (parent_of(pid) == Some(parent)).then_some(Self { pid, started })
    }

    /// Kills it with what it started, unless its number is another's now.
    pub(crate) fn kill(&self) {
        if started_at(self.pid) == Some(self.started) {
            kill_tree_of(self.pid);
        }
    }
}

/// What collab's start found of a command kept as started.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Swept {
    /// Its group was still running, and it was killed.
    #[cfg_attr(windows, allow(dead_code))]
    Stopped,
    /// No process of its group was left.
    Gone,
    /// It may still run: its group's leader is gone or not the one kept,
    /// but the group is not, so it is not proven ours.
    #[cfg_attr(windows, allow(dead_code))]
    Unknown(i64),
    /// collab died before its group was kept.
    NoGroup,
}

/// Looks at group `pgid` whose leader started at `started`; kills it if it
/// is proven the one kept.
#[cfg(unix)]
pub(super) fn sweep_group(pgid: i64, started: i64) -> Swept {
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
        let _ = kill_group(pid as u32);
        return Swept::Stopped;
    }
    // SAFETY: signal 0 only asks whether the group has a process
    let none = unsafe { libc::kill(-pid, 0) } != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
    if none { Swept::Gone } else { Swept::Unknown(pgid) }
}

/// Recover a group by its ID and the recorded start time of its leader.
pub(crate) fn recover_group(group: Option<(i64, i64)>) -> Swept {
    match group {
        None => Swept::NoGroup,
        #[cfg(unix)]
        Some((pgid, started)) => sweep_group(pgid, started),
        // A Windows job ends with its owner.
        #[cfg(windows)]
        Some(_) => Swept::Gone,
    }
}
