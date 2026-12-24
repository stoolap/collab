//! Runs a program between this process and its caller: the program's output
//! goes through pipes that this process reads, and the caller sees the same
//! bytes and the same end as without it. The program stays in this process's
//! group and session, so a kill of the group ends both.

use std::fs::File;
use std::io::{self, PipeReader, Read, Write};
use std::mem::ManuallyDrop;
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::process::ExitStatusExt;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::thread;

const BUFFER: usize = 64 << 10;
/// The most that a pipe of the default size holds on Linux and macOS.
const PIPE: usize = 64 << 10;

/// What reads a copy of the bytes of one stream.
pub type Reader = Box<dyn FnMut(&[u8]) + Send>;

/// The device and inode of the open file `fd`, and whether it is a regular file.
pub fn target(fd: RawFd) -> Option<((u64, u64), bool)> {
    // SAFETY: zero is a valid initial value, and stat is writable.
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut stat) } < 0 {
        return None;
    }
    // The types differ between systems.
    #[allow(clippy::unnecessary_cast)]
    Some(((stat.st_dev as u64, stat.st_ino as u64), stat.st_mode & libc::S_IFMT == libc::S_IFREG))
}

/// Whether stdout and stderr are one file that was opened twice (`>f 2>f`).
/// Each then writes at a place of its own, over what the other wrote, so only
/// the program itself can write there in the right order. Pipes and devices
/// have no such place.
pub fn one_file_twice() -> bool {
    let (out, err) = (target(libc::STDOUT_FILENO), target(libc::STDERR_FILENO));
    if out != err || !out.is_some_and(|(_, file)| file) {
        return false;
    }
    // The status flags belong to the opening, so `2>&1` shows a change made
    // through the other. A regular file does not use this flag.
    // SAFETY: fcntl with integers only.
    unsafe {
        let flags = libc::fcntl(libc::STDOUT_FILENO, libc::F_GETFL);
        // One opening has one set of flags, before and after the change.
        if flags < 0
            || libc::fcntl(libc::STDERR_FILENO, libc::F_GETFL) != flags
            || libc::fcntl(libc::STDOUT_FILENO, libc::F_SETFL, flags ^ libc::O_NONBLOCK) < 0
        {
            return true;
        }
        let changed = libc::fcntl(libc::STDERR_FILENO, libc::F_GETFL);
        libc::fcntl(libc::STDOUT_FILENO, libc::F_SETFL, flags);
        changed != flags ^ libc::O_NONBLOCK
    }
}

/// Lets go of the caller's `fd`, which stays open on nothing: no file opened
/// later can take its number.
fn release(fd: RawFd) {
    if let Ok(null) = File::options().read(true).write(true).open("/dev/null") {
        // SAFETY: both are open, and nothing here reads or writes `fd` after this.
        unsafe { libc::dup2(null.as_raw_fd(), fd) };
    }
}

/// Runs `cmd` to its end, and ends this process as `cmd` ended. `reader`
/// makes the reader of each stream; `end` runs once `cmd` has ended and its
/// output is written. Returns only when `cmd` cannot start this way.
pub fn run(cmd: &mut Command, reader: impl Fn() -> Reader, end: impl FnOnce()) -> io::Error {
    match start(cmd, reader) {
        Ok((status, left)) => {
            end();
            for (at, _) in left.iter().enumerate() {
                pump(&left, at);
            }
            finish(status)
        }
        Err(e) => e,
    }
}

type Left = Vec<(PipeReader, RawFd)>;

