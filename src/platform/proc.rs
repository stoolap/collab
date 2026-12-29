//! A command and what it starts, ended together. On Unix a
//! command runs in a session and process group of its own, and a kill goes
//! to the group; Claude Code's Bash commands leave the group, so a member's tree
//! is found by parent. On Windows a command runs in a Job Object of its
//! own, which what it starts joins: `taskkill /T` follows parents, and Git
//! Bash's `sleep 30 &` has none left, as the forks between have ended. A
//! member's tree is ended with `taskkill /T`.

use std::io;
use std::process::{Child, Command, Stdio};
#[cfg(unix)]
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod group;
mod interrupt;
pub use interrupt::Interrupt;
pub(crate) use interrupt::{catch_terminate, end_terminate, terminated};
mod say_origin;
pub(crate) use say_origin::{GroupProcess, PeerServer, RECORDS_SERVERS, SayOrigin};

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

/// The session `pid` is in, as the kernel says it. On Windows the group that
/// this process started and whose job `pid` is in.
pub fn session_of(pid: u32) -> Option<u32> {
    #[cfg(unix)]
    {
        // SAFETY: getsid takes a pid and no pointer.
        let session = unsafe { libc::getsid(i32::try_from(pid).ok()?) };
        u32::try_from(session).ok().filter(|&session| session > 0)
    }
    #[cfg(windows)]
    job::leader(pid)
}

/// The device and inode of the regular file that takes the stdout of `pid`,
/// as `files::unix_regular_id` gives them.
pub(crate) fn stdout_file(pid: u32) -> Option<(u64, u64)> {
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
    #[cfg(target_os = "linux")]
    return super::files::unix_regular_id(std::path::Path::new(&format!("/proc/{pid}/fd/1")));
    #[cfg(target_os = "macos")]
    {
        /// `struct vnode_fdinfo` of <sys/proc_info.h>.
        #[repr(C)]
        struct VnodeFd {
            open_flags: u32,
            status: u32,
            offset: i64,
            kind: i32,
            guard_flags: u32,
            vnode: libc::vnode_info,
        }
        const PROC_PIDFDVNODEINFO: i32 = 1;
        let mut info = std::mem::MaybeUninit::<VnodeFd>::zeroed();
        let size = std::mem::size_of::<VnodeFd>() as i32;
        // SAFETY: info has size writable bytes, and any bytes are a valid VnodeFd.
        let info = unsafe {
            (libc::proc_pidfdinfo(i32::try_from(pid).ok()?, 1, PROC_PIDFDVNODEINFO, info.as_mut_ptr().cast(), size) == size).then(|| info.assume_init())
        }?;
        let stat = info.vnode.vi_stat;
        // As std widens st_dev, which is signed.
        (stat.vst_mode & libc::S_IFMT == libc::S_IFREG).then_some((stat.vst_dev as i32 as u64, stat.vst_ino))
    }
}

/// The folder `pid` works in.
pub(crate) fn folder_of(pid: u32) -> Option<std::path::PathBuf> {
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
    #[cfg(target_os = "linux")]
    return std::fs::read_link(format!("/proc/{pid}/cwd")).ok();
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        let mut info = std::mem::MaybeUninit::<libc::proc_vnodepathinfo>::zeroed();
        let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as i32;
        // SAFETY: info has size writable bytes, and any bytes are a valid proc_vnodepathinfo.
        let info = unsafe {
            (libc::proc_pidinfo(i32::try_from(pid).ok()?, libc::PROC_PIDVNODEPATHINFO, 0, info.as_mut_ptr().cast(), size) == size).then(|| info.assume_init())
        }?;
        let path: Vec<u8> = info.pvi_cdir.vip_path.as_flattened().iter().map(|&c| c as u8).take_while(|&b| b != 0).collect();
        (!path.is_empty()).then(|| std::ffi::OsStr::from_bytes(&path).into())
    }
}

/// A process's program name, and whether it runs as root.
#[derive(Debug, PartialEq, Eq)]
pub struct Caller {
    pub name: String,
    pub root: bool,
}

/// The process that started `pid`, as the kernel names it. A program can
/// choose its own name, but not run as root.
pub fn caller_of(pid: u32) -> Option<Caller> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let parent = parent_of(pid)?;
        let dir = std::path::PathBuf::from(format!("/proc/{parent}"));
        let (name, _) = linux_stat(&std::fs::read(dir.join("stat")).ok()?)?;
        Some(Caller { name, root: std::fs::metadata(&dir).ok()?.uid() == 0 })
    }
    #[cfg(target_os = "macos")]
    {
        let parent = parent_of(pid)?;
        let info = short_info(parent)?;
        let name = info.name.split(|&b| b == 0).next().unwrap_or_default();
        Some(Caller { name: String::from_utf8_lossy(name).into_owned(), root: info.uid == 0 })
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
}

/// The name and the parent in a `/proc/PID/stat`. The name can hold spaces and `)`.
#[cfg(target_os = "linux")]
fn linux_stat(stat: &[u8]) -> Option<(String, i32)> {
    let start = stat.iter().position(|&b| b == b'(')?;
    let end = stat.iter().rposition(|&b| b == b')')?;
    let parent = std::str::from_utf8(&stat[end + 1..]).ok()?.split_whitespace().nth(1)?.parse().ok()?;
    Some((String::from_utf8_lossy(stat.get(start + 1..end)?).into_owned(), parent))
}

/// `struct proc_bsdshortinfo` of <sys/proc_info.h>. macOS gives it for
/// another user's process too, as sudo's.
#[cfg(target_os = "macos")]
#[repr(C)]
struct ShortInfo {
    pid: u32,
    parent: u32,
    group: u32,
    status: u32,
    name: [u8; 16],
    flags: u32,
    uid: u32,
    rest: [u32; 6],
}

