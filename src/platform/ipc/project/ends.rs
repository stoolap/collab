//! The ends of the pipe: the project's standard input and output.

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, IsTerminal};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, PoisonError};

#[cfg(unix)]
use std::os::unix::net::{UnixStream as Input, UnixStream as Output};
#[cfg(windows)]
use std::process::{ChildStdin as Output, ChildStdout as Input};

/// One start at a time. Between the two steps that make an end private,
/// another start would give its project a copy of it.
static STARTING: Mutex<()> = Mutex::new(());

pub fn supervise_worker() -> io::Result<()> {
    #[cfg(unix)]
    {
        let mut worker = Command::new(crate::platform::paths::exe()?);
        worker.arg(super::WORKER_ARG).arg(std::process::id().to_string());
        relay(&mut worker)?;
        let status = crate::platform::proc::project::supervise(&mut worker, &mut io::stdin().lock())?;
        if !status.success() {
            return Err(io::Error::other(format!("Project worker ended with {status}")));
        }
        Ok(())
    }
    #[cfg(windows)]
    Err(io::Error::new(io::ErrorKind::Unsupported, "A Windows project uses a job instead of a supervisor process"))
}

pub fn claim_worker(args: &[OsString]) -> io::Result<(File, File)> {
    let no_desktop = || io::Error::other("Open this project from Collab Desktop");
    if io::stdin().is_terminal() || io::stdout().is_terminal() {
        return Err(no_desktop());
    }
    #[cfg(unix)]
    {
        let pid = match args {
            [pid] => pid.to_str().and_then(|pid| pid.parse().ok()),
            _ => None,
        };
        crate::platform::proc::project::watch_supervisor(pid.ok_or_else(no_desktop)?)?;
    }
    #[cfg(windows)]
    if !args.is_empty() {
        return Err(no_desktop());
    }
    claim()
}

/// Give `command` one end of a new pipe and start it with `spawn`. On Unix
/// its standard input stays the caller's: the supervisor reads its owner there.
pub fn start(command: &mut Command, spawn: impl FnOnce(&mut Command) -> io::Result<Child>) -> io::Result<(Child, Input, Output)> {
    let _starting = STARTING.lock().unwrap_or_else(PoisonError::into_inner);
    #[cfg(unix)]
    {
        let (ours, theirs) = Output::pair()?;
        let input = ours.try_clone()?;
        command.stdout(std::os::fd::OwnedFd::from(theirs));
        let child = spawn(command);
        // The command keeps its end open until it gets another one.
        command.stdout(Stdio::null());
        Ok((child?, input, ours))
    }
    #[cfg(windows)]
    {
        let mut child = spawn(command.stdin(Stdio::piped()).stdout(Stdio::piped()))?;
        let (Some(output), Some(input)) = (child.stdin.take(), child.stdout.take()) else { unreachable!("both ends are piped") };
        Ok((child, input, output))
    }
}

/// Take the pipe from this project's standard input and output. Call it
/// before anything prints or starts a process: later output goes nowhere,
/// and the processes this one starts get no copy.
pub fn claim() -> io::Result<(File, File)> {
    #[cfg(unix)]
    {
        use std::os::fd::AsFd;
        let input = io::stdin().as_fd().try_clone_to_owned()?;
        let output = io::stdout().as_fd().try_clone_to_owned()?;
        silence(&[0, 1])?;
        Ok((input.into(), output.into()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::{AsHandle, AsRawHandle, IntoRawHandle};
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Console::{STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle};

        let (stdin, stdout) = (io::stdin(), io::stdout());
        let input = stdin.as_handle().try_clone_to_owned()?;
        let output = stdout.as_handle().try_clone_to_owned()?;
        // The given handles are inheritable, so a new standard handle is not enough: close them.
        for (which, given) in [(STD_INPUT_HANDLE, stdin.as_raw_handle()), (STD_OUTPUT_HANDLE, stdout.as_raw_handle())] {
            let empty = File::options().read(true).write(true).open("NUL")?;
            // SAFETY: `empty` is live and stays open as this process's standard handle.
            if unsafe { SetStdHandle(which, empty.as_raw_handle()) } == 0 {
                return Err(io::Error::last_os_error());
            }
            let _ = empty.into_raw_handle();
            // SAFETY: this process owns its given handle, and nothing refers to it now.
            unsafe { CloseHandle(given) };
        }
        Ok((input.into(), output.into()))
    }
}

/// Give the supervisor's end to its worker as standard input and output.
/// The supervisor's own output goes nowhere after it.
#[cfg(unix)]
pub fn relay(worker: &mut Command) -> io::Result<()> {
    use std::os::fd::AsFd;
    let end = io::stdout().as_fd().try_clone_to_owned()?;
    worker.stdin(end.try_clone()?).stdout(end);
    silence(&[1])
}

#[cfg(unix)]
fn silence(fds: &[i32]) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let empty = File::options().read(true).write(true).open("/dev/null")?;
    for &fd in fds {
        // SAFETY: both descriptors are open, and `fd` is a standard one that std never closes.
        if unsafe { libc::dup2(empty.as_raw_fd(), fd) } < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
