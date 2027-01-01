//! A command and what it starts, ended together. On Unix a
//! command runs in a session and process group of its own, and a kill goes
//! to the group; Claude Code's Bash commands leave the group, so a member's tree
//! is found by parent. On Windows a command runs in a Job Object of its
//! own, which what it starts joins: `taskkill /T` follows parents, and Git
//! Bash's `sleep 30 &` has none left, as the forks between have ended. A
//! member's tree is ended with `taskkill /T`.

use super::capture;
#[cfg(target_os = "linux")]
use super::files;
use std::io;
#[cfg(all(unix, not(target_os = "macos")))]
use std::process::Stdio;
use std::process::{Child, Command};
#[cfg(unix)]
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod group;
mod info;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use info::descends;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use info::has_children;
#[cfg(target_os = "linux")]
use info::linux_state;
#[cfg(target_os = "macos")]
use info::list_pids;
pub(super) use info::parent_of;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) use info::suspended;
pub use info::{Caller, caller_of, own_descendant, session_of};
pub(crate) use info::{folder_of, started_at, stdout_file};
mod interrupt;
pub use interrupt::Interrupt;
pub(crate) use interrupt::{catch_terminate, end_terminate, terminated};
#[cfg(windows)]
mod job;
#[cfg(windows)]
pub use job::Family;
mod output;
pub use output::{Ran, run_only_errors, run_with_errors};
pub(crate) use output::{run_command, run_command_capped, run_command_polling};
mod recovery;
pub(crate) use recovery::{Swept, Ward, recover_group};
mod say_origin;
pub(crate) use say_origin::{GroupProcess, PeerServer, RECORDS_SERVERS, SayOrigin};
mod tree;
pub(crate) use tree::end_child;
#[cfg(target_os = "linux")]
pub use tree::kill_sessions_below;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use tree::{exit_descendants, signal_pid};
pub use tree::{kill_tree, kill_tree_of};

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod project;

/// How long the desktop gives a project to finish forced cleanup before termination.
pub const PROJECT_FORCE_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

// Keep the group until its owner calls ended, even if its leader exits first.
#[cfg(unix)]
static GROUPS: Mutex<Vec<u32>> = Mutex::new(Vec::new());
static EXITING: AtomicBool = AtomicBool::new(false);

/// Replace this process. Return the error if exec fails.
#[cfg(unix)]
pub fn exec(cmd: &mut Command) -> io::Error {
    use std::os::unix::process::CommandExt;
    cmd.exec()
}