/// The end of `cmd`, and the streams that a program it left behind holds.
fn start(cmd: &mut Command, reader: impl Fn() -> Reader) -> io::Result<(std::process::ExitStatus, Left)> {
    let (ended, running) = io::pipe()?;
    let (out, out_write) = io::pipe()?;
    let mut streams = vec![(out, libc::STDOUT_FILENO)];
    // One pipe for one target keeps the order of the lines.
    let one = target(libc::STDOUT_FILENO) == target(libc::STDERR_FILENO);
    if one {
        cmd.stderr(out_write.try_clone()?);
    } else {
        let (err, err_write) = io::pipe()?;
        cmd.stderr(err_write);
        streams.push((err, libc::STDERR_FILENO));
    }
    cmd.stdout(out_write);
    tie(cmd);
    let started = Arc::new(AtomicBool::new(false));
    let copies = streams
        .into_iter()
        .map(|(from, to)| {
            let (ended, reader, started) = (ended.try_clone()?, reader(), started.clone());
            thread::Builder::new().spawn(move || {
                if copy(&from, to, Some(&ended), reader) {
                    return Some((from, to));
                }
                // The caller sees the end of a stream when the program closes
                // it, not when the program ends. A program that did not start
                // still needs the streams.
                if started.load(Ordering::SeqCst) {
                    release(to);
                    if one {
                        release(libc::STDERR_FILENO);
                    }
                }
                None
            })
        })
        .collect::<io::Result<Vec<_>>>();
    let child = copies.and_then(|copies| {
        catch_signals();
        let child = cmd.spawn()?;
        started.store(true, Ordering::SeqCst);
        // The program has its own: who writes there sees when it is closed.
        release(libc::STDIN_FILENO);
        Ok((child, copies))
    });
    // This process's own write ends: a stream ends with its last writer.
    cmd.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    let (mut child, copies) = child?;
    forward_to(child.id() as i32);
    let status = wait(&mut child);
    drop(running);
    Ok((status, copies.into_iter().filter_map(|copy| copy.join().ok().flatten()).collect()))
}

/// Ends `cmd` with this process where the system can: a kill of this process
/// alone would leave it.
fn tie(cmd: &mut Command) {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        let parent = std::process::id() as i32;
        // SAFETY: only prctl and getppid in the child.
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) < 0 || libc::getppid() != parent {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = cmd;
}

/// Copies `from` to `to` until its last writer closes it, or `to` has no
/// reader any more: then `from` must close too, so that its writers end as
/// they would on `to`. True when neither came and `ended` says that the
/// program has ended: what it wrote is copied, and maybe more, as a program
/// it left behind can write all the time.
fn copy(from: &PipeReader, to: RawFd, ended: Option<&PipeReader>, mut reader: impl FnMut(&[u8])) -> bool {
    // SAFETY: `to` is this process's stdout or stderr, open to its end, and is not closed here.
    let mut out = ManuallyDrop::new(unsafe { File::from_raw_fd(to) });
    let mut buffer = vec![0; BUFFER];
    let mut watched = to;
    // Once the program has ended, what the pipe can still hold of it.
    let mut rest: Option<usize> = None;
    loop {
        let mut fds = [
            libc::pollfd { fd: from.as_raw_fd(), events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: watched, events: 0, revents: 0 },
            libc::pollfd { fd: ended.filter(|_| rest.is_none()).map_or(-1, AsRawFd::as_raw_fd), events: libc::POLLIN, revents: 0 },
        ];
        if poll(&mut fds, if rest.is_some() { 0 } else { -1 }).is_err() || fds[1].revents & (libc::POLLERR | libc::POLLHUP) != 0 {
            return false;
        }
        if fds[1].revents != 0 {
            // macOS polls no device such as /dev/null, which has no reader to lose.
            watched = -1;
        }
        if fds[2].revents != 0 {
            rest = Some(PIPE);
            continue;
        }
        if rest.is_some_and(|rest| rest == 0 || fds[0].revents == 0) {
            return true;
        }
        if fds[0].revents == 0 {
            continue;
        }
        let read = match (&mut &*from).read(&mut buffer) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Ok(0) | Err(_) => return false,
            Ok(read) => read,
        };
        if write(&mut out, &buffer[..read]).is_err() {
            return false;
        }
        reader(&buffer[..read]);
        rest = rest.map(|rest| rest.saturating_sub(read));
    }
}