#[cfg(target_os = "macos")]
fn short_info(pid: u32) -> Option<ShortInfo> {
    const PROC_PIDT_SHORTBSDINFO: i32 = 13;
    let mut info = std::mem::MaybeUninit::<ShortInfo>::zeroed();
    let size = std::mem::size_of::<ShortInfo>() as i32;
    // SAFETY: info has size writable bytes, and any bytes are a valid ShortInfo.
    unsafe { (libc::proc_pidinfo(i32::try_from(pid).ok()?, PROC_PIDT_SHORTBSDINFO, 0, info.as_mut_ptr().cast(), size) == size).then(|| info.assume_init()) }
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

/// Whether collab started `pid`, or a process it started did: a member, its
/// shell or a check. None when the system does not name every parent up to
/// collab or to the first process.
pub fn own_descendant(pid: u32) -> Option<bool> {
    descends(pid, std::process::id(), parent_of)
}

fn descends(mut pid: u32, from: u32, parent: impl Fn(u32) -> Option<u32>) -> Option<bool> {
    // The bound ends a loop that a reused pid can make during the walk.
    for _ in 0..1024 {
        pid = parent(pid)?;
        if pid == from {
            return Some(true);
        }
        if pid <= 1 {
            return Some(false);
        }
    }
    None
}

pub(super) fn parent_of(pid: u32) -> Option<u32> {
    #[cfg(target_os = "linux")]
    return linux_stat(&std::fs::read(format!("/proc/{pid}/stat")).ok()?)?.1.try_into().ok();
    #[cfg(target_os = "macos")]
    return Some(short_info(pid)?.parent);
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
}

/// Whether a process that `pid` started still runs. An error means that the
/// system did not give the list, and says nothing about `pid`.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn has_children(pid: u32) -> io::Result<bool> {
    let pid = i32::try_from(pid).map_err(io::Error::other)?;
    #[cfg(target_os = "linux")]
    return has_child("/proc".as_ref(), pid);
    #[cfg(target_os = "macos")]
    return Ok(!children(pid)?.is_empty());
}