/// Keep the relay's launch lock, but give later commands a plain `/dev/null`
/// stdin. The duplicate is close-on-exec. Call before starting threads.
#[cfg(unix)]
pub(crate) fn take_start_lock() -> io::Result<std::fs::File> {
    use std::os::fd::{AsFd, AsRawFd};
    let lock = std::fs::File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let null = std::fs::File::open("/dev/null")?;
    // SAFETY: both descriptors are open. This replaces stdin, not the copy.
    if unsafe { libc::dup2(null.as_raw_fd(), libc::STDIN_FILENO) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(lock)
}

/// Does `work` in a process of its own and does not wait for it. That one has
/// this one's session and folder, but none of its open files and no parent
/// here. Call it from a process with one thread; `work` must not panic.
#[cfg(unix)]
pub(crate) fn apart(work: impl FnOnce()) {
    // SAFETY: this process has one thread, so a child can run on. Each child
    // ends with _exit, without the parent's exit work.
    unsafe {
        let between = libc::fork();
        if between == 0 {
            if libc::fork() == 0 {
                // A pipe that stays open here would hold up its reader, so there
                // is no work if the open files cannot all be listed.
                let null = libc::open(c"/dev/null".as_ptr(), libc::O_RDWR);
                let number = |file: io::Result<std::fs::DirEntry>| {
                    file?.file_name().to_str().and_then(|name| name.parse().ok()).ok_or(io::Error::from(io::ErrorKind::InvalidData))
                };
                if (0..=2).all(|fd| libc::dup2(null, fd) == fd)
                    && let Ok(open) = std::fs::read_dir("/dev/fd").and_then(|dir| dir.map(number).collect::<io::Result<Vec<i32>>>())
                {
                    open.into_iter().filter(|fd| *fd > 2).for_each(|fd| _ = libc::close(fd));
                    work();
                }
            }
            libc::_exit(0);
        }
        while between > 0 && libc::waitpid(between, std::ptr::null_mut(), 0) < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {}
    }
}

/// Set or clear close-on-exec without changing other descriptor flags.
#[cfg(unix)]
pub(crate) fn cloexec(fd: i32, on: bool) -> io::Result<()> {
    // SAFETY: both operations take an integer descriptor and flags, no pointers.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    let flags = if on { flags | libc::FD_CLOEXEC } else { flags & !libc::FD_CLOEXEC };
    // SAFETY: as for F_GETFD above.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, flags) } < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// Starts `cmd` in a session of its own on Unix, which is a group of its own
/// too. The person's terminal and their sudo ticket belong to collab's
/// session: `cmd` can use neither. A `cmd` with a process group set cannot
/// start: a group's leader can lead no new session.
pub(crate) fn own_session(cmd: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // A `cmd` started again has this hook twice: the child leads its
        // session by the second. SAFETY: only setsid, getsid, getpid and
        // errno in the child.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 {
                    let error = io::Error::last_os_error();
                    if libc::getsid(0) != libc::getpid() {
                        return Err(error);
                    }
                }
                Ok(())
            });
        }
    }
    #[cfg(not(unix))]
    let _ = cmd;
}

/// Starts `cmd` in a group and a session (`own_session`) of its own, for
/// `kill_groups`; `ended` once it is waited for.
pub fn spawn_group(cmd: &mut Command) -> std::io::Result<Child> {
    start_group(cmd, false)
}

fn start_group(cmd: &mut Command, tied: bool) -> std::io::Result<Child> {
    let interrupted = || std::io::Error::new(std::io::ErrorKind::Interrupted, "collab is closing");
    if EXITING.load(Ordering::Acquire) {
        return Err(interrupted());
    }
    #[cfg(windows)]
    return job::spawn(cmd, tied);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let _ = tied;
        let owner = std::process::id() as i32;
        // A late fork sees EXITING in its copy. The exit walk covers children
        // already forked. SAFETY: only an atomic load and getppid in the child.
        unsafe {
            cmd.pre_exec(move || {
                if EXITING.load(Ordering::Acquire) || libc::getppid() != owner {
                    return Err(std::io::Error::from_raw_os_error(libc::EINTR));
                }
                Ok(())
            });
        }
        own_session(cmd);
        let mut child = cmd.spawn()?;
        // No registry lock covers spawn or exec.
        {
            let mut groups = GROUPS.lock().unwrap_or_else(|e| e.into_inner());
            if !EXITING.load(Ordering::Acquire) {
                groups.push(child.id());
                return Ok(child);
            }
        }
        let _ = kill_group(child.id());
        let _ = child.wait();
        Err(interrupted())
    }
}

/// `spawn_group`, but on Windows its job also ends when collab does, however
/// collab ends: an OpenAI member's command. On Unix collab's
/// start looks for what is left (`recover_group`).
pub fn spawn_tied(cmd: &mut Command) -> std::io::Result<Child> {
    start_group(cmd, true)
}

/// Start a desktop project in a private job without creating a console window.
#[cfg(windows)]
pub fn spawn_project_worker(cmd: &mut Command) -> io::Result<Child> {
    job::spawn_hidden(cmd)
}

/// Whether `spawn_hidden` or `spawn_project_worker` started nothing because the
/// shell of a terminal starts at this moment, on Windows. The caller lets its
/// locks go, looks for a stop and tries again.
pub fn shell_starts(error: &io::Error) -> bool {
    // An error of the system has a number.
    error.kind() == io::ErrorKind::ResourceBusy && error.raw_os_error().is_none()
}

