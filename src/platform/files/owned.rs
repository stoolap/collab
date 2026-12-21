//! Read private files by their open handle, not by the path of a later read.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

pub(crate) fn open_owned(path: &Path, directory: bool, private: bool) -> io::Result<File> {
    let file = OpenOptions::new().read(true).custom_flags(super::NONBLOCK_NO_FOLLOW | if directory { libc::O_DIRECTORY } else { 0 }).open(path)?;
    let meta = file.metadata()?;
    let own = super::owned_by_euid(&meta);
    let mask = if private { 0o077 } else { 0o022 };
    if !(own && !super::has_mode_bits(&meta, mask) && if directory { meta.is_dir() } else { meta.is_file() }) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "Web files must belong to you and must not be links or writable by others."));
    }
    Ok(file)
}
