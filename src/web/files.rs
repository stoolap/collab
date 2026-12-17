//! Read private files by their open handle, not by the path of a later read.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

pub(super) fn open(path: &Path, directory: bool, private: bool) -> io::Result<File> {
    let file = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | if directory { libc::O_DIRECTORY } else { 0 }).open(path)?;
    let meta = file.metadata()?;
    // SAFETY: reading the process UID uses no pointers and does not change it.
    let own = meta.uid() == unsafe { libc::geteuid() };
    let mask = if private { 0o077 } else { 0o022 };
    if !(own && meta.mode() & mask == 0 && if directory { meta.is_dir() } else { meta.is_file() }) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "Web files must belong to you and must not be links or writable by others."));
    }
    Ok(file)
}
