use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::platform::files::{check_private_dir, owned_by_euid};

use super::super::{Listener, Stream, stale_socket, try_connect_unix};

pub type Lock = File;

pub fn endpoint() -> io::Result<PathBuf> {
    let dir = runtime_directory()?.join("collab-desktop");
    match DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    check_private_dir(&dir)?;
    Ok(dir.join("app.sock"))
}

#[cfg(not(target_os = "macos"))]
fn runtime_directory() -> io::Result<PathBuf> {
    if let Some(path) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|p| p.is_absolute()) {
        check_private_dir(&path)?;
        return Ok(path);
    }
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    let run = PathBuf::from(format!("/run/user/{uid}"));
    match check_private_dir(&run) {
        Ok(()) => Ok(run),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let fallback = PathBuf::from(format!("/tmp/collab-{uid}"));
            match DirBuilder::new().mode(0o700).create(&fallback) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
            check_private_dir(&fallback)?;
            Ok(fallback)
        }
        Err(error) => Err(error),
    }
}

#[cfg(target_os = "macos")]
fn runtime_directory() -> io::Result<PathBuf> {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};
    // SAFETY: confstr accepts a null buffer with zero capacity to report the required length.
    let len = unsafe { libc::confstr(libc::_CS_DARWIN_USER_TEMP_DIR, std::ptr::null_mut(), 0) };
    if len == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut value = vec![0; len];
    // SAFETY: value is writable for len bytes.
    let used = unsafe { libc::confstr(libc::_CS_DARWIN_USER_TEMP_DIR, value.as_mut_ptr().cast(), len) };
    if used == 0 || used > len {
        return Err(io::Error::other("Could not find the private macOS temporary directory"));
    }
    value.truncate(used - 1);
    let path = PathBuf::from(OsString::from_vec(value));
    check_private_dir(&path)?;
    Ok(path)
}

pub(super) fn lock(path: &Path) -> io::Result<Option<Lock>> {
    check_private_dir(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path.with_extension("lock"))?;
    let meta = file.metadata()?;
    if !meta.is_file() || !owned_by_euid(&meta) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "The Collab desktop lock must be your regular file"));
    }
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

pub(super) fn listen(path: &Path) -> io::Result<Listener> {
    if stale_socket(path) {
        fs::remove_file(path)?;
    }
    let listener = super::super::bind(path)?;
    if let Err(error) = listener.set_nonblocking(true) {
        let _ = fs::remove_file(path);
        return Err(error);
    }
    Ok(listener)
}

pub fn connect(path: &Path) -> io::Result<Stream> {
    try_connect_unix(path)
}

pub(super) fn nonblocking(stream: &Stream) -> io::Result<()> {
    stream.set_nonblocking(true)
}
