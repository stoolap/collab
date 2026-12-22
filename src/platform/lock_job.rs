//! The trusted lock CLI reports its wait on a socket the command never inherits.

use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The lock a job's command takes, and whether it waits for it now.
#[derive(Clone)]
pub(crate) struct LockWait {
    pub(crate) name: String,
    wait: Arc<Mutex<Wait>>,
}

impl LockWait {
    pub(crate) fn new(name: &str, wait: Arc<Mutex<Wait>>) -> Self {
        Self { name: name.to_owned(), wait }
    }

    pub(crate) fn waiting(&self) -> bool {
        self.wait.lock().unwrap_or_else(PoisonError::into_inner).waiting()
    }

    #[cfg(test)]
    pub(crate) fn test(name: &str, waits: bool) -> Self {
        Self::new(name, Arc::new(Mutex::new(Wait { since: waits.then(Instant::now), ..Wait::default() })))
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
const JOB_LOCK_FD: &str = "COLLAB_JOB_LOCK_FD";

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) struct Notice(Option<std::os::unix::net::UnixStream>);

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Notice {
    pub(crate) fn open() -> Self {
        use std::os::fd::BorrowedFd;
        use std::os::unix::net::UnixStream;

        Self(std::env::var(JOB_LOCK_FD).ok().and_then(|fd| fd.parse::<i32>().ok()).filter(|fd| *fd > 2).and_then(|fd| {
            crate::platform::proc::cloexec(fd, true).ok()?;
            // SAFETY: fcntl checked that fd is open. Borrow it only for dup;
            // the original descriptor closes on exec.
            let fd = unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned().ok()?;
            Some(UnixStream::from(fd))
        }))
    }

    pub(crate) fn waiting(&mut self) {
        use std::io::Write;
        if let Some(socket) = &mut self.0 {
            let _ = socket.write_all(b"W");
        }
    }

    pub(crate) fn ready(self, command: &mut Command) {
        use std::io::Write;
        if let Some(mut socket) = self.0 {
            let _ = socket.write_all(b"R");
        }
        command.env_remove(JOB_LOCK_FD);
    }
}

#[derive(Default)]
pub(crate) struct Wait {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    reader: Option<std::os::unix::net::UnixStream>,
    since: Option<Instant>,
    ready: Option<(Instant, Duration)>,
}

impl Wait {
    pub(crate) fn waiting(&self) -> bool {
        self.since.is_some()
    }

    pub(crate) fn times_at(&self, at: Instant) -> Option<(Duration, Duration)> {
        self.ready.map(|(ready, waited)| (waited, at - ready))
    }

    pub(crate) fn launch(argv: &[String], dir: &Path, path: &str, env: impl FnOnce(&mut Command)) -> Option<(Command, Self)> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
            let found = std::env::split_paths(path).map(|base| dir.join(base).join("collab")).find(|p| {
                use std::os::unix::fs::PermissionsExt;
                p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            })?;
            if found.canonicalize().ok()? != exe {
                return None;
            }
            let mut cmd = Command::new(exe);
            cmd.args(argv);
            env(&mut cmd);
            let state = Self::attach(&mut cmd).ok()?;
            Some((cmd, state))
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = (argv, dir, path, env);
            None
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn attach(cmd: &mut Command) -> std::io::Result<Self> {
        use std::os::fd::AsRawFd;
        use std::os::unix::net::UnixStream;
        use std::os::unix::process::CommandExt;

        let (reader, writer) = UnixStream::pair()?;
        reader.set_nonblocking(true)?;
        cmd.env(JOB_LOCK_FD, writer.as_raw_fd().to_string());
        // SAFETY: only fcntl runs after fork. The closure owns the socket
        // until spawn has copied it; only the child clears close-on-exec.
        unsafe { cmd.pre_exec(move || crate::platform::proc::cloexec(writer.as_raw_fd(), false)) };
        Ok(Self { reader: Some(reader), ..Self::default() })
    }

    pub(crate) fn sample(&mut self, now: Instant) -> (bool, Option<(Instant, Duration)>) {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(reader) = &mut self.reader {
            use std::io::{ErrorKind, Read};
            let mut events = [0; 2];
            // Two events at most. An absent or closed channel leaves the
            // ordinary timer active; logs are never a source of events.
            match reader.read(&mut events) {
                Ok(count) => {
                    for event in &events[..count] {
                        match event {
                            b'W' => {
                                self.since.get_or_insert(now);
                            }
                            b'R' => {
                                self.ready = Some((now, self.since.take().map_or(Duration::ZERO, |since| now - since)));
                            }
                            _ => {}
                        }
                    }
                    if count == 0 || events[..count].contains(&b'R') {
                        self.reader = None;
                        self.since = None;
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
                Err(_) => {
                    self.reader = None;
                    self.since = None;
                }
            }
        }
        let _ = now;
        (self.waiting(), self.ready)
    }
}