/// Writes all of `bytes`, also to a pipe or socket that another program has
/// set to nonblocking.
fn write(out: &mut File, mut bytes: &[u8]) -> io::Result<()> {
    while !bytes.is_empty() {
        match out.write(bytes) {
            Ok(wrote) => bytes = &bytes[wrote..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => poll(&mut [libc::pollfd { fd: out.as_raw_fd(), events: libc::POLLOUT, revents: 0 }], -1)?,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn poll(fds: &mut [libc::pollfd], wait: i32) -> io::Result<()> {
    loop {
        // SAFETY: fds is a live slice of that length.
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, wait) } >= 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// Copies the stream at `at` on in a process of its own: a program that `cmd`
/// left behind can still write, and the caller must not wait for it.
fn pump(left: &Left, at: usize) {
    // SAFETY: the threads of this process have ended, so the child can run on.
    if unsafe { libc::fork() } != 0 {
        return;
    }
    let (from, to) = &left[at];
    let others = left.iter().map(|(other, _)| other.as_raw_fd()).filter(|&fd| fd != from.as_raw_fd());
    for fd in (0..=2).filter(|fd| fd != to).chain(others) {
        // SAFETY: the child never uses these again, and ends with _exit.
        unsafe { libc::close(fd) };
    }
    copy(from, *to, None, |_| ());
    // SAFETY: ends the child without the parent's exit work.
    unsafe { libc::_exit(0) }
}

/// The signals that end a program or that it can take as a request.
const SIGNALS: [i32; 6] = [libc::SIGHUP, libc::SIGINT, libc::SIGQUIT, libc::SIGTERM, libc::SIGUSR1, libc::SIGUSR2];

/// The program, while it runs.
static PROGRAM: AtomicI32 = AtomicI32::new(0);
/// The signals that came before the program's id was known, a bit each.
static EARLY: AtomicU64 = AtomicU64::new(0);

/// Gives the program each signal that this process gets. One sent to the
/// group reaches the program twice; one sent to this process alone would not
/// reach it at all without this.
extern "C" fn forward(signal: i32) {
    match PROGRAM.load(Ordering::SeqCst) {
        0 => _ = EARLY.fetch_or(1 << signal, Ordering::SeqCst),
        program => {
            let errno = errno();
            // SAFETY: kill is safe in a signal handler, and errno is this thread's.
            unsafe {
                let kept = *errno;
                libc::kill(program, signal);
                *errno = kept;
            }
        }
    }
}

fn errno() -> *mut i32 {
    // SAFETY: both return this thread's errno.
    #[cfg(target_os = "linux")]
    return unsafe { libc::__errno_location() };
    #[cfg(not(target_os = "linux"))]
    unsafe {
        libc::__error()
    }
}

/// A signal that the caller has set to be ignored stays ignored, also in the
/// program.
fn catch_signals() {
    for signal in SIGNALS {
        // SAFETY: zero is a valid initial value, both actions are live, and
        // `forward` does only what a handler may.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            if libc::sigaction(signal, std::ptr::null(), &mut action) == 0 && action.sa_sigaction != libc::SIG_IGN {
                action.sa_sigaction = forward as extern "C" fn(i32) as libc::sighandler_t;
                action.sa_flags = libc::SA_RESTART;
                libc::sigaction(signal, &action, std::ptr::null_mut());
            }
        }
    }
}

fn forward_to(program: i32) {
    PROGRAM.store(program, Ordering::SeqCst);
    let early = EARLY.swap(0, Ordering::SeqCst);
    for signal in SIGNALS.into_iter().filter(|signal| early & 1 << signal != 0) {
        // SAFETY: the program is not waited for, so its id is its own.
        unsafe { libc::kill(program, signal) };
    }
}

/// Waits for `child`. Its id is not free for another process while a signal
/// can still be sent to it. From then on a signal ends this process.
fn wait(child: &mut std::process::Child) -> std::process::ExitStatus {
    // SAFETY: zero is a valid initial value, and info is writable.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    while unsafe { libc::waitid(libc::P_PID, child.id() as _, &mut info, libc::WEXITED | libc::WNOWAIT) } < 0 {
        if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            break;
        }
    }
    for signal in SIGNALS {
        // SAFETY: as in catch_signals.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            if libc::sigaction(signal, std::ptr::null(), &mut action) == 0 && action.sa_sigaction != libc::SIG_IGN {
                libc::signal(signal, libc::SIG_DFL);
            }
        }
    }
    PROGRAM.store(0, Ordering::SeqCst);
    // An error must not start the program a second time.
    child.wait().unwrap_or_else(|_| std::process::ExitStatus::from_raw(1 << 8))
}

/// Ends this process as `status` says, by the same signal and with no second
/// core file.
fn finish(status: std::process::ExitStatus) -> ! {
    if let Some(signal) = status.signal() {
        let none = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: the limit is live, and the other calls take integers.
        unsafe {
            libc::setrlimit(libc::RLIMIT_CORE, &none);
            libc::signal(signal, libc::SIG_DFL);
            libc::raise(signal);
        }
        std::process::exit(128 + signal);
    }
    std::process::exit(status.code().unwrap_or(1))
}
