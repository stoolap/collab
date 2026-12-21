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

#[cfg(windows)]
pub(crate) type AcceptWake = Stream;

#[cfg(unix)]
pub(crate) type ConnectionWake = Stream;
#[cfg(windows)]
pub(crate) type ConnectionWake = std::os::windows::io::OwnedHandle;

pub(crate) fn connection_wake(stream: &Stream) -> io::Result<ConnectionWake> {
    #[cfg(unix)]
    return stream.try_clone();
    #[cfg(windows)]
    {
        use std::os::windows::io::AsHandle;
        let Stream::NamedPipe(pipe) = stream;
        // A raw duplicate is not another interprocess writer to flush on drop.
        pipe.as_handle().try_clone_to_owned()
    }
}

/// End both reads and writes on an accepted connection during project close.
pub(crate) fn disconnect(wake: &ConnectionWake) -> io::Result<()> {
    #[cfg(unix)]
    return wake.shutdown(std::net::Shutdown::Both);
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{ERROR_NO_DATA, ERROR_PIPE_NOT_CONNECTED};
        use windows_sys::Win32::System::Pipes::DisconnectNamedPipe;
        // SAFETY: wake owns a duplicate of a live server-side pipe handle.
        if unsafe { DisconnectNamedPipe(wake.as_raw_handle()) } != 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error().map(|code| code as u32) {
            Some(ERROR_PIPE_NOT_CONNECTED | ERROR_NO_DATA) => Ok(()),
            _ => Err(error),
        }
    }
}

pub fn connect(path: &Path) -> io::Result<Stream> {
    #[cfg(unix)]
    return Stream::connect(path);
    #[cfg(windows)]
    return Stream::connect(pipe(path).to_ns_name::<GenericNamespaced>()?);
}

/// Detect a listener from an older Collab without waiting for a busy socket.
pub(crate) fn has_listener(path: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    let result = probe_unix(path);
    #[cfg(windows)]
    let result = interprocess::local_socket::ConnectOptions::new()
        .name(pipe(path).to_ns_name::<GenericNamespaced>()?)
        .wait_mode(interprocess::ConnectWaitMode::Timeout(std::time::Duration::ZERO))
        .connect_sync()
        .map(drop);
    match result {
        Ok(()) => Ok(true),
        Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => Ok(true),
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Only a refused connection proves a socket file is stale. A full
/// queue proves the opposite, and a missing path needs no unlink.
#[cfg(unix)]
pub(crate) fn stale_socket(path: &Path) -> bool {
    use std::os::unix::fs::FileTypeExt;
    path.symlink_metadata().is_ok_and(|m| m.file_type().is_socket()) && probe_unix(path).is_err_and(|e| e.kind() == io::ErrorKind::ConnectionRefused)
}

#[cfg(unix)]
fn probe_unix(path: &Path) -> io::Result<()> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    let path = path.as_os_str().as_encoded_bytes();
    // SAFETY: zero is a valid initial value for every sockaddr_un field.
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if path.len() >= addr.sun_path.len() || path.contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid Collab socket path"));
    }
    addr.sun_family = libc::AF_UNIX as _;
    for (slot, &byte) in addr.sun_path.iter_mut().zip(path) {
        *slot = byte as _;
    }
    let len = (std::mem::offset_of!(libc::sockaddr_un, sun_path) + path.len() + 1) as libc::socklen_t;
    #[cfg(target_os = "macos")]
    {
        addr.sun_len = len as _;
    }
    // SAFETY: socket returns a new descriptor; OwnedFd closes it on every exit.
    let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: these calls use the owned descriptor and the initialized address.
    unsafe {
        if libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) < 0 || libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) < 0 {
            return Err(io::Error::last_os_error());
        }
        if libc::connect(fd.as_raw_fd(), (&raw const addr).cast(), len) < 0 {
            let error = io::Error::last_os_error();
            return if error.raw_os_error() == Some(libc::EINPROGRESS) { Err(io::ErrorKind::WouldBlock.into()) } else { Err(error) };
        }
    }
    Ok(())
}

/// Wait for a new connection or the owning server's private wake socket.
#[cfg(unix)]
pub(crate) fn accept(listener: &Listener, wake: &Stream) -> io::Result<Option<Stream>> {
    use std::os::fd::AsRawFd;
    let mut fds =
        [libc::pollfd { fd: listener.as_raw_fd(), events: libc::POLLIN, revents: 0 }, libc::pollfd { fd: wake.as_raw_fd(), events: libc::POLLIN, revents: 0 }];
    loop {
        // SAFETY: both descriptors live across poll, and fds has two entries.
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, -1) } < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if fds[1].revents != 0 {
            return Ok(None);
        }
        match listener.accept() {
            Ok((stream, _)) => {
                // BSD accepts may inherit O_NONBLOCK. Only the listener polls.
                #[cfg(not(target_os = "linux"))]
                stream.set_nonblocking(false)?;
                return Ok(Some(stream));
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {}
            Err(e) => return Err(e),
        }
    }
}

/// Interrupts a blocking accept. Do not wait indefinitely for a pipe instance.
#[cfg(windows)]
pub(crate) fn wake_accept(path: &Path) -> io::Result<AcceptWake> {
    // Keep the client open until accept returns. If it closes first,
    // interprocess discards the dead connection and waits again.
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let woke = interprocess::local_socket::ConnectOptions::new()
            .name(pipe(path).to_ns_name::<GenericNamespaced>()?)
            .wait_mode(interprocess::ConnectWaitMode::Timeout(deadline.saturating_duration_since(Instant::now())))
            .connect_sync();
        match woke {
            // After an accept, a connect can beat creation of the next instance.
            Err(e) if e.kind() == io::ErrorKind::NotFound && Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            woke => return woke,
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

#[cfg(all(test, windows))]
#[test]
fn disconnect_ends_a_named_pipe_read_before_or_during_the_wait() {
    use std::io::{Read, Write};
    use std::{sync::mpsc, thread, time::Duration};

    for disconnect_first in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("socket");
        let listener = bind(&path).unwrap();
        let mut client = connect(&path).unwrap();
        let mut server = listener.accept().unwrap();
        let wake = connection_wake(&server).unwrap();
        let (started, pending) = mpsc::channel();
        let (finished, result) = mpsc::channel();
        if disconnect_first {
            disconnect(&wake).unwrap();
        } else {
            client.write_all(b"x").unwrap();
            server.read_exact(&mut [0]).unwrap();
        }
        let worker = thread::spawn(move || {
            started.send(()).unwrap();
            finished.send(server.read_exact(&mut [0])).unwrap();
        });
        pending.recv_timeout(Duration::from_secs(5)).unwrap();
        if !disconnect_first {
            assert!(matches!(result.recv_timeout(Duration::from_millis(50)), Err(mpsc::RecvTimeoutError::Timeout)));
            disconnect(&wake).unwrap();
        }
        assert!(result.recv_timeout(Duration::from_secs(5)).unwrap().is_err());
        worker.join().unwrap();
    }
}
