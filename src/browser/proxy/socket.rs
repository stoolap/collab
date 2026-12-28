//! The proxy's sockets. A read or write returns `WouldBlock` or `TimedOut`
//! after `POLL` at the latest, so that its caller sees a stop.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::time::Duration;

#[cfg(unix)]
use libc::{POLLIN, poll as system_poll, pollfd as Entry};
#[cfg(windows)]
use windows_sys::Win32::Networking::WinSock::{POLLIN, POLLOUT, WSAPOLLFD as Entry, WSAPoll as system_poll};

pub(super) const POLL: Duration = Duration::from_millis(25);

pub(super) struct Socket(TcpStream);

impl Socket {
    pub(super) fn new(stream: TcpStream) -> io::Result<Self> {
        // An accepted socket has its listener's mode on macOS and Windows.
        // Windows leaves a socket undefined after a timed-out send, so
        // there `wait` runs before each call in place of a time limit.
        stream.set_nonblocking(cfg!(windows))?;
        #[cfg(unix)]
        {
            stream.set_read_timeout(Some(POLL))?;
            stream.set_write_timeout(Some(POLL))?;
        }
        stream.set_nodelay(true)?;
        Ok(Self(stream))
    }

    pub(super) fn try_clone(&self) -> io::Result<Self> {
        self.0.try_clone().map(Self)
    }

    pub(super) fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        self.0.shutdown(how)
    }

    #[cfg(windows)]
    fn wait(&self, events: i16) -> io::Result<()> {
        if poll(&mut [entry(&self.0, events)], POLL)? { Ok(()) } else { Err(io::ErrorKind::WouldBlock.into()) }
    }

    /// Whether the other side has closed its connection.
    #[cfg(target_os = "linux")]
    pub(super) fn read_ended(&self) -> bool {
        let mut state = [entry(&self.0, libc::POLLRDHUP)];
        poll(&mut state, Duration::ZERO).is_ok_and(|ready| ready) && state[0].revents & (libc::POLLRDHUP | libc::POLLHUP | libc::POLLERR) != 0
    }

    /// Whether the other side has closed its connection and sent nothing that waits.
    #[cfg(not(target_os = "linux"))]
    pub(super) fn read_ended(&self) -> bool {
        poll(&mut [entry(&self.0, POLLIN)], Duration::ZERO).is_ok_and(|ready| ready)
            && match self.0.peek(&mut [0]) {
                Ok(n) => n == 0,
                Err(e) => !super::retry(&e),
            }
    }
}

impl Read for Socket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        #[cfg(windows)]
        self.wait(POLLIN)?;
        self.0.read(buf)
    }
}

impl Write for Socket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        #[cfg(windows)]
        self.wait(POLLOUT)?;
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// Which listeners have a connection, after `POLL` at the latest.
pub(super) fn waiting<const N: usize>(listeners: [&TcpListener; N]) -> [bool; N] {
    let mut entries = listeners.map(|listener| entry(listener, POLLIN));
    match poll(&mut entries, POLL) {
        Ok(true) => entries.map(|entry| entry.revents & POLLIN != 0),
        _ => [false; N],
    }
}

#[cfg(unix)]
fn entry(socket: &impl std::os::fd::AsRawFd, events: i16) -> Entry {
    Entry { fd: socket.as_raw_fd(), events, revents: 0 }
}

#[cfg(windows)]
fn entry(socket: &impl std::os::windows::io::AsRawSocket, events: i16) -> Entry {
    Entry { fd: socket.as_raw_socket() as _, events, revents: 0 }
}

/// Whether an entry is ready before `limit`. Its callers keep the sockets open.
fn poll(entries: &mut [Entry], limit: Duration) -> io::Result<bool> {
    // SAFETY: the system reads and writes only the live entries of this slice.
    match unsafe { system_poll(entries.as_mut_ptr(), entries.len() as _, limit.as_millis() as _) } {
        n if n < 0 => Err(io::Error::last_os_error()),
        n => Ok(n > 0),
    }
}
