//! The local socket the members' shims and the shell's commands reach
//! collab on: a Unix socket on Unix, at `Paths::sock`; a named pipe on
//! Windows, named from that path. Both read and write from two
//! threads at once, the stream cloned.

use std::io;
use std::path::Path;

pub mod desktop;
pub mod project;

#[cfg(windows)]
use interprocess::local_socket::prelude::*;
#[cfg(windows)]
pub use interprocess::local_socket::{Listener, Stream};
#[cfg(unix)]
pub use std::os::unix::net::{UnixListener as Listener, UnixStream as Stream};
#[cfg(windows)]
mod windows;

#[derive(Default)]
pub(crate) struct AcceptWake(Option<Stream>);

pub(crate) struct AcceptWait {
    #[cfg(unix)]
    stream: Stream,
}

/// Allocate the private wake endpoints before binding the public socket.
pub(crate) fn accept_pair() -> io::Result<(AcceptWait, AcceptWake)> {
    #[cfg(unix)]
    {
        let (stream, wake) = Stream::pair()?;
        Ok((AcceptWait { stream }, AcceptWake(Some(wake))))
    }
    #[cfg(windows)]
    Ok((AcceptWait {}, AcceptWake(None)))
}

impl AcceptWake {
    pub(crate) fn stop(&mut self, path: &Path, finished: impl Fn() -> bool) -> io::Result<()> {
        #[cfg(unix)]
        {
            let _ = (path, finished);
            self.clear();
        }
        #[cfg(windows)]
        if self.0.is_none() && !finished() {
            match wake_accept(path) {
                Ok(wake) => self.0 = Some(wake),
                Err(e) if !finished() => return Err(e),
                Err(_) => {}
            }
        }
        Ok(())
    }

    pub(crate) fn clear(&mut self) {
        self.0 = None;
    }
}

impl AcceptWait {
    pub(crate) fn next(&self, listener: &Listener) -> io::Result<Option<Stream>> {
        #[cfg(unix)]
        return accept(listener, &self.stream);
        #[cfg(windows)]
        listener.accept().map(Some)
    }
}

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
    return windows::connect(path, interprocess::ConnectWaitMode::Unbounded);
}

/// Connects without waiting for a listener whose queue is full.
pub(crate) fn connect_now(path: &Path) -> io::Result<Stream> {
    #[cfg(unix)]
    {
        let stream = try_connect_unix(path)?;
        stream.set_nonblocking(false)?;
        Ok(stream)
    }
    #[cfg(windows)]
    windows::connect(path, interprocess::ConnectWaitMode::Timeout(std::time::Duration::ZERO))
}

/// Detect a listener from an older Collab without waiting for a busy socket.
pub(crate) fn has_listener(path: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    let result = probe_unix(path);
    #[cfg(windows)]
    let result = windows::connect(path, interprocess::ConnectWaitMode::Timeout(std::time::Duration::ZERO)).map(drop);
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
    try_connect_unix(path).map(drop)
}

