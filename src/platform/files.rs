//! Open regular files without waiting on a substituted FIFO.

use std::path::Path;

/// The file at `path`, open, and all its bytes; None when it is no file.
/// Another kind (a FIFO, a socket, a folder) is not opened. One that
/// takes a file's place after that check opens without a wait: a FIFO
/// with no writer would block the open, and its handle shows it is no
/// file.
pub(crate) fn file_text(path: &Path) -> Option<(std::fs::File, Vec<u8>)> {
    read_file(path).ok()
}

/// `file_text`, with why it could not be read: no file is InvalidInput.
pub(crate) fn read_file(path: &Path) -> std::io::Result<(std::fs::File, Vec<u8>)> {
    use std::io::Read as _;
    let mut file = open_file(path)?;
    let mut text = Vec::new();
    file.read_to_end(&mut text)?;
    Ok((file, text))
}

/// The file at `path`, open to read, as `file_text` opens it: another
/// kind (a FIFO, a socket, a folder) is not opened, and one that takes a
/// file's place after that check opens without a wait. No file is
/// InvalidInput.
pub(crate) fn open_file(path: &Path) -> std::io::Result<std::fs::File> {
    let no_file = || std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a file");
    if !std::fs::metadata(path)?.is_file() {
        return Err(no_file());
    }
    let mut open = std::fs::OpenOptions::new();
    open.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut open, libc::O_NONBLOCK);
    let file = open.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(no_file());
    }
    Ok(file)
}