/// Start a cancellable command without creating a console window.
pub fn spawn_hidden(cmd: &mut Command) -> io::Result<Child> {
    #[cfg(windows)]
    return job::spawn_hidden(cmd);
    #[cfg(unix)]
    spawn_group(cmd)
}

/// The group `spawn_group` started as `pid` is waited for: on Windows its
/// job's handle is closed.
pub fn ended(pid: u32) {
    #[cfg(unix)]
    GROUPS.lock().unwrap_or_else(|e| e.into_inner()).retain(|&p| p != pid);
    #[cfg(windows)]
    job::close(pid);
}

/// Forbid new groups and signal all groups already started. Do not wait for
/// a child or run destructors: a database destructor would try to close it.
pub(crate) fn exit_without_waiting() -> ! {
    exit_now(0);
}

fn exit_now(code: i32) -> ! {
    EXITING.store(true, Ordering::Release);
    // On Unix this includes a child still in exec and Claude commands in their
    // own sessions. Neither descendant discovery nor signaling waits for PS.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    for pid in exit_descendants().into_iter().rev() {
        signal_pid(pid);
    }
    #[cfg(unix)]
    {
        let groups = std::mem::take(&mut *GROUPS.lock().unwrap_or_else(|e| e.into_inner()));
        // One call, so that one limit is on the wait for all of them.
        #[cfg(target_os = "macos")]
        let _ = group::kill(&groups);
        #[cfg(not(target_os = "macos"))]
        for pid in groups {
            let _ = kill_group(pid);
        }
    }
    // Windows closes the UI's job handle when the process exits.
    std::process::exit(code);
}

/// Hold a Windows job for the UI's lifetime. Windows puts new children in
/// this job at creation, before a worker can put one in a command-specific job.
pub fn own_ui_children() -> std::io::Result<()> {
    #[cfg(windows)]
    job::own_ui_children().map_err(|e| std::io::Error::other(format!("could not set up Collab's child process cleanup: {e}")))?;
    Ok(())
}

/// Let the Windows updater start its installer without tying it to the UI's exit.
#[cfg(windows)]
pub fn with_update_installer<T>(install: impl FnOnce() -> T) -> io::Result<T> {
    job::with_update_installer(install)
}

/// Run `start`. What it starts goes on after the UI's exit, as a program that
/// the person opened from a terminal must not lose its unsaved work. Ctrl+C
/// works in it, also when the UI's own launcher turned that off. Nothing
/// starts once `stopped`, which also ends the wait for another such start.
#[cfg(windows)]
pub fn outside_ui_job<T>(stopped: impl Fn() -> bool, start: impl FnOnce() -> T) -> io::Result<T> {
    // SAFETY: without a handler this only sets a flag of this process, which its children get.
    if unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(None, 0) } == 0 {
        eprintln!("Could not turn on Ctrl+C for a Collab terminal: {}", io::Error::last_os_error());
    }
    job::outside_ui_job(stopped, start)
}

/// Ends the groups `spawn_group` started, led by `pids`: with SIGTERM when
/// `term`, else SIGKILL; on Windows at once either way.
pub fn kill_groups(pids: &[u32], term: bool) -> std::io::Result<()> {
    if pids.is_empty() {
        return Ok(());
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if term {
        return group::terminate(pids);
    }
    #[cfg(target_os = "macos")]
    {
        // A group that has ended is no failure, as for the `kill` command below.
        let _ = group::kill(pids);
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let groups = pids.iter().map(|p| format!("-{p}"));
        Command::new("kill").arg(if term { "-TERM" } else { "-KILL" }).arg("--").args(groups).stderr(Stdio::null()).status().map(drop)
    }
    #[cfg(windows)]
    {
        let _ = term;
        pids.iter().try_for_each(|&p| kill_group(p))
    }
}

/// Ends the group `spawn_group` started, led by `pid`, with SIGKILL, and
/// returns a failure to signal it. On Windows its job is ended.
pub fn kill_group(pid: u32) -> std::io::Result<()> {
    signal_group(pid).map(|_| ())
}

/// Sends the termination request. Returns false if Windows no longer has a
/// job registered for this PID, so no request was sent.
pub(crate) fn signal_group(pid: u32) -> std::io::Result<bool> {
    #[cfg(target_os = "macos")]
    return group::kill(&[pid]).map(|()| true);
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let pgid = i32::try_from(pid).map_err(std::io::Error::other)?;
        // SAFETY: a signal to the group spawn_group made, led by pid
        match unsafe { libc::kill(-pgid, libc::SIGKILL) } {
            0 => Ok(true),
            _ => Err(std::io::Error::last_os_error()),
        }
    }
    #[cfg(windows)]
    job::terminate(pid)
}