#[cfg(target_os = "linux")]
fn has_child(procs: &std::path::Path, pid: i32) -> io::Result<bool> {
    for process in linux_processes(procs)? {
        if process?.1 == pid {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether a signal stopped `pid` for now, as Ctrl+Z does.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn suspended(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    return linux_state(pid) == Some('T');
    #[cfg(target_os = "macos")]
    return short_info(pid).is_some_and(|info| info.status == libc::SSTOP);
}

/// The state letter in `/proc/PID/stat`: `Z` has ended and is not waited for.
#[cfg(target_os = "linux")]
fn linux_state(pid: u32) -> Option<char> {
    let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let end = stat.iter().rposition(|&b| b == b')')?;
    stat.get(end + 2).map(|&b| b.into())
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

#[cfg(windows)]
pub use job::Family;

#[cfg(target_os = "linux")]
fn exit_descendants() -> Vec<i32> {
    linux_descendants(std::process::id())
}

#[cfg(target_os = "linux")]
fn linux_descendants(pid: u32) -> Vec<i32> {
    // What cannot be read is left out: the rest must still end.
    let pairs = linux_processes("/proc".as_ref()).into_iter().flatten().filter_map(Result::ok);
    tree(pid as i32, &pairs.collect::<Vec<_>>())
}

/// Each process in `procs`, the system's `/proc`, with its parent. One that
/// ends during the walk is no error.
#[cfg(target_os = "linux")]
fn linux_processes(procs: &std::path::Path) -> io::Result<impl Iterator<Item = io::Result<(i32, i32)>>> {
    let process = |entry: io::Result<std::fs::DirEntry>| {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => return Some(Err(error)),
        };
        let pid: i32 = entry.file_name().to_str()?.parse().ok()?;
        match std::fs::read(entry.path().join("stat")) {
            Ok(stat) => linux_stat(&stat).map(|(_, parent)| Ok((pid, parent))),
            Err(error) if error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH) => None,
            Err(error) => Some(Err(error)),
        }
    };
    Ok(std::fs::read_dir(procs)?.filter_map(process))
}

/// Kills what `pid`, a group that `spawn_group` started, runs in sessions of
/// their own: the containers of a `podman build`, which then ends and cleans
/// up by itself. Returns whether there was one.
#[cfg(target_os = "linux")]
pub fn kill_sessions_below(pid: u32) -> bool {
    let started = linux_descendants(pid).into_iter().map(|below| (below, started_at(below as u32)));
    // The second look comes after each has its start time: a number that
    // another program got since is not below `pid`, or started later.
    let started: Vec<_> = started.collect();
    let below = linux_descendants(pid);
    let mut killed = false;
    for (process, start) in started {
        let id = process as u32;
        if start.is_some() && below.contains(&process) && session_of(id).is_some_and(|session| session != pid) && started_at(id) == start {
            signal_pid(process);
            killed = true;
        }
    }
    killed
}

#[cfg(target_os = "macos")]
fn exit_descendants() -> Vec<i32> {
    let mut out = vec![std::process::id() as i32];
    let mut i = 0;
    while i < out.len() {
        let pid = out[i];
        i += 1;
        out.extend(children(pid).unwrap_or_default());
    }
    out.remove(0);
    out
}

#[cfg(target_os = "macos")]
fn children(pid: i32) -> io::Result<Vec<i32>> {
    // SAFETY: list_pids gives a buffer of that many writable bytes.
    list_pids(|buffer, bytes| unsafe { libc::proc_listchildpids(pid, buffer, bytes) })
}

/// The pids that one of libproc's list calls gives. `list` takes a buffer and
/// its size in bytes, and returns how many pids it wrote.
#[cfg(target_os = "macos")]
fn list_pids(list: impl Fn(*mut libc::c_void, i32) -> i32) -> io::Result<Vec<i32>> {
    let mut pids = vec![0i32; 32];
    loop {
        // libproc gives 0 for an empty list and for a failure. Only `errno` tells them apart.
        // SAFETY: __error gives this thread's own `errno`.
        unsafe { *libc::__error() = 0 };
        let n = list(pids.as_mut_ptr().cast(), std::mem::size_of_val(pids.as_slice()) as i32);
        let error = io::Error::last_os_error();
        if n < 0 || n == 0 && error.raw_os_error() != Some(0) {
            return Err(error);
        }
        let n = n as usize;
        if n < pids.len() {
            pids.truncate(n);
            pids.retain(|&pid| pid > 0);
            return Ok(pids);
        }
        pids.resize(pids.len() * 2, 0);
    }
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

/// Each group a Job Object: the command starts suspended, joins its job,
/// then runs, so all it starts is in the job from its first instruction.
#[cfg(windows)]
mod job {
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, OnceLock, RwLock, RwLockWriteGuard, TryLockError};
    use std::thread;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
        JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
        QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_NO_WINDOW, CREATE_SUSPENDED, GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };

    #[link(name = "ntdll")]
    unsafe extern "system" {
        // a process started suspended runs on: std keeps no handle to its thread
        fn NtResumeProcess(process: HANDLE) -> i32;
    }

    /// Each running group's job by its pid; a handle as usize, to be Send.
    static JOBS: Mutex<Vec<(u32, usize)>> = Mutex::new(Vec::new());
    // Keep the handle until the kernel closes it at UI process exit.
    static OWNER_JOB: OnceLock<Result<OwnedHandle, i32>> = OnceLock::new();
    // True if the job still allows new children to leave it.
    static UI_LAUNCH: RwLock<bool> = RwLock::new(false);
    /// The updater has that lock, or takes it. It can hold it for long, and a terminal only while its shell starts.
    static INSTALLING: AtomicBool = AtomicBool::new(false);

    fn tie(job: HANDLE) -> bool {
        set_limits(job, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)
    }

    fn set_limits(job: HANDLE, flags: u32) -> bool {
        // SAFETY: a zeroed limit is no limit; job is a live job handle.
        let mut limit: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limit.BasicLimitInformation.LimitFlags = flags;
        let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
        unsafe { SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const limit).cast(), size) != 0 }
    }

    pub(super) fn own_ui_children() -> io::Result<()> {
        let owned = OWNER_JOB.get_or_init(|| {
            let last = || io::Error::last_os_error().raw_os_error().unwrap_or(1);
            // SAFETY: null asks for a private job with a non-inheritable handle.
            let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if raw.is_null() {
                return Err(last());
            }
            // SAFETY: ownership of a live handle returned by CreateJobObjectW.
            let job = unsafe { OwnedHandle::from_raw_handle(raw) };
            if !tie(raw) || unsafe { AssignProcessToJobObject(raw, GetCurrentProcess()) } == 0 {
                return Err(last());
            }
            Ok(job)
        });
        owned.as_ref().map(|_| ()).map_err(|&e| io::Error::from_raw_os_error(e))
    }

    /// The time in which new children can leave the UI's job.
    struct Leave {
        allowed: RwLockWriteGuard<'static, bool>,
        job: HANDLE,
    }

    impl Leave {
        /// Children already in the job stay in it.
        fn run<T>(mut allowed: RwLockWriteGuard<'static, bool>, job: HANDLE, start: impl FnOnce() -> T) -> io::Result<T> {
            if *allowed {
                return Err(not_restored());
            }
            if !set_limits(job, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK) {
                return Err(io::Error::last_os_error());
            }
            *allowed = true;
            let mut leave = Self { allowed, job };
            let result = start();
            leave.restore()?;
            Ok(result)
        }

        fn restore(&mut self) -> io::Result<()> {
            if *self.allowed {
                if !tie(self.job) {
                    return Err(io::Error::last_os_error());
                }
                *self.allowed = false;
            }
            Ok(())
        }
    }

    impl Drop for Leave {
        fn drop(&mut self) {
            if let Err(error) = self.restore() {
                eprintln!("Could not restore the Collab child process limit: {error}");
            }
        }
    }

    fn not_restored() -> io::Error {
        io::Error::other("Collab's child process limit was not restored")
    }

    fn ui_job() -> Option<HANDLE> {
        OWNER_JOB.get()?.as_ref().ok().map(AsRawHandle::as_raw_handle)
    }

    fn updating() -> io::Error {
        io::Error::new(io::ErrorKind::WouldBlock, "The Collab updater is starting")
    }

    pub(super) fn with_update_installer<T>(install: impl FnOnce() -> T) -> io::Result<T> {
        struct Installing;
        impl Drop for Installing {
            fn drop(&mut self) {
                INSTALLING.store(false, Ordering::Release);
            }
        }

        let job = ui_job().ok_or_else(|| io::Error::other("No Collab UI job"))?;
        if INSTALLING.swap(true, Ordering::AcqRel) {
            return Err(updating());
        }
        // It ends after the lock.
        let _installing = Installing;
        let allowed = UI_LAUNCH.try_write().map_err(|_| io::Error::new(io::ErrorKind::WouldBlock, "A Collab process is starting"))?;
        // Tauri starts NSIS and exits on success.
        Leave::run(allowed, job, install)
    }

    pub(super) fn outside_ui_job<T>(stopped: impl Fn() -> bool, start: impl FnOnce() -> T) -> io::Result<T> {
        // Without the job there is nothing to leave.
        let Some(job) = ui_job() else { return Ok(start()) };
        // Wait while another shell starts, but not behind the updater.
        let allowed = loop {
            let lock = UI_LAUNCH.try_write();
            if stopped() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            match lock {
                Ok(allowed) => break allowed,
                Err(TryLockError::WouldBlock) if !INSTALLING.load(Ordering::Acquire) => thread::sleep(Duration::from_millis(1)),
                Err(_) => return Err(updating()),
            }
        };
        Leave::run(allowed, job, start)
    }

    /// A process and all that it starts. This only counts them: no limit and no drop ends one.
    pub struct Family(OwnedHandle);

    impl Family {
        /// `pid` must be a process that the caller holds, so that no other one has its id. What it started before this call does not count.
        pub fn of(pid: u32) -> io::Result<Self> {
            // SAFETY: null asks for a private job. Both new handles are owned at once and live through the calls below.
            let (job, process) = unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let job = OwnedHandle::from_raw_handle(job);
                let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
                if process.is_null() {
                    return Err(io::Error::last_os_error());
                }
                (job, OwnedHandle::from_raw_handle(process))
            };
            // SAFETY: both handles are open.
            if unsafe { AssignProcessToJobObject(job.as_raw_handle(), process.as_raw_handle()) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(job))
        }

        /// How many of them still run.
        pub fn count(&self) -> io::Result<u32> {
            running(self.0.as_raw_handle())
        }
    }

    fn running(job: HANDLE) -> io::Result<u32> {
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        let size = std::mem::size_of_val(&info) as u32;
        // SAFETY: the caller's handle is open, and info is as large as the size given.
        let read = unsafe { QueryInformationJobObject(job, JobObjectBasicAccountingInformation, (&raw mut info).cast(), size, std::ptr::null_mut()) };
        if read == 0 { Err(io::Error::last_os_error()) } else { Ok(info.ActiveProcesses) }
    }

    #[cfg(test)]
    pub(super) fn owner_limits() -> u32 {
        let job = OWNER_JOB.get().unwrap().as_ref().unwrap().as_raw_handle();
        let mut limit = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        let size = std::mem::size_of_val(&limit) as u32;
        // SAFETY: job is live and limit has the size and type the query expects.
        assert_ne!(unsafe { QueryInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw mut limit).cast(), size, std::ptr::null_mut()) }, 0);
        limit.BasicLimitInformation.LimitFlags
    }

    /// `tied`: the job's processes end when its last handle, collab's, is
    /// closed, as when collab ends.
    pub fn spawn(cmd: &mut Command, tied: bool) -> io::Result<Child> {
        spawn_with(cmd, tied, |_| ())
    }

    pub(super) fn spawn_hidden(cmd: &mut Command) -> io::Result<Child> {
        // Both the desktop project worker and SSH use this path. Do not wait
        // while the caller holds its own cancellation lock.
        let _allowed = match UI_LAUNCH.try_read() {
            Ok(allowed) if *allowed => return Err(not_restored()),
            Ok(allowed) => allowed,
            Err(TryLockError::WouldBlock) if !INSTALLING.load(Ordering::Acquire) => {
                return Err(io::Error::new(io::ErrorKind::ResourceBusy, "A Collab terminal is starting"));
            }
            Err(_) => return Err(updating()),
        };
        spawn_with_flags(cmd, true, CREATE_NO_WINDOW, |_| ())
    }

    pub(super) fn spawn_with(cmd: &mut Command, tied: bool, after_create: impl FnOnce(&Child)) -> io::Result<Child> {
        spawn_with_flags(cmd, tied, 0, after_create)
    }

    fn spawn_with_flags(cmd: &mut Command, tied: bool, flags: u32, after_create: impl FnOnce(&Child)) -> io::Result<Child> {
        let mut child = cmd.creation_flags(CREATE_SUSPENDED | flags).spawn()?;
        after_create(&child);
        let process = child.as_raw_handle() as HANDLE;
        // SAFETY: process is the child's live handle; job is checked before use
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() || (tied && !tie(job)) || unsafe { AssignProcessToJobObject(job, process) } == 0 {
            let e = io::Error::last_os_error();
            if !job.is_null() {
                unsafe { CloseHandle(job) };
            }
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        {
            let mut jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
            if super::EXITING.load(Ordering::Acquire) {
                drop(jobs);
                // SAFETY: the suspended child is in this job and the handle is open.
                unsafe {
                    TerminateJobObject(job, 1);
                    CloseHandle(job);
                }
                let _ = child.wait();
                return Err(io::ErrorKind::Interrupted.into());
            }
            jobs.push((child.id(), job as usize));
        }
        // SAFETY: as above
        unsafe { NtResumeProcess(process) };
        Ok(child)
    }

    /// Ends every process in `pid`'s job, with exit code 1 if registered.
    pub fn terminate(pid: u32) -> io::Result<bool> {
        let jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(&(_, job)) = jobs.iter().find(|(p, _)| *p == pid) else { return Ok(false) };
        // SAFETY: the handle is open until close takes it out.
        if unsafe { TerminateJobObject(job as HANDLE, 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(true)
    }

    /// Whether `pid`'s job still has a process; a query that fails is
    /// unknown, so yes. A job closed or never made has none.
    pub fn active(pid: u32) -> bool {
        let jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(&(_, job)) = jobs.iter().find(|(p, _)| *p == pid) else { return false };
        // The handle is open until close takes it out.
        running(job as HANDLE).map_or(true, |count| count > 0)
    }

    /// The group whose job `pid` is in. A parent's pid would not say it: the
    /// parent can have ended, and its pid can be another process's now.
    pub fn leader(pid: u32) -> Option<u32> {
        // SAFETY: OpenProcess takes no pointer. The new handle is owned at once and lives through the calls below.
        let process = unsafe {
            let raw = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if raw.is_null() {
                return None;
            }
            OwnedHandle::from_raw_handle(raw)
        };
        let jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
        let holds = |job: usize| {
            let mut inside = 0;
            // SAFETY: both handles are open, and inside is writable.
            unsafe { IsProcessInJob(process.as_raw_handle(), job as HANDLE, &mut inside) != 0 && inside != 0 }
        };
        jobs.iter().find(|(_, job)| holds(*job)).map(|(leader, _)| *leader)
    }

    pub fn close(pid: u32) {
        let mut jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = jobs.iter().position(|(p, _)| *p == pid) {
            let (_, job) = jobs.swap_remove(i);
            // SAFETY: taken out of JOBS, so closed once
            unsafe { CloseHandle(job as HANDLE) };
        }
    }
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

/// Stops `child` and every process under it. Claude Code runs each Bash
/// command in a session of its own, out of reach of a kill of its group, so
/// they are found by parent before it goes; else a cargo test or a sleep it
/// started lives on.
pub fn kill_tree(child: &mut Child) {
    kill_tree_of(child.id());
    let _ = child.kill();
    let _ = child.wait();
}

/// Ends `child`, what it started, and what is left in its group.
pub(crate) fn end_child(child: &mut Child) {
    let pid = child.id();
    // On Windows all of them are in its job, which one system call ends.
    // `taskkill` is a program that must start first.
    #[cfg(windows)]
    if matches!(signal_group(pid), Ok(true)) {
        let _ = child.wait();
        return ended(pid);
    }
    kill_tree(child);
    let _ = kill_group(pid);
    ended(pid);
}

/// `kill_tree` of a process whose `Child` another thread holds, to wait
/// for it: the processes under `pid`, then `pid`.
pub fn kill_tree_of(pid: u32) {
    #[cfg(unix)]
    {
        let under = descendants(pid);
        for pid in under.into_iter().rev() {
            signal_pid(pid);
        }
        signal_pid(pid as i32);
    }
    #[cfg(windows)]
    {
        let _ = taskkill(&[pid]);
    }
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

#[cfg(unix)]
fn signal_pid(pid: i32) {
    if pid > 0 {
        // SAFETY: a signal to one process in the descendant list.
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
}

/// The processes under `pid`, from ps's parent of each.
#[cfg(unix)]
fn descendants(pid: u32) -> Vec<i32> {
    let Ok(o) = Command::new("ps").args(["-A", "-o", "pid=", "-o", "ppid="]).output() else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&o.stdout);
    let pairs: Vec<(i32, i32)> = text
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?))
        })
        .collect();
    tree(pid as i32, &pairs)
}

