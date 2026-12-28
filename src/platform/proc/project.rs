//! A disposable Unix supervisor for one desktop project.

use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Instant;

/// The owner asks the worker to force stop and sends this byte without waiting for its reply.
pub const ARM_FORCE: u8 = b'F';

/// What the thread that waits for the worker sends when it stops waiting.
/// After a failure the worker can still run.
const WORKER_ENDED: u8 = 0;
const WAIT_FAILED: u8 = 1;

/// Run in a supervisor process that owns no other project. EOF on `owner`
/// ends the worker immediately. `ARM_FORCE` starts a deadline outside the worker.
pub fn supervise(command: &mut Command, owner: &mut (impl Read + AsFd)) -> io::Result<ExitStatus> {
    supervise_with(command, owner, wait_for_exit)
}

fn supervise_with(
    command: &mut Command,
    owner: &mut (impl Read + AsFd),
    wait: impl FnOnce(u32, &Mutex<()>) -> io::Result<()> + Send + 'static,
) -> io::Result<ExitStatus> {
    let owner_fd = owner.as_fd().as_raw_fd();
    let mut startup = [libc::pollfd { fd: owner_fd, events: libc::POLLIN, revents: 0 }];
    poll(&mut startup, 0)?;
    if startup[0].revents != 0 {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "Project start was canceled"));
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;

        // SAFETY: this supervisor has no other children to adopt.
        if unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let parent = std::process::id() as libc::pid_t;
        // SAFETY: the hook uses only syscalls and returns an OS error. The
        // main thread that spawns the worker lives until it reaps the worker.
        unsafe {
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                if libc::getppid() != parent {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Ok(())
            });
        }
    }

    let (mut done, mut notify) = io::pipe()?;
    let mut child = super::spawn_group(command)?;
    command.stdin(Stdio::null()).stdout(Stdio::null());
    let pid = child.id();
    let reaping = Arc::new(Mutex::new(()));
    let waiter = thread::Builder::new().spawn({
        let reaping = reaping.clone();
        move || {
            let result = wait(pid, &reaping);
            let _ = notify.write_all(&[if result.is_ok() { WORKER_ENDED } else { WAIT_FAILED }]);
            result
        }
    });

    let event = if waiter.is_ok() { wait_for_owner_or_exit(owner, &mut done) } else { Ok(true) };
    // A reaped PID can become another process. Reap nothing between reading
    // the list of descendants and signalling them.
    let hold = reaping.lock().unwrap_or_else(PoisonError::into_inner);
    if !matches!(event, Ok(false)) {
        // SAFETY: the waiter does not reap the leader, so the PID is still
        // ours. Stop it before scanning children outside its process group.
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGSTOP) };
        kill_descendants(Some(pid));
    }
    let _ = super::kill_group(pid);
    // The waiter needs the lock to get past adopted processes to the worker.
    drop(hold);
    let waited = waiter.and_then(|worker| worker.join().map_err(|_| io::Error::other("Could not wait for the project worker"))?);
    let outcome = child.wait();
    super::ended(pid);
    #[cfg(target_os = "linux")]
    let drained = drain_adopted();
    waited?;
    event?;
    #[cfg(target_os = "linux")]
    drained?;
    outcome
}

/// The Linux supervisor arms a kernel signal before exec. Other Unix
/// workers must also end when their live supervisor goes away.
pub fn watch_supervisor(pid: u32) -> io::Result<()> {
    let parent = || {
        // SAFETY: this syscall has no parameters or side effects.
        (unsafe { libc::getppid() }) as u32
    };
    if pid <= 1 || parent() != pid {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "Project supervisor exited"));
    }
    #[cfg(not(target_os = "linux"))]
    thread::Builder::new().name("project-owner".into()).spawn(move || {
        while parent() == pid {
            thread::sleep(std::time::Duration::from_millis(100));
        }
        super::exit_now(1);
    })?;
    Ok(())
}

/// Wait until the worker ends and leave it for the caller to reap. Reap each
/// adopted process that ends before it, with `reaping` held.
#[cfg(target_os = "linux")]
fn wait_for_exit(pid: u32, reaping: &Mutex<()>) -> io::Result<()> {
    let mut left = 0;
    loop {
        let info = wait_for_child(libc::P_ALL, 0)?;
        // SAFETY: waitid filled info for a child that ended.
        let ended = unsafe { info.si_pid() };
        if ended == pid as libc::pid_t {
            return Ok(());
        }
        let _reaping = reaping.lock().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: this reaps only the adopted child that waitid named.
        let reaped = unsafe { libc::waitpid(ended, std::ptr::null_mut(), libc::WNOHANG) };
        if reaped == ended {
            left = 0;
            continue;
        }
        if reaped < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ECHILD) {
                return Err(error);
            }
        }
        // Do not spin on a child that waitid names again and waitpid cannot reap.
        if left == ended {
            return Err(io::Error::other("Could not reap an ended project process"));
        }
        left = ended;
    }
}

