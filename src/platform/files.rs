//! Platform file operations.

use std::fs::{self, File, Metadata, OpenOptions};
use std::io;
use std::path::Path;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::protected_file;

/// Apply the private creation mode without changing the other open options.
pub(crate) fn private_mode(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
    options
}

/// Set Unix permissions on an open file. Other systems keep their existing permissions.
pub(crate) fn set_private_mode(file: &File) -> io::Result<()> {
    #[cfg(unix)]
    file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    #[cfg(not(unix))]
    let _ = file;
    Ok(())
}

/// Replace a Windows DACL with access for the current user only.
pub(crate) fn protect_on_windows(path: &Path, directory: bool) -> io::Result<()> {
    #[cfg(windows)]
    windows::protect(path, directory)?;
    #[cfg(not(windows))]
    let _ = (path, directory);
    Ok(())
}

pub(crate) fn protect_mcp_credential(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o600));
    #[cfg(windows)]
    return protect_on_windows(path, false);
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Err(io::Error::new(io::ErrorKind::Unsupported, "Cannot save a private MCP credential on this platform."))
    }
}

/// Whether the file is a program on disk. This does not check command suffixes or ACLs.
pub(crate) fn is_executable_file(meta: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.is_file() && meta.mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    meta.is_file()
}

/// Whether Unix mode bits grant access. Other systems have no Unix mode bits.
pub(crate) fn has_mode_bits(meta: &Metadata, mask: u32) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.mode() & mask != 0
    }
    #[cfg(not(unix))]
    {
        let _ = (meta, mask);
        false
    }
}

pub(crate) fn is_reparse_point(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

pub(crate) fn private_temp_dir() -> tempfile::Builder<'static, 'static> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
    builder
}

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
/// Makes `work`, a server's working directory, if it is missing. Refuses
/// a link and, on Unix, a directory of another user or one others can
/// open.
pub(crate) fn work_dir_ready(work: &Path) -> io::Result<()> {
    match super::paths::make_private_dir(work, false) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    let refused = || io::Error::other(format!("{} must be a directory of this user's with mode 0700, not a link.", work.display()));
    let meta = work.symlink_metadata()?;
    if !meta.is_dir() {
        return Err(refused());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o777 != 0o700 {
            return Err(refused());
        }
    }
    if is_reparse_point(&meta) {
        return Err(refused());
    }
    protect_on_windows(work, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn private_creation_does_not_change_an_existing_mode() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret");
        let open = || private_mode(OpenOptions::new().write(true).create(true).truncate(false)).open(&path).unwrap();
        let file = open();
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o077, 0);
        file.set_permissions(fs::Permissions::from_mode(0o750)).unwrap();
        let file = open();
        assert!(is_executable_file(&file.metadata().unwrap()));
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o750);
        set_private_mode(&file).unwrap();
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        let temp = private_temp_dir().tempdir_in(dir.path()).unwrap();
        assert!(!has_mode_bits(&temp.path().metadata().unwrap(), 0o077));
    }

    #[cfg(windows)]
    #[test]
    fn work_dir_grants_its_children_a_private_dacl() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work");
        work_dir_ready(&work).unwrap();
        let path = work.join("secret");
        fs::write(&path, b"secret").unwrap();
        let file = File::open(&path).unwrap();
        protected_file(&file).unwrap();
        assert!(is_executable_file(&file.metadata().unwrap()));
        protect_mcp_credential(&path).unwrap();
        protected_file(&file).unwrap();
    }
}
