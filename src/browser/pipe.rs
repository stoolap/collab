//! The byte streams under Chromium's DevTools pipe. A wait on either end
//! answers to a stop and to the call's time limit.

#[cfg(unix)]
pub(super) use unix::Pipe;
#[cfg(windows)]
pub(super) use windows::Pipe;

/// Chromium reads fd 3 and writes fd 4.
#[cfg(unix)]
mod unix {
    use std::io::{self, BufRead, BufReader, PipeReader, PipeWriter, Write};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command};
    use std::time::Instant;

    use crate::browser::cdp::Wait;

    pub(in crate::browser) struct Pipe {
        from_chrome: BufReader<PipeReader>,
        to_chrome: PipeWriter,
    }

    impl Pipe {
        pub(in crate::browser) fn new(from_chrome: PipeReader, to_chrome: PipeWriter) -> io::Result<Self> {
            for fd in [from_chrome.as_raw_fd(), to_chrome.as_raw_fd()] {
                // SAFETY: both descriptors belong to the parent ends of new pipes.
                if unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(Self { from_chrome: BufReader::new(from_chrome), to_chrome })
        }

        pub(in crate::browser) fn spawn(mut cmd: Command) -> io::Result<(Self, Child)> {
            let (chrome_in, to_chrome) = io::pipe()?;
            let (from_chrome, chrome_out) = io::pipe()?;
            let pipe = Self::new(from_chrome, to_chrome)?;
            // Sources above 4 prevent a dup2 from overwriting the other source,
            // even when the process had an unused descriptor 3 or 4.
            let (input, output) = (above_target(chrome_in.as_raw_fd())?, above_target(chrome_out.as_raw_fd())?);
            // SAFETY: this only duplicates the inherited pipe ends, sets the
            // child's core limit and reads errno. The sources close on exec. dup2 clears that flag on the targets.
            unsafe {
                cmd.pre_exec(move || {
                    if libc::dup2(input.as_raw_fd(), 3) < 0 || libc::dup2(output.as_raw_fd(), 4) < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    #[cfg(target_os = "linux")]
                    no_core_dump()?;
                    Ok(())
                });
            }
            let child = crate::platform::proc::spawn_group(&mut cmd)?;
            Ok((pipe, child))
        }

        /// Writes all of `wire`. An error says whether a byte left.
        pub(in crate::browser) fn write(&mut self, wire: &[u8], wait: Wait<'_>) -> Result<(), (io::Error, bool)> {
            let mut remaining = wire;
            while !remaining.is_empty() {
                let failed = |why| (why, remaining.len() < wire.len());
                ready(wait, self.to_chrome.as_raw_fd(), libc::POLLOUT).map_err(failed)?;
                match self.to_chrome.write(remaining) {
                    Ok(0) => return Err(failed(io::ErrorKind::WriteZero.into())),
                    Ok(n) => remaining = &remaining[n..],
                    Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {}
                    Err(e) => return Err(failed(e)),
                }
            }
            Ok(())
        }

        /// The bytes that `consume` has not taken. They are empty at the end.
        /// Without `block`, `WouldBlock` says that none has come yet.
        pub(in crate::browser) fn fill(&mut self, wait: Wait<'_>, block: bool) -> io::Result<&[u8]> {
            while self.from_chrome.buffer().is_empty() {
                if block {
                    ready(wait, self.from_chrome.get_ref().as_raw_fd(), libc::POLLIN)?;
                }
                match self.from_chrome.fill_buf() {
                    Ok([]) => return Ok(&[]),
                    Ok(_) => break,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted || block && e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(e),
                }
            }
            Ok(self.from_chrome.buffer())
        }

        pub(in crate::browser) fn consume(&mut self, n: usize) {
            self.from_chrome.consume(n);
        }
    }

    /// Chromium and its page processes write no core. A core can hold the
    /// memory of a page, and Chromium reports a crash only when the core is
    /// written: with Ubuntu's crash reporter, that took 15 s in a slow VM.
    #[cfg(target_os = "linux")]
    fn no_core_dump() -> io::Result<()> {
        let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: `limit` is a valid place for the result.
        if unsafe { libc::getrlimit(libc::RLIMIT_CORE, &mut limit) } < 0 {
            return Err(io::Error::last_os_error());
        }
        // The kernel ignores a limit of 0 when `core_pattern` is a pipe. A limit
        // of 1 stops the dump to a pipe and to a file. A process cannot go above
        // its hard limit: with a hard limit of 0, only the dump to a file stops.
        limit.rlim_cur = limit.rlim_max.min(1);
        // SAFETY: `limit` is a valid rlimit for the call.
        if unsafe { libc::setrlimit(libc::RLIMIT_CORE, &limit) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn ready(wait: Wait<'_>, fd: RawFd, events: libc::c_short) -> io::Result<()> {
        loop {
            wait.check()?;
            let mut poll = libc::pollfd { fd, events, revents: 0 };
            let ms = wait.until.saturating_duration_since(Instant::now()).as_millis().clamp(1, 10) as i32;
            // SAFETY: poll points to one initialized descriptor entry.
            match unsafe { libc::poll(&mut poll, 1, ms) } {
                n if n > 0 => return wait.check(),
                0 => {}
                _ => {
                    let error = io::Error::last_os_error();
                    if error.kind() != io::ErrorKind::Interrupted {
                        return Err(error);
                    }
                }
            }
        }
    }

    fn above_target(fd: RawFd) -> io::Result<OwnedFd> {
        // SAFETY: fcntl duplicates a live descriptor, or returns -1.
        let fd = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 5) };
        if fd < 0 {
            Err(io::Error::last_os_error())
        } else {
            // SAFETY: the duplicate has no other owner.
            Ok(unsafe { OwnedFd::from_raw_fd(fd) })
        }
    }
}