/// Wait until the worker ends and leave it for the caller to reap.
#[cfg(not(target_os = "linux"))]
fn wait_for_exit(pid: u32, _reaping: &Mutex<()>) -> io::Result<()> {
    loop {
        let _info = wait_for_child(libc::P_PID, pid as libc::id_t)?;
        // macOS can report CLD_STOPPED even with WEXITED. WNOWAIT
        // can return that same event until the worker changes state.
        #[cfg(target_os = "macos")]
        if !matches!(_info.si_code, libc::CLD_EXITED | libc::CLD_KILLED | libc::CLD_DUMPED) {
            thread::sleep(std::time::Duration::from_millis(25));
            continue;
        }
        return Ok(());
    }
}

/// Wait for a child to end. It stays in place, so its PID is still ours.
fn wait_for_child(kind: libc::idtype_t, id: libc::id_t) -> io::Result<libc::siginfo_t> {
    let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::uninit();
    loop {
        // SAFETY: info points to writable storage.
        if unsafe { libc::waitid(kind, id, info.as_mut_ptr(), libc::WEXITED | libc::WNOWAIT) } == 0 {
            // SAFETY: a successful blocking waitid initialized info.
            return Ok(unsafe { info.assume_init() });
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// True means the supervisor must end the worker. False means it has exited.
fn wait_for_owner_or_exit(owner: &mut (impl Read + AsFd), done: &mut (impl Read + AsFd)) -> io::Result<bool> {
    let mut deadline: Option<Instant> = None;
    let mut fds = [
        libc::pollfd { fd: owner.as_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 },
        libc::pollfd { fd: done.as_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 },
    ];
    loop {
        let timeout = match deadline {
            Some(end) if end <= Instant::now() => return Ok(true),
            Some(end) => end.saturating_duration_since(Instant::now()).as_millis().saturating_add(1) as libc::c_int,
            None => -1,
        };
        if let Err(error) = poll(&mut fds, timeout) {
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if fds[1].revents != 0 {
            // No byte means that the waiting thread ended by a panic.
            let mut byte = [WAIT_FAILED];
            return Ok(done.read(&mut byte)? != 1 || byte[0] != WORKER_ENDED);
        }
        if fds[0].revents != 0 {
            let mut byte = [0];
            if owner.read(&mut byte)? != 1 || byte[0] != ARM_FORCE {
                return Ok(true);
            }
            deadline.get_or_insert_with(|| Instant::now() + super::PROJECT_FORCE_GRACE);
        }
    }
}

fn poll(fds: &mut [libc::pollfd], timeout: libc::c_int) -> io::Result<()> {
    // SAFETY: fds is writable for the number of entries passed to poll.
    if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn kill_descendants(skip: Option<u32>) {
    for pid in super::exit_descendants().into_iter().rev() {
        if Some(pid as u32) != skip {
            super::signal_pid(pid);
        }
    }
}

#[cfg(target_os = "linux")]
fn drain_adopted() -> io::Result<()> {
    use std::time::Duration;

    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        // SAFETY: this disposable process has only one project's children.
        // Its direct worker has been reaped; these are adopted descendants.
        match unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) } {
            n if n > 0 => continue,
            0 if Instant::now() < deadline => {
                kill_descendants(None);
                thread::sleep(Duration::from_millis(10));
            }
            0 => return Err(io::Error::new(io::ErrorKind::TimedOut, "Project descendants did not exit")),
            _ => {
                let error = io::Error::last_os_error();
                match error.raw_os_error() {
                    Some(libc::ECHILD) => return Ok(()),
                    Some(libc::EINTR) => continue,
                    _ => return Err(error),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::recovery_tests::alive;
    use super::*;

    #[test]
    fn only_the_end_of_the_worker_skips_the_force_stop() {
        let (mut owner, _held) = io::pipe().unwrap();
        for (sent, force) in [(&[WORKER_ENDED][..], false), (&[WAIT_FAILED][..], true), (&[][..], true)] {
            let (mut done, mut notify) = io::pipe().unwrap();
            notify.write_all(sent).unwrap();
            drop(notify);
            assert_eq!(wait_for_owner_or_exit(&mut owner, &mut done).unwrap(), force, "{sent:?}");
        }
    }

    #[test]
    fn a_failed_wait_ends_the_worker_and_a_member_outside_its_group() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("member");
        // Job control puts the member in a process group of its own.
        let mut worker = Command::new("bash");
        worker.args(["-c", "set -m; sleep 300 & echo $! > member; wait"]).current_dir(root.path()).stdin(Stdio::null());
        let (mut owner, _held) = io::pipe().unwrap();
        let (tell, told) = std::sync::mpsc::channel();
        let error = supervise_with(&mut worker, &mut owner, move |pid, _| {
            let end = Instant::now() + std::time::Duration::from_secs(15);
            let member: i32 = loop {
                if let Some(member) = std::fs::read_to_string(&file).ok().and_then(|text| text.strip_suffix('\n')?.parse().ok()) {
                    break member;
                }
                assert!(Instant::now() < end, "the member did not start");
                thread::sleep(std::time::Duration::from_millis(10));
            };
            // SAFETY: getpgid takes a pid and no pointer.
            tell.send((pid as i32, member, unsafe { libc::getpgid(member) })).unwrap();
            Err(io::Error::from_raw_os_error(libc::EIO))
        })
        .unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::EIO));
        let (worker, member, group) = told.recv().unwrap();
        assert_eq!(group, member, "the member is in the group of the worker");
        assert!(!alive(worker) && !alive(member));
    }
}