#[cfg(unix)]
fn tree(pid: i32, pairs: &[(i32, i32)]) -> Vec<i32> {
    let mut out = vec![pid];
    let mut i = 0;
    while i < out.len() {
        let p = out[i];
        out.extend(pairs.iter().filter(|(_, pp)| *pp == p).map(|(c, _)| *c));
        i += 1;
    }
    out.remove(0);
    out
}

/// `taskkill /F /T`: each of `pids` with the processes under it.
#[cfg(windows)]
fn taskkill(pids: &[u32]) -> std::io::Result<()> {
    let mut cmd = Command::new("taskkill");
    cmd.args(["/F", "/T"]);
    for p in pids {
        cmd.arg("/PID").arg(p.to_string());
    }
    cmd.stdout(Stdio::null()).stderr(Stdio::null()).status().map(drop)
}

/// Runs `cmd` in its own process group, its stdout read whole: its output
/// and how it ended; None once `cancelled`, the group killed. The caller
/// decides where stderr goes.
pub(crate) fn run_command(cmd: &mut Command, cancelled: &dyn Fn() -> bool) -> io::Result<Option<(Vec<u8>, std::process::ExitStatus)>> {
    run_command_polling(cmd, cancelled, std::time::Duration::from_millis(50))
}

/// A caller that runs many short commands can check for exit sooner.
pub(crate) fn run_command_polling(
    cmd: &mut Command,
    cancelled: &dyn Fn() -> bool,
    interval: std::time::Duration,
) -> io::Result<Option<(Vec<u8>, std::process::ExitStatus)>> {
    Ok(run_command_capped(cmd, cancelled, interval, usize::MAX)?.map(|(out, status)| (out.kept, status)))
}

