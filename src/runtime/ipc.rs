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

pub fn connect(path: &Path) -> io::Result<Stream> {
    #[cfg(unix)]
    return Stream::connect(path);
    #[cfg(windows)]
    return Stream::connect(pipe(path).to_ns_name::<GenericNamespaced>()?);
}

/// Interrupts a blocking accept. Do not wait indefinitely for a pipe instance.
pub(crate) fn wake_accept(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return connect(path).map(drop);
    // Just after an accept, the pipe has no instance until the listener
    // makes the next one: a connect then finds no pipe. Try again for 1 s.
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
                Err(e) if e.kind() == io::ErrorKind::NotFound && Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
                woke => return woke.map(drop),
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