/// Whether the group led by `pid` still has a process, its leader reaped
/// first: a leader not reaped is still in it. On Windows its job's count
/// of processes; a query that fails says yes.
pub fn group_left(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let Ok(pgid) = i32::try_from(pid) else { return false };
        // SAFETY: signal 0 only asks whether the group has a process
        let found = unsafe { libc::kill(-pgid, 0) } == 0;
        found || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }
    #[cfg(windows)]
    job::active(pid)
}

/// Lifts the soft limit on open files toward the hard one: macOS starts a
/// shell at 256, and a group's connections, database, git and checks are
/// more at once. 10240 is the most macOS takes.
pub fn raise_file_limit() {
    #[cfg(unix)]
    {
        let mut l = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: l is a valid rlimit for both calls
        unsafe {
            if libc::getrlimit(libc::RLIMIT_NOFILE, &mut l) == 0 && l.rlim_cur < l.rlim_max.min(10240) {
                l.rlim_cur = l.rlim_max.min(10240);
                libc::setrlimit(libc::RLIMIT_NOFILE, &l);
            }
        }
    }
}

/// On Linux, this process and those it starts write no core. For a browser's
/// `pre_exec`: a core can hold the memory of a page, and Chromium reports a
/// crash only when the core is written. With Ubuntu's crash reporter, that
/// took 15 s in a slow VM. It allocates nothing.
#[cfg(unix)]
pub(crate) fn no_core_dump() -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: `limit` is a valid place for the result.
        if unsafe { libc::getrlimit(libc::RLIMIT_CORE, &mut limit) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // The kernel ignores a limit of 0 when `core_pattern` is a pipe. A limit
        // of 1 stops the dump to a pipe and to a file. A process cannot go above
        // its hard limit: with a hard limit of 0, only the dump to a file stops.
        limit.rlim_cur = limit.rlim_max.min(1);
        // SAFETY: `limit` is a valid rlimit for the call.
        if unsafe { libc::setrlimit(libc::RLIMIT_CORE, &limit) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// The signal that ended a process. Windows has none.
pub(crate) fn signal_of(status: std::process::ExitStatus) -> Option<i32> {
    #[cfg(unix)]
    return std::os::unix::process::ExitStatusExt::signal(&status);
    #[cfg(windows)]
    {
        let _ = status;
        None
    }
}

/// Starts `cmd` for a wrapper such as `collab verify`. On Unix it stays in
/// the wrapper's own group and session, so what ends the shell call that
/// has the wrapper ends both. On Windows it goes with the wrapper's end.
pub(crate) fn spawn_inside(cmd: &mut Command) -> io::Result<Child> {
    #[cfg(unix)]
    return cmd.spawn();
    #[cfg(windows)]
    spawn_tied(cmd)
}

/// Kills the `child` of `spawn_inside` and what it started. The caller waits
/// for it.
pub(crate) fn kill_inside(child: &mut Child) {
    #[cfg(unix)]
    kill_tree_of(child.id());
    #[cfg(windows)]
    let _ = kill_group(child.id());
    let _ = child.kill();
}

#[cfg(all(test, unix))]
pub(super) mod tests;

#[cfg(all(test, windows))]
mod windows_tests;

#[cfg(all(test, unix))]
pub(crate) mod recovery_tests;