/// The same, keeping at most `limit` bytes of stdout: `more` counts the
/// rest.
pub(crate) fn run_command_capped(
    cmd: &mut Command,
    cancelled: &dyn Fn() -> bool,
    interval: std::time::Duration,
    limit: usize,
) -> io::Result<Option<(crate::platform::capture::Output, std::process::ExitStatus)>> {
    Ok(run_piped(cmd.stdout(Stdio::piped()), cancelled, interval, limit)?.map(|(out, _, status)| (out, status)))
}

/// What a command wrote and how it ended.
pub struct Ran {
    pub out: Vec<u8>,
    pub errors: Vec<u8>,
    pub status: std::process::ExitStatus,
}

/// The same with stderr too, at most `limit` bytes of each.
pub fn run_with_errors(cmd: &mut Command, cancelled: &dyn Fn() -> bool, limit: usize) -> io::Result<Option<Ran>> {
    run_errors(cmd.stdout(Stdio::piped()), cancelled, limit)
}

/// The same for a command whose stdout nobody may read: `out` is empty.
pub fn run_only_errors(cmd: &mut Command, cancelled: &dyn Fn() -> bool, limit: usize) -> io::Result<Option<Ran>> {
    run_errors(cmd.stdout(Stdio::null()), cancelled, limit)
}

fn run_errors(cmd: &mut Command, cancelled: &dyn Fn() -> bool, limit: usize) -> io::Result<Option<Ran>> {
    let ran = run_piped(cmd.stderr(Stdio::piped()), cancelled, std::time::Duration::from_millis(5), limit)?;
    Ok(ran.map(|(out, errors, status)| Ran { out: out.kept, errors: errors.kept, status }))
}

/// Its stdout, then its stderr, each empty unless `cmd` pipes it.
fn run_piped(
    cmd: &mut Command,
    cancelled: &dyn Fn() -> bool,
    interval: std::time::Duration,
    limit: usize,
) -> io::Result<Option<(super::capture::Output, super::capture::Output, std::process::ExitStatus)>> {
    use super::capture::Capture;

    if cancelled() {
        return Ok(None);
    }
    let mut child = spawn_group(cmd.stdin(Stdio::null()))?;
    let pid = child.id();
    let capture = (|| {
        let out = child.stdout.take().map(|stdout| Capture::start(stdout, limit)).transpose()?;
        io::Result::Ok((out, child.stderr.take().map(|stderr| Capture::start(stderr, limit)).transpose()?))
    })();
    let finished = |capture: &Option<Capture>| capture.as_ref().is_none_or(Capture::is_finished);
    // The command and its pipes all end, or the stop comes: a
    // process it left behind can hold a pipe after it exits.
    let status = if let Ok((out, errors)) = &capture {
        let mut status = None;
        loop {
            if cancelled() {
                break Ok(None);
            }
            if status.is_none() {
                match child.try_wait() {
                    Ok(next) => status = next,
                    Err(e) => break Err(e),
                }
            }
            if status.is_some() && finished(out) && finished(errors) {
                break Ok(status);
            }
            std::thread::sleep(interval);
        }
    } else {
        Ok(None)
    };
    // What it left behind ends with it, before its job is closed.
    if !matches!(status, Ok(Some(_))) || group_left(pid) {
        let _ = kill_group(pid);
    }
    let _ = child.wait();
    ended(pid);
    let (out, errors) = capture?;
    let (out, errors) = (out.map(Capture::finish).transpose(), errors.map(Capture::finish).transpose());
    let Some(status) = status? else { return Ok(None) };
    // Success requires is_finished above, before finish can cut capture short.
    Ok(Some((out?.unwrap_or_default(), errors?.unwrap_or_default(), status)))
}

