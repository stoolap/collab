//! The single desktop app's private endpoint, independent of project data.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use super::{AcceptWait, AcceptWake};

#[cfg(windows)]
#[path = "desktop_windows.rs"]
mod os;
#[cfg(unix)]
#[path = "desktop_unix.rs"]
mod os;

pub use os::endpoint;

pub struct Owner {
    path: PathBuf,
    listening: bool,
    _lock: os::Lock,
}

impl Owner {
    /// None if another app owns the endpoint. Do not remove its socket.
    pub fn acquire(path: &Path) -> io::Result<Option<Self>> {
        Ok(os::lock(path)?.map(|lock| Self { path: path.to_owned(), listening: false, _lock: lock }))
    }

    /// Bind only after taking ownership. The owner must outlive the listener.
    pub fn listen(&mut self) -> io::Result<(Listener, StopListener)> {
        if self.listening {
            return Err(io::ErrorKind::AddrInUse.into());
        }
        let (wait, wake) = super::accept_pair()?;
        let listener = os::listen(&self.path)?;
        self.listening = true;
        Ok((Listener { listener, wait }, StopListener { path: self.path.clone(), wake }))
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        if self.listening {
            let _ = super::remove_group_socket(&self.path);
        }
    }
}

pub struct Listener {
    listener: super::Listener,
    wait: AcceptWait,
}

impl Listener {
    /// The listener sleeps without polling until a client or the stop signal arrives.
    pub fn accept(&self) -> io::Result<Option<Stream>> {
        let stream = self.wait.next(&self.listener)?;
        if let Some(stream) = &stream {
            os::nonblocking(stream)?;
        }
        Ok(stream.map(Stream))
    }
}

pub struct StopListener {
    path: PathBuf,
    wake: AcceptWake,
}

impl StopListener {
    pub fn wake(&mut self, finished: impl Fn() -> bool) -> io::Result<()> {
        self.wake.stop(&self.path, finished)
    }
}

pub fn connect(path: &Path) -> io::Result<Stream> {
    os::connect(path).map(Stream)
}

pub struct Stream(super::Stream);

impl Stream {
    /// Give the running app permission to raise its window on Windows.
    pub fn allow_focus(&self) {
        #[cfg(windows)]
        os::allow_focus(&self.0);
    }

    pub fn abort(&self) {
        if let Ok(wake) = super::connection_wake(&self.0) {
            let _ = super::disconnect(&wake);
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        #[cfg(windows)]
        if !buffer.is_empty() {
            os::check_readable(&self.0)?;
        }
        self.0.read(buffer)
    }
}

impl Write for Stream {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.0.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

#[cfg(test)]
#[test]
fn desktop_endpoint_has_one_owner_and_releases_after_close() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.sock");
    #[cfg(unix)]
    std::fs::set_permissions(dir.path(), std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let mut owner = Owner::acquire(&path).unwrap().unwrap();
    let (listener, _stop) = owner.listen().unwrap();
    assert!(Owner::acquire(&path).unwrap().is_none());
    let _client = connect(&path).unwrap();
    let _peer = listener.accept().unwrap().unwrap();
    drop(listener);
    drop(owner);
    assert!(Owner::acquire(&path).unwrap().is_some());
}

#[cfg(all(test, windows))]
#[test]
fn a_second_client_does_not_wait_for_a_busy_desktop_pipe() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.sock");
    let mut owner = Owner::acquire(&path).unwrap().unwrap();
    let (_listener, _stop) = owner.listen().unwrap();
    let _held = connect(&path).unwrap();
    assert!(matches!(connect(&path), Err(error) if error.kind() == io::ErrorKind::TimedOut));
}