#[cfg(unix)]
fn try_connect_unix(path: &Path) -> io::Result<Stream> {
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
    Ok(Stream::from(fd))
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

/// The next connection. `wake` ends the wait.
pub fn next(listener: &Listener) -> io::Result<Stream> {
    #[cfg(unix)]
    return listener.accept().map(|(stream, _)| stream);
    #[cfg(windows)]
    listener.accept()
}

/// A connection that ends the wait of `next` at `path`. Keep it until then.
pub fn wake(path: &Path) -> io::Result<Stream> {
    #[cfg(unix)]
    return connect(path);
    #[cfg(windows)]
    wake_accept(path)
}

/// Interrupts a blocking accept. Do not wait indefinitely for a pipe instance.
#[cfg(windows)]
fn wake_accept(path: &Path) -> io::Result<Stream> {
    // Keep the client open until accept returns. If it closes first,
    // interprocess discards the dead connection and waits again.
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let woke = windows::connect(path, interprocess::ConnectWaitMode::Timeout(deadline.saturating_duration_since(Instant::now())));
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
    return windows::bind(path);
}

/// Bind the group listener and replace a refused Unix socket left by a crash.
pub(crate) fn bind_group(path: &Path, data: &Path, check: impl Fn() -> io::Result<()>, running: impl FnOnce() -> io::Error) -> io::Result<Listener> {
    check()?;
    // Sweep first so cancellation cannot leave our new socket behind.
    #[cfg(unix)]
    if let Some(dir) = path.parent()
        && dir != data
    {
        sweep(dir, path, &check)?;
    }
    #[cfg(windows)]
    let _ = data;
    check()?;
    let listener = match bind(path) {
        Err(_) if has_listener(path)? => return Err(running()),
        #[cfg(unix)]
        Err(e) if e.kind() == io::ErrorKind::AddrInUse && stale_socket(path) => {
            check()?;
            std::fs::remove_file(path)?;
            bind(path)?
        }
        r => r?,
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
    }
    Ok(listener)
}

pub(crate) fn remove_group_socket(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    if let Err(e) = std::fs::remove_file(path)
        && e.kind() != io::ErrorKind::NotFound
    {
        return Err(e);
    }
    #[cfg(windows)]
    let _ = path;
    Ok(())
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

/// The process that connected to this end of `s`, as the kernel says it: None
/// where collab cannot ask (other Unix) or the ask fails.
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
    #[cfg(windows)]
    {
        let Stream::NamedPipe(pipe) = s;
        pipe.inner().client_process_id().ok().filter(|&pid| pid > 0)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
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

/// The same for a write.
pub(crate) fn write_timeout(s: &Stream, t: Option<std::time::Duration>) -> io::Result<()> {
    #[cfg(unix)]
    return s.set_write_timeout(t);
    #[cfg(windows)]
    {
        let _ = (s, t);
        Ok(())
    }
}

#[cfg(all(test, windows))]
#[test]
fn a_wake_before_named_pipe_accept_stays_connected() {
    use std::{sync::mpsc, thread, time::Duration};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("socket");
    let (wait, mut wake) = accept_pair().unwrap();
    let listener = bind(&path).unwrap();

    // Start accept only after the wake returns. The old wake dropped its
    // client by then, so the blocking accept waited for another connection.
    wake.stop(&path, || false).unwrap();
    let (tx, rx) = mpsc::channel();
    let accept = thread::spawn(move || tx.send(wait.next(&listener).map(drop)).unwrap());
    rx.recv_timeout(Duration::from_secs(5)).expect("an early wake must still be there when accept starts").unwrap();
    accept.join().unwrap();
}

#[cfg(all(test, unix))]
#[test]
fn a_wake_before_unix_accept_needs_no_public_socket_file() {
    use std::{sync::mpsc, thread, time::Duration};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("socket");
    let (wait, mut wake) = accept_pair().unwrap();
    let listener = bind_group(&path, dir.path(), || Ok(()), || unreachable!()).unwrap();
    remove_group_socket(&path).unwrap();
    wake.stop(&path, || false).unwrap();
    let (tx, rx) = mpsc::channel();
    let accept = thread::spawn(move || tx.send(wait.next(&listener)).unwrap());
    assert!(rx.recv_timeout(Duration::from_secs(5)).unwrap().unwrap().is_none());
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

/// Removes the collab sockets in `dir` nobody answers on, but `own`.
#[cfg(unix)]
fn sweep(dir: &Path, own: &Path, check: impl Fn() -> io::Result<()>) -> io::Result<()> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Ok(()) };
    for e in entries.flatten() {
        check()?;
        let path = e.path();
        let name = e.file_name();
        let name = name.to_string_lossy();
        if path == own || !name.starts_with("collab-") || !name.ends_with(".sock") {
            continue;
        }
        if stale_socket(&path) {
            let _ = std::fs::remove_file(&path);
        }
    }
    Ok(())
}

// A socket's file: a named pipe leaves none behind.
#[cfg(all(test, unix))]
#[test]
fn a_dead_collab_socket_is_swept_a_live_one_and_the_rest_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let dead = dir.join("collab-1.sock");
    drop(Listener::bind(&dead).unwrap()); // its file stays, nobody answers
    let live = dir.join("collab-2.sock");
    let _keep = Listener::bind(&live).unwrap();
    let own = dir.join("collab-3.sock");
    drop(Listener::bind(&own).unwrap());
    let other = dir.join("other.sock");
    drop(Listener::bind(&other).unwrap());
    let regular = dir.join("collab-regular.sock");
    std::fs::write(&regular, "not a socket").unwrap();
    // another test's child, spawned before it execs, may hold the dead
    // one's listener a moment: it answers till then, as a live one does
    for _ in 0..100 {
        sweep(dir, &own, || Ok(())).unwrap();
        if !dead.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(!dead.exists() && live.exists() && own.exists() && other.exists() && regular.exists());
}