/// Chromium takes two inherited handles by number. An anonymous pipe has no
/// wait with a time limit on Windows, so a thread blocks on each end.
#[cfg(windows)]
mod windows {
    use std::io::{self, PipeReader, PipeWriter, Read, Write};
    use std::os::windows::io::{AsRawHandle, RawHandle};
    use std::process::{Child, Command};
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
    use std::thread;
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};

    use crate::browser::cdp::Wait;

    const CHUNK: usize = 8 * 1024;
    /// Chunks that wait for a reader. A full queue blocks Chromium, not collab.
    const CHUNKS: usize = 64;

    /// The threads end when Chromium closes its ends. Nothing joins them:
    /// a process that inherited an end by accident could hold them.
    pub(in crate::browser) struct Pipe {
        chunks: Receiver<io::Result<Vec<u8>>>,
        chunk: Vec<u8>,
        taken: usize,
        jobs: Sender<Vec<u8>>,
        written: Receiver<io::Result<()>>,
    }

    impl Pipe {
        pub(in crate::browser) fn new(mut from_chrome: PipeReader, mut to_chrome: PipeWriter) -> io::Result<Self> {
            let (chunk, chunks) = mpsc::sync_channel(CHUNKS);
            thread::Builder::new().name("browser-read".into()).spawn(move || {
                let mut buffer = [0; CHUNK];
                loop {
                    let read = match from_chrome.read(&mut buffer) {
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        read => read.map(|n| buffer[..n].to_vec()),
                    };
                    let last = read.as_ref().map_or(true, Vec::is_empty);
                    if chunk.send(read).is_err() || last {
                        return;
                    }
                }
            })?;
            let (jobs, todo) = mpsc::channel::<Vec<u8>>();
            let (done, written) = mpsc::channel();
            thread::Builder::new().name("browser-write".into()).spawn(move || {
                for wire in todo {
                    let result = to_chrome.write_all(&wire);
                    let failed = result.is_err();
                    if done.send(result).is_err() || failed {
                        return;
                    }
                }
            })?;
            Ok(Self { chunks, chunk: Vec::new(), taken: 0, jobs, written })
        }

        pub(in crate::browser) fn spawn(mut cmd: Command) -> io::Result<(Self, Child)> {
            let (chrome_in, to_chrome) = io::pipe()?;
            let (from_chrome, chrome_out) = io::pipe()?;
            let pipe = Self::new(from_chrome, to_chrome)?;
            let ends = [chrome_in.as_raw_handle(), chrome_out.as_raw_handle()];
            // Windows keeps only the low 32 bits of a handle significant.
            cmd.arg(format!("--remote-debugging-io-pipes={},{}", ends[0] as usize as u32, ends[1] as usize as u32));
            for end in ends {
                inherit(end)?;
            }
            // Another process that collab starts before these ends close
            // also inherits them. The job, not this pipe, ends Chromium.
            let child = crate::platform::proc::spawn_hidden(&mut cmd)?;
            Ok((pipe, child))
        }

        /// Writes all of `wire`. An error says whether a byte may have left.
        pub(in crate::browser) fn write(&mut self, wire: &[u8], wait: Wait<'_>) -> Result<(), (io::Error, bool)> {
            wait.check().map_err(|why| (why, false))?;
            self.jobs.send(wire.to_vec()).map_err(|_| (io::ErrorKind::BrokenPipe.into(), false))?;
            next(&self.written, wait).and_then(|written| written.unwrap_or_else(|| Err(io::ErrorKind::BrokenPipe.into()))).map_err(|why| (why, true))
        }

        /// The bytes that `consume` has not taken. They are empty at the end.
        /// Without `block`, `WouldBlock` says that none has come yet.
        pub(in crate::browser) fn fill(&mut self, wait: Wait<'_>, block: bool) -> io::Result<&[u8]> {
            if self.taken == self.chunk.len() {
                self.taken = 0;
                self.chunk.clear();
                let next = if block {
                    next(&self.chunks, wait)?
                } else {
                    match self.chunks.try_recv() {
                        Ok(chunk) => Some(chunk),
                        Err(TryRecvError::Empty) => return Err(io::ErrorKind::WouldBlock.into()),
                        Err(TryRecvError::Disconnected) => None,
                    }
                };
                match next {
                    // Windows reports a closed writer as an error, not as an end.
                    Some(Err(e)) if e.kind() != io::ErrorKind::BrokenPipe => return Err(e),
                    Some(Ok(chunk)) => self.chunk = chunk,
                    _ => {}
                }
            }
            Ok(&self.chunk[self.taken..])
        }

        pub(in crate::browser) fn consume(&mut self, n: usize) {
            self.taken += n;
        }
    }

    /// The next item, or none after the thread has ended.
    fn next<T>(items: &Receiver<T>, wait: Wait<'_>) -> io::Result<Option<T>> {
        loop {
            wait.check()?;
            match items.recv_timeout(Duration::from_millis(10)) {
                Ok(item) => return Ok(Some(item)),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(None),
            }
        }
    }

    fn inherit(end: RawHandle) -> io::Result<()> {
        // SAFETY: the pipe end stays open during the call.
        if unsafe { SetHandleInformation(end.cast(), HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}
