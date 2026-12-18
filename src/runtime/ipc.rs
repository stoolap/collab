//! The local socket the members' shims and the shell's commands reach
//! collab on: a Unix socket on Unix, at `Paths::sock`; a named pipe on
//! Windows, named from that path. Both read and write from two
//! threads at once, the stream cloned.

use std::io;
use std::path::Path;

#[cfg(windows)]
use interprocess::local_socket::{GenericNamespaced, ListenerOptions, ToNsName, prelude::*};
#[cfg(windows)]
pub use interprocess::local_socket::{Listener, Stream};
#[cfg(unix)]
pub use std::os::unix::net::{UnixListener as Listener, UnixStream as Stream};

#[cfg(unix)]
pub(crate) type AcceptWake = ();
#[cfg(windows)]
pub(crate) type AcceptWake = Stream;

pub fn connect(path: &Path) -> io::Result<Stream> {
    #[cfg(unix)]
    return Stream::connect(path);
    #[cfg(windows)]
    return Stream::connect(pipe(path).to_ns_name::<GenericNamespaced>()?);
}

/// Interrupts a blocking accept. Do not wait indefinitely for a pipe instance.
pub(crate) fn wake_accept(path: &Path) -> io::Result<AcceptWake> {
    #[cfg(unix)]
    return connect(path).map(drop);
    // Keep the client open until accept returns. If it closes first,
    // interprocess discards the dead connection and waits again.
    #[cfg(windows)]
    {
        use std::time::{Duration, Instant};
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            let woke = interprocess::local_socket::ConnectOptions::new()
                .name(pipe(path).to_ns_name::<GenericNamespaced>()?)
                .wait_mode(interprocess::ConnectWaitMode::Timeout(Duration::from_secs(1)))
                .connect_sync();
            match woke {
                // After an accept, a connect can beat creation of the next instance.
                Err(e) if e.kind() == io::ErrorKind::NotFound && Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
                woke => return woke,
            }
        }
    }
}

/// Listens at `path`; on Unix an `AddrInUse` error when its file is there.
pub fn bind(path: &Path) -> io::Result<Listener> {
    #[cfg(unix)]
    return Listener::bind(path);
    #[cfg(windows)]
    return ListenerOptions::new().name(pipe(path).to_ns_name::<GenericNamespaced>()?).create_sync();
}

/// Says the writing is over, so the other end reads to its end. A named
/// pipe has no half close: its reader goes by what it was told it reads.
pub fn shutdown_write(s: &Stream) -> io::Result<()> {
    #[cfg(unix)]
    return s.shutdown(std::net::Shutdown::Write);
    #[cfg(windows)]
    return io::Write::flush(&mut &*s);
}

/// A second handle on `s`: one reads while the other writes.
pub fn clone(s: &Stream) -> io::Result<Stream> {
    #[cfg(windows)]
    use interprocess::TryClone;
    s.try_clone()
}

/// The process at the other end of `s`, as the kernel says it: None where
/// collab cannot ask (Windows, other Unix) or the ask fails.
pub fn peer_pid(s: &Stream) -> Option<u32> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: cred and len are writable and len is cred's size.
        let ok = unsafe { libc::getsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut cred).cast(), &mut len) } == 0;
        (ok && cred.pid > 0).then_some(cred.pid as u32)
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        let mut pid: libc::pid_t = 0;
        let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
        // SAFETY: pid and len are writable and len is pid's size.
        let ok = unsafe { libc::getsockopt(s.as_raw_fd(), libc::SOL_LOCAL, libc::LOCAL_PEERPID, (&raw mut pid).cast(), &mut len) } == 0;
        (ok && pid > 0).then_some(pid as u32)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = s;
        None
    }
}

/// How long a read on `s` waits; None, for ever. A named pipe has no
/// timeout: on Windows a read waits for ever.
pub fn read_timeout(s: &Stream, t: Option<std::time::Duration>) -> io::Result<()> {
    #[cfg(unix)]
    return s.set_read_timeout(t);
    #[cfg(windows)]
    {
        let _ = (s, t);
        Ok(())
    }
}

/// A named pipe's name for socket `path`: the path, its separators and
/// drive's colon made dashes, as a pipe's name holds no backslash.
#[cfg(windows)]
fn pipe(path: &Path) -> String {
    format!("collab-{}", path.to_string_lossy().replace(['\\', '/', ':'], "-"))
}

#[cfg(all(test, windows))]
#[test]
fn a_wake_before_named_pipe_accept_stays_connected() {
    use std::{sync::mpsc, thread, time::Duration};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("socket");
    let listener = bind(&path).unwrap();

    // Start accept only after the wake returns. The old wake dropped its
    // client by then, so the blocking accept waited for another connection.
    let _wake = wake_accept(&path).unwrap();
    let (tx, rx) = mpsc::channel();
    let accept = thread::spawn(move || tx.send(listener.accept().map(drop)).unwrap());
    rx.recv_timeout(Duration::from_secs(5)).expect("an early wake must still be there when accept starts").unwrap();
    accept.join().unwrap();
}
