//! A signal to a process group on macOS and Linux. The kernel can miss a process
//! that a member is just forking: `sh` ends, and the `sleep 30` it started runs
//! on and keeps the output pipe open. macOS misses it often. Linux misses it
//! about once in 1000 stops with SIGTERM, and no miss was seen with SIGKILL.

use std::io;
use std::time::{Duration, Instant};

/// How long a group that still runs is looked at. On a busy machine a shell
/// took more than 50 ms to end, and the process it had started showed later.
const LIMIT: Duration = Duration::from_secs(2);

/// The time between two looks. Linux has no list of a group's processes, so a
/// look there asks for the group of every process.
const STEP: Duration = Duration::from_millis(if cfg!(target_os = "linux") { 10 } else { 1 });

/// Whether `pid` runs in the group. A process that ended but is not waited for
/// does not: on macOS `getpgid` no longer finds it, on Linux its state tells.
fn runs_in(pid: i32, pgid: i32) -> bool {
    // SAFETY: getpgid takes a pid and no pointer.
    let found = unsafe { libc::getpgid(pid) == pgid };
    #[cfg(target_os = "linux")]
    return found && super::linux_state(pid as u32).is_some_and(|state| !matches!(state, 'Z' | 'X'));
    #[cfg(target_os = "macos")]
    found
}

#[cfg(target_os = "linux")]
fn running(pgid: i32) -> impl Iterator<Item = i32> {
    let pids = std::fs::read_dir("/proc").into_iter().flatten().filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok());
    pids.filter(move |&pid| runs_in(pid, pgid))
}

#[cfg(target_os = "macos")]
fn running(pgid: i32) -> impl Iterator<Item = i32> {
    // SAFETY: list_pids gives a buffer of that many writable bytes.
    let pids = super::list_pids(|buffer, bytes| unsafe { libc::proc_listpgrppids(pgid, buffer, bytes) });
    pids.unwrap_or_default().into_iter().filter(move |&pid| runs_in(pid, pgid))
}

/// A group that can still have a missed process.
struct Watched {
    pgid: i32,
    /// The processes that got the signal.
    told: Vec<i32>,
}

/// Ends the groups with SIGKILL, and returns once they and the processes that
/// the signal missed have ended. The first failure to signal a group is returned.
#[cfg(target_os = "macos")]
pub(super) fn kill(groups: &[u32]) -> io::Result<()> {
    let (watched, sent) = send(groups, libc::SIGKILL);
    watch(watched, libc::SIGKILL);
    sent
}

/// Sends SIGTERM to the groups. A process can take its time to end, so a
/// thread looks for the missed ones and the caller, which can be the screen,
/// goes on. A group that has ended is no failure.
pub(super) fn terminate(groups: &[u32]) -> io::Result<()> {
    let (watched, _) = send(groups, libc::SIGTERM);
    if !watched.is_empty() {
        crate::platform::log::spawn(std::thread::Builder::new().name("stop".into()), move || watch(watched, libc::SIGTERM))?;
    }
    Ok(())
}

fn send(groups: &[u32], signal: i32) -> (Vec<Watched>, io::Result<()>) {
    let mut watched = Vec::new();
    let mut sent = Ok(());
    for &pid in groups {
        let result = i32::try_from(pid).map_err(io::Error::other).and_then(|pgid| {
            let told: Vec<i32> = running(pgid).collect();
            // SAFETY: a signal to a group that spawn_group made.
            let result = if unsafe { libc::kill(-pgid, signal) } == 0 { Ok(()) } else { Err(io::Error::last_os_error()) };
            if !told.is_empty() && !matches!(&result, Err(e) if e.raw_os_error() == Some(libc::ESRCH)) {
                watched.push(Watched { pgid, told });
            }
            result
        });
        sent = sent.and(result);
    }
    (watched, sent)
}

fn watch(mut watched: Vec<Watched>, signal: i32) {
    let end = Instant::now() + LIMIT;
    loop {
        watched.retain_mut(|group| group.tell_missed(signal));
        if watched.is_empty() || Instant::now() >= end {
            return;
        }
        std::thread::sleep(STEP);
    }
}

impl Watched {
    /// Sends `signal` to the processes that it missed. Whether the group must
    /// be looked at again: a process that the signal can end still runs.
    fn tell_missed(&mut self, signal: i32) -> bool {
        let pgid = self.pgid;
        // Look at the known processes before the list: once they have ended,
        // each child they forked is in the list. One of another user, as sudo's,
        // gets no signal from here. SAFETY: signal 0 only asks.
        let mut runs = self.told.iter().any(|&pid| runs_in(pid, pgid) && unsafe { libc::kill(pid, 0) } == 0);
        for pid in running(pgid) {
            if self.told.contains(&pid) {
                continue;
            }
            // A parent that runs on caught the signal, and this can be its cleanup.
            let orphan = super::parent_of(pid as u32).is_some_and(|parent| !runs_in(parent as i32, pgid));
            if orphan && runs_in(pid, pgid) {
                // SAFETY: a signal to a process that is in the group.
                runs |= unsafe { libc::kill(pid, signal) } == 0;
                self.told.push(pid);
            }
        }
        runs
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::proc::{ended, group_left, kill_groups, tests::started};

    #[test]
    fn a_stop_does_not_wait_for_a_command_that_ignores_it_and_its_watch_ends() {
        let mut commands = [0; 3].map(|_| started("trap '' TERM; echo x; sleep 30"));
        let groups: Vec<u32> = commands.iter().map(|(child, _)| child.id()).collect();
        let start = Instant::now();
        terminate(&groups).unwrap();
        assert!(start.elapsed() < LIMIT / 2, "the caller waited {:?}", start.elapsed());
        assert!(groups.iter().all(|&pid| group_left(pid)));

        // what the thread runs: one limit for all three groups
        let (watched, sent) = send(&groups, libc::SIGTERM);
        sent.unwrap();
        assert_eq!(watched.len(), 3);
        let start = Instant::now();
        watch(watched, libc::SIGTERM);
        assert!((LIMIT..LIMIT * 2).contains(&start.elapsed()), "{:?}", start.elapsed());

        kill_groups(&groups, false).unwrap();
        for (child, _) in &mut commands {
            child.wait().unwrap();
            ended(child.id());
        }
        // The wait is for the shells. On Linux the killed `sleep`s can still be ending.
        let end = Instant::now() + LIMIT;
        while groups.iter().any(|&pid| running(pid as i32).next().is_some()) && Instant::now() < end {
            std::thread::sleep(STEP);
        }
        // a group that is gone is not watched
        assert!(send(&groups, libc::SIGKILL).0.is_empty());
    }
}