#[cfg(all(test, unix))]
pub(super) mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::thread;

    #[test]
    fn a_parent_that_the_system_does_not_name_leaves_the_caller_unknown() {
        // 40 → 30 → 20 → 10 → 1; the parent of 50 cannot be read, and 60 and 61 are a loop
        let parent = |pid| match pid {
            40 => Some(30),
            30 => Some(20),
            20 => Some(10),
            10 => Some(1),
            45 => Some(50),
            60 => Some(61),
            61 => Some(60),
            _ => None,
        };
        assert_eq!(descends(40, 20, parent), Some(true));
        assert_eq!(descends(40, 99, parent), Some(false));
        for unknown in [45, 50, 60] {
            assert_eq!(descends(unknown, 20, parent), None);
        }
    }

    #[test]
    fn a_process_has_children_only_while_one_that_it_started_runs() {
        let mut parent = Command::new("sh")
            .args(["-c", "sleep 600 & echo $!; read -r line; kill $!; wait; echo; read -r line"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut said = BufReader::new(parent.stdout.take().unwrap()).lines();
        said.next().unwrap().unwrap();
        assert!(has_children(parent.id()).unwrap());
        use std::io::Write;
        parent.stdin.as_mut().unwrap().write_all(b"\n").unwrap();
        said.next().unwrap().unwrap();
        assert!(!has_children(parent.id()).unwrap());
        drop(parent.stdin.take());
        parent.wait().unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_process_list_that_cannot_be_read_is_not_an_empty_one() {
        let procs = tempfile::tempdir().unwrap();
        assert!(!has_child(procs.path(), 7).unwrap());
        // A process that ended during the walk has no file any more.
        std::fs::create_dir(procs.path().join("8")).unwrap();
        assert!(!has_child(procs.path(), 7).unwrap());
        std::fs::create_dir(procs.path().join("9")).unwrap();
        std::fs::write(procs.path().join("9/stat"), "9 (a) b) S 7 9 9").unwrap();
        assert!(has_child(procs.path(), 7).unwrap() && !has_child(procs.path(), 9).unwrap());
        std::fs::create_dir(procs.path().join("8/stat")).unwrap();
        assert!(has_child(procs.path(), 9).is_err());
        assert!(has_child(&procs.path().join("missing"), 7).is_err());
    }

    /// Whether what `start` starts can open the terminal, as sudo does.
    fn opens_terminal(start: impl FnOnce(&mut Command) -> Child) -> String {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "(exec 3<>/dev/tty) 2>/dev/null && echo terminal || echo none"]).stdin(Stdio::null()).stdout(Stdio::piped());
        let child = start(&mut cmd);
        let pid = child.id();
        let out = child.wait_with_output().unwrap();
        ended(pid);
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    /// Runs one of these tests as a collab in a terminal: in a process of its
    /// own that leads a session with a pseudo terminal. What it printed.
    pub(in crate::platform) fn in_a_terminal(test: &str) -> String {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        use std::os::unix::process::CommandExt;
        let (mut main, mut side) = (-1, -1);
        // SAFETY: both descriptors are writable, and the optional pointers are null.
        assert_eq!(unsafe { libc::openpty(&mut main, &mut side, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) }, 0);
        // SAFETY: openpty gave these two descriptors, which nothing else owns.
        let (_main, side) = unsafe { (OwnedFd::from_raw_fd(main), OwnedFd::from_raw_fd(side)) };
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", test, "--include-ignored", "--nocapture"]).stdin(Stdio::null());
        own_session(&mut cmd);
        let terminal = side.as_raw_fd();
        // SAFETY: only an ioctl on a descriptor that stays open until the exec.
        unsafe {
            cmd.pre_exec(move || if libc::ioctl(terminal, libc::TIOCSCTTY as _, 0) < 0 { Err(io::Error::last_os_error()) } else { Ok(()) });
        }
        let out = cmd.output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        // a wrong name runs no test and is a success too
        assert!(out.status.success() && text.contains("1 passed"), "{text}{}", String::from_utf8_lossy(&out.stderr));
        text
    }

    /// Run by the test below as a collab in a terminal.
    #[test]
    #[ignore = "started by the test below"]
    fn collab_in_a_terminal() {
        use std::os::unix::process::CommandExt;
        let results = [
            // As commands started before: a group in collab's session.
            opens_terminal(|cmd| cmd.process_group(0).spawn().unwrap()),
            opens_terminal(|cmd| spawn_group(cmd).unwrap()),
            opens_terminal(|cmd| spawn_tied(cmd).unwrap()),
            opens_terminal(|cmd| {
                own_session(cmd);
                cmd.spawn().unwrap()
            }),
        ];
        println!("opens: {}.", results.join(" "));
    }

    #[test]
    fn a_member_s_command_cannot_open_the_person_s_terminal() {
        let out = in_a_terminal("platform::proc::tests::collab_in_a_terminal");
        assert!(out.contains("opens: terminal none none none."), "{out}");
    }

    /// Starts `script` as a `$` command runs, and waits for its first line.
    pub(super) fn started(script: &str) -> (Child, BufReader<std::process::ChildStdout>) {
        let mut child = spawn_group(Command::new("sh").args(["-c", script]).stdout(Stdio::piped())).unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        out.read_line(&mut String::new()).unwrap();
        (child, out)
    }

    #[test]
    fn a_stop_ends_a_process_that_the_command_is_just_starting() {
        // The shell starts one process after another, so that the signal comes
        // while it does. At times a group that is gone and one that ignores
        // SIGTERM are before it in the list.
        let (mut gone, _out) = started("echo x");
        gone.wait().unwrap();
        ended(gone.id());
        let stop = |worker: u64, round: u64, term: bool, other: u32| {
            let (mut child, _out) = started("echo x; i=0; while [ $i -lt 40 ]; do sleep 30 & i=$((i + 1)); done; wait");
            let pid = child.id();
            thread::sleep(std::time::Duration::from_micros((worker * 61 + round * 137) % 2000));
            let groups = [gone.id(), other, pid];
            kill_groups(if round == 0 { &groups } else { &groups[2..] }, term).unwrap();
            child.wait().unwrap();
            let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while group_left(pid) && std::time::Instant::now() < end {
                thread::sleep(std::time::Duration::from_millis(1));
            }
            let left = group_left(pid);
            let _ = kill_group(pid);
            ended(pid);
            left
        };
        let left = [true, false].map(|term| {
            let (mut other, _out) = started("trap '' TERM; echo x; sleep 30");
            let pid = other.id();
            let left = thread::scope(|s| {
                let workers: Vec<_> = (0..16).map(|w| s.spawn(move || (0..20).filter(|&r| stop(w, r, term, pid)).count())).collect();
                workers.into_iter().map(|w| w.join().unwrap()).sum::<usize>()
            });
            let _ = kill_group(pid);
            other.wait().unwrap();
            ended(pid);
            left
        });
        assert_eq!(left, [0, 0], "of 320 commands each ran on after SIGTERM and SIGKILL");
    }

    #[test]
    fn a_command_s_errors_are_kept_apart_from_its_output() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo code; echo why >&2; exit 76"]);
        let ran = run_with_errors(&mut cmd, &|| false, 3).unwrap().unwrap();
        assert_eq!((&ran.out[..], &ran.errors[..], ran.status.code()), (&b"cod"[..], &b"why"[..], Some(76)));
        let ran = run_only_errors(&mut cmd, &|| false, 100).unwrap().unwrap();
        assert_eq!((&ran.out[..], &ran.errors[..], ran.status.code()), (&b""[..], &b"why\n"[..], Some(76)));
        assert!(run_with_errors(Command::new("sleep").arg("30"), &|| true, 1).unwrap().is_none());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn only_the_sessions_below_a_command_are_killed() {
        // its first line is the pid of a process in another session, the second of one in its own
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "setsid sh -c 'echo $$; exec sleep 30' & sleep 30 & sleep 0.2; echo $!; wait"]);
        let mut child = spawn_group(cmd.stdout(Stdio::piped())).unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut pid = || lines.next().unwrap().unwrap().parse::<u32>().unwrap();
        let (apart, own) = (pid(), pid());
        assert!(kill_sessions_below(child.id()));
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while linux_state(apart).is_some() && std::time::Instant::now() < end {
            thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(linux_state(apart), None, "it was killed and waited for");
        assert!(linux_state(own).is_some_and(|state| state != 'Z') && child.try_wait().unwrap().is_none());
        assert!(!kill_sessions_below(child.id()));
        kill_group(child.id()).unwrap();
        child.wait().unwrap();
        ended(child.id());
    }

    #[test]
    fn a_stop_lets_a_command_clean_up() {
        let (mut child, mut out) = started("trap 'sleep 0.02 && echo clean; exit' TERM; echo x; sleep 30");
        // The shell now waits for its `sleep 30`.
        thread::sleep(std::time::Duration::from_millis(300));
        kill_groups(&[child.id()], true).unwrap();
        let mut rest = String::new();
        out.read_line(&mut rest).unwrap();
        child.wait().unwrap();
        ended(child.id());
        assert_eq!(rest, "clean\n");
    }

    #[test]
    fn a_kill_ends_what_its_child_started_in_a_session_of_its_own() {
        // as Claude Code runs a Bash command: setsid, out of the child's group;
        // through perl, as macOS has no setsid command
        let script = "perl -MPOSIX -e 'POSIX::setsid() > 0 or die; exec @ARGV' sleep 300 & echo $!; wait";
        let mut child = Command::new("sh").args(["-c", script]).stdout(Stdio::piped()).spawn().unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
        let pid = line.trim().to_owned();
        let alive = || Command::new("ps").args(["-o", "stat=", "-p", &pid]).output().unwrap().stdout.first().is_some_and(|s| *s != b'Z');
        assert!(alive(), "sleep {pid} runs");
        kill_tree(&mut child);
        let gone = (0..50).any(|_| {
            thread::sleep(std::time::Duration::from_millis(20));
            !alive()
        });
        assert!(gone, "sleep {pid} lives on");
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn a_recorded_job_ended_with_its_owner() {
        assert_eq!(recover_group(Some((123, 456))), Swept::Gone);
        assert_eq!(recover_group(None), Swept::NoGroup);
    }

    /// Run as its own process by the test below: starts a tied command,
    /// says its pid on a file, and waits to be killed.
    #[test]
    #[ignore]
    fn tied_owner() {
        let Some(f) = std::env::var_os("COLLAB_TIED_PIDS") else { return };
        let mut c = Command::new("ping");
        c.args(["-n", "300", "127.0.0.1"]).stdout(Stdio::null());
        let mut child = spawn_tied(&mut c).unwrap();
        std::fs::write(f, child.id().to_string()).unwrap();
        let _ = child.wait();
    }

    fn running(pid: &str) -> bool {
        let out = Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH"]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).contains(pid)
    }

    #[test]
    fn a_failed_update_restores_ui_child_cleanup() {
        use windows_sys::Win32::System::JobObjects::{JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK};

        const PID_FILE: &str = "COLLAB_TEST_UPDATE_CHILD_PID";
        if let Some(file) = std::env::var_os(PID_FILE) {
            own_ui_children().unwrap();
            let child = Command::new("ping.exe").args(["-n", "60", "127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap();
            std::fs::write(file, child.id().to_string()).unwrap();
            let error = with_update_installer(|| {
                assert_eq!(job::owner_limits(), JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK);
                let never = &mut Command::new("collab-test-command-that-must-not-start");
                let worker = spawn_project_worker(never).unwrap_err();
                assert_eq!(worker.kind(), io::ErrorKind::WouldBlock);
                let ssh = crate::runtime::askpass::Askpass::default().start_hidden(never, |_| ()).unwrap_err();
                assert_eq!(ssh.kind(), io::ErrorKind::WouldBlock);
                Err::<(), _>(io::Error::other("installer launch failed"))
            })
            .unwrap()
            .unwrap_err();
            assert_eq!(error.to_string(), "installer launch failed");
            assert_eq!(job::owner_limits(), JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE);
            // The kernel ends the pre-existing child when this process exits normally.
            std::process::exit(0);
        }

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pid");
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "platform::proc::windows_tests::a_failed_update_restores_ui_child_cleanup"])
            .env(PID_FILE, &file)
            .status()
            .unwrap();
        assert!(status.success());
        let pid = std::fs::read_to_string(file).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while running(&pid) {
            assert!(Instant::now() < deadline, "ping {pid} outlived its owner");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn what_starts_outside_the_ui_job_outlives_the_ui() {
        const PID_FILE: &str = "COLLAB_TEST_OUTSIDE_PID";
        let ping = || Command::new("ping.exe").args(["-n", "60", "127.0.0.1"]).stdout(Stdio::null()).spawn();
        if let Some(file) = std::env::var_os(PID_FILE) {
            own_ui_children().unwrap();
            let child = outside_ui_job(|| false, ping).unwrap().unwrap();
            let own = ping().unwrap();
            std::fs::write(file, format!("{} {}", child.id(), own.id())).unwrap();
            assert_eq!(job::owner_limits(), windows_sys::Win32::System::JobObjects::JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE);
            std::process::exit(0);
        }

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pid");
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "platform::proc::windows_tests::what_starts_outside_the_ui_job_outlives_the_ui"])
            .env(PID_FILE, &file)
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        let pids = std::fs::read_to_string(file).unwrap();
        let (outside, own) = pids.split_once(' ').unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while running(own) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        let left = (running(outside), running(own));
        let _ = Command::new("taskkill").args(["/F", "/PID", outside]).stdout(Stdio::null()).status();
        assert_eq!(left, (true, false));
    }

    #[test]
    fn nothing_else_starts_while_a_shell_leaves_the_ui_job() {
        use std::sync::atomic::{AtomicU32, Ordering};

        const CHILD: &str = "COLLAB_TEST_SHELL_STARTS";
        if std::env::var_os(CHILD).is_some() {
            own_ui_children().unwrap();
            let never = || panic!("it started after the stop");
            assert_eq!(outside_ui_job(|| true, never).unwrap_err().kind(), io::ErrorKind::Interrupted);
            // A try to start it would not find it, which is another error.
            let absent = &mut Command::new("collab-test-command-that-must-not-start");
            let shell = || {
                // The stop comes while another shell waits for this one.
                let asked = AtomicU32::new(0);
                let stopped = || asked.fetch_add(1, Ordering::Relaxed) == 20;
                assert_eq!(outside_ui_job(stopped, never).unwrap_err().kind(), io::ErrorKind::Interrupted);
                assert_eq!(asked.into_inner(), 21);
                assert!(shell_starts(&spawn_project_worker(absent).unwrap_err()));
                assert!(shell_starts(&crate::runtime::askpass::Askpass::default().start_hidden(absent, |_| ()).unwrap_err()));
            };
            outside_ui_job(|| false, shell).unwrap();
            let mut later = spawn_hidden(Command::new("cmd.exe").args(["/C", "exit 0"])).unwrap();
            assert!(later.wait().unwrap().success());
            ended(later.id());
            std::process::exit(0);
        }

        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "platform::proc::windows_tests::nothing_else_starts_while_a_shell_leaves_the_ui_job"])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn a_family_counts_what_a_process_starts_and_ends_nothing() {
        use std::io::Write;

        let mut shell = Command::new("cmd.exe").args(["/Q", "/K"]).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
        let family = Family::of(shell.id()).unwrap();
        let until = |expected, stage| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let count = family.count().unwrap();
                if count == expected {
                    break;
                }
                assert!(Instant::now() < deadline, "{stage}: expected {expected} active processes, got {count}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        until(1, "shell started");
        let mut input = shell.stdin.take().unwrap();
        input.write_all(b"start /b ping.exe -n 4 127.0.0.1 >nul 2>nul\r\n").unwrap();
        until(2, "command started");
        input.write_all(b"exit\r\n").unwrap();
        assert!(shell.wait().unwrap().success());
        // The job can count an exited process until Windows releases its references.
        drop(shell);
        until(1, "command outlives its shell");
        until(0, "command exited");
    }

    #[test]
    fn a_child_not_yet_registered_ends_on_forced_exit() {
        use std::io;
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use std::thread;
        use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject};

        const ROOT: &str = "COLLAB_TEST_WINDOWS_EXIT_ROOT";
        if let Some(dir) = std::env::var_os(ROOT) {
            let dir = std::path::PathBuf::from(dir);
            own_ui_children().unwrap();
            let mut normal = spawn_group(Command::new("cmd.exe").args(["/C", "exit 0"])).unwrap();
            assert!(normal.wait().unwrap().success());
            ended(normal.id());

            let pid = dir.join("pid");
            thread::spawn(move || {
                let mut cmd = Command::new("cmd.exe");
                cmd.args(["/C", "exit 0"]);
                let _ = job::spawn_with(&mut cmd, false, move |child| {
                    std::fs::write(pid, child.id().to_string()).unwrap();
                    loop {
                        thread::park();
                    }
                });
            });
            let start = Instant::now();
            while !dir.join("force").exists() {
                assert!(start.elapsed() < Duration::from_secs(20));
                thread::sleep(Duration::from_millis(10));
            }
            exit_without_waiting();
        }

        let dir = tempfile::tempdir().unwrap();
        let mut owner = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "platform::proc::windows_tests::a_child_not_yet_registered_ends_on_forced_exit"])
            .env(ROOT, dir.path())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let pid: u32 = loop {
            if let Ok(pid) = std::fs::read_to_string(dir.path().join("pid")).and_then(|s| s.parse().map_err(io::Error::other)) {
                break pid;
            }
            if Instant::now() >= deadline {
                let _ = owner.kill();
                let _ = owner.wait();
                panic!("the suspended child never started");
            }
            thread::sleep(Duration::from_millis(10));
        };
        // SAFETY: a successful open returns a live process handle for this PID.
        let raw = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, pid) };
        assert!(!raw.is_null());
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        assert_eq!(unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) }, WAIT_TIMEOUT);
        std::fs::write(dir.path().join("force"), "").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            if let Some(status) = owner.try_wait().unwrap() {
                break Some(status);
            }
            if Instant::now() >= deadline {
                let _ = owner.kill();
                let _ = owner.wait();
                break None;
            }
            thread::sleep(Duration::from_millis(10));
        };
        let ended = unsafe { WaitForSingleObject(handle.as_raw_handle(), 3000) } == WAIT_OBJECT_0;
        if !ended {
            unsafe { TerminateProcess(handle.as_raw_handle(), 1) };
        }
        assert!(status.is_some_and(|s| s.success()), "forced exit waited for process creation: {status:?}");
        assert!(ended, "the suspended child outlived its owner");
    }

    #[test]
    fn a_tied_command_ends_when_collab_is_killed() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("pid");
        let mut owner = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "platform::proc::windows_tests::tied_owner", "--ignored", "--nocapture"])
            .env("COLLAB_TIED_PIDS", &f)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        let pid = loop {
            if let Ok(p) = std::fs::read_to_string(&f).map(|s| s.trim().to_owned())
                && !p.is_empty()
            {
                break p;
            }
            assert!(Instant::now() < deadline, "the owner never started its command");
            std::thread::sleep(Duration::from_millis(50));
        };
        assert!(running(&pid));
        // TerminateProcess: no unwinding, no handle closed by collab itself
        owner.kill().unwrap();
        owner.wait().unwrap();
        let gone = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            !running(&pid)
        });
        assert!(gone, "ping {pid} outlived its owner");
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
pub(crate) fn started_at(pid: u32) -> Option<i64> {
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
fn sweep_group(pgid: i64, started: i64) -> Swept {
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

#[cfg(all(test, unix))]
pub(crate) mod recovery_tests;
