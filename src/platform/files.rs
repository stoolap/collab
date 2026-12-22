//! Platform file operations.

use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::path::Path;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::protected_file;
#[cfg(windows)]
pub(super) use windows::{process_token, with_user, with_user_acl};
#[cfg(unix)]
mod owned;
#[cfg(unix)]
pub(crate) use owned::open_owned;

/// Check the directory on Unix. Other systems do not use Unix ownership rules.
pub(crate) fn check_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    open_owned(path, true, true)?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Apply the private creation mode without changing the other open options.
pub(crate) fn private_mode(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
    options
}

/// A FIFO substituted at open must not wait for a writer.
pub(crate) fn nonblocking(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(options, libc::O_NONBLOCK);
    options
}

#[cfg(unix)]
const NONBLOCK_NO_FOLLOW: libc::c_int = libc::O_NONBLOCK | libc::O_NOFOLLOW;

/// In addition to not blocking, do not follow the final link on Unix.
pub(crate) fn nonblocking_no_follow(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(options, NONBLOCK_NO_FOLLOW);
    options
}

/// Open the reparse point itself on Windows so the caller can check its attributes.
pub(crate) fn open_reparse_point(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(options, windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    options
}

/// Open a file or directory now and let the caller check its type from the handle.
pub(crate) fn open_for_identity(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    nonblocking(options.read(true));
    #[cfg(windows)]
    directory_handle(&mut options);
    options.open(path)
}

#[cfg(windows)]
pub(crate) fn directory_handle(options: &mut OpenOptions) -> &mut OpenOptions {
    std::os::windows::fs::OpenOptionsExt::custom_flags(options, windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS)
}

#[cfg(windows)]
pub(crate) fn deny_sharing(options: &mut OpenOptions) -> &mut OpenOptions {
    std::os::windows::fs::OpenOptionsExt::share_mode(options, 0)
}

#[cfg(windows)]
pub(crate) fn deny_delete_sharing(options: &mut OpenOptions) -> &mut OpenOptions {
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
    std::os::windows::fs::OpenOptionsExt::share_mode(options, FILE_SHARE_READ | FILE_SHARE_WRITE)
}

/// Windows can report a non-disk handle for an opened path.
pub(crate) fn is_disk_file(file: &File) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_DISK, GetFileType};
        // SAFETY: the File keeps this handle open during the call.
        unsafe { GetFileType(file.as_raw_handle()) == FILE_TYPE_DISK }
    }
    #[cfg(not(windows))]
    {
        let _ = file;
        true
    }
}

/// Never reads metadata on systems that cannot get Unix identity from it.
pub(crate) fn unix_regular_id(path: &Path) -> Option<(u64, u64)> {
    #[cfg(unix)]
    return unix_id(&path.metadata().ok().filter(Metadata::is_file)?);
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// Compare Unix file identity or retain the path comparison on other systems.
pub(crate) fn aliases(source: &Path, target: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    return Ok(unix_id(&source.metadata()?) == unix_id(&target.metadata()?));
    #[cfg(not(unix))]
    Ok(source.canonicalize()? == target.canonicalize()?)
}

/// File identity from metadata is available on Unix. Windows needs an open handle.
pub(crate) fn unix_id(meta: &Metadata) -> Option<(u64, u64)> {
    #[cfg(unix)]
    return Some(metadata_id(meta));
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

#[cfg(unix)]
fn metadata_id(meta: &Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

/// Check the link count where the callers previously required it.
pub(crate) fn one_link_on_unix(meta: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.nlink() == 1
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        true
    }
}

/// A rename must not split hard links or replace a file that cannot be written.
pub(crate) fn writable_for_replace(path: &Path, meta: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(name) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return false };
        // SAFETY: `name` is a NUL-terminated path that outlives the call.
        one_link_on_unix(meta) && unsafe { libc::access(name.as_ptr(), libc::W_OK) } == 0
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        !meta.permissions().readonly()
    }
}

pub(crate) fn owned_by_euid(meta: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: reading the effective UID uses no pointers and does not change it.
        meta.uid() == unsafe { libc::geteuid() }
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        false
    }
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
    return set_unix_mode(path, 0o600);
    #[cfg(windows)]
    return protect_on_windows(path, false);
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Err(io::Error::new(io::ErrorKind::Unsupported, "Cannot save a private MCP credential on this platform."))
    }
}

#[cfg(unix)]
pub(crate) fn set_unix_mode(path: &Path, mode: u32) -> io::Result<()> {
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode))
}

#[cfg(unix)]
pub(crate) fn open_dir_at(parent: &File, name: &std::ffi::CStr) -> io::Result<File> {
    use std::os::fd::{AsRawFd, FromRawFd};
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: a valid directory handle and a NUL-terminated name.
    let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned this handle to us alone.
    Ok(unsafe { File::from_raw_fd(fd) })
}

#[cfg(unix)]
pub(crate) fn make_dir_at(parent: &File, name: &std::ffi::CStr) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: a valid directory handle and a NUL-terminated name.
    if unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o777) } != 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

#[cfg(unix)]
pub(crate) fn remove_empty_dir_at(parent: &File, name: &std::ffi::CStr) {
    use std::os::fd::AsRawFd;
    // SAFETY: both are valid for the call; a failure leaves the directory.
    unsafe { libc::unlinkat(parent.as_raw_fd(), name.as_ptr(), libc::AT_REMOVEDIR) };
}

/// Whether `path` refers to an executable file on disk. This does not check suffixes or ACLs.
pub fn runnable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| is_executable_file(&meta))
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

pub(crate) fn is_link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    return is_reparse_point(meta);
    #[cfg(not(windows))]
    meta.file_type().is_symlink()
}

/// Open the saved browser restart state with the target's existing privacy checks.
pub(crate) fn open_private_restart(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    return open_owned(path, false, true);
    #[cfg(windows)]
    {
        let file = open_reparse_point(OpenOptions::new().read(true)).open(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() || is_reparse_point(&meta) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        protected_file(&file)?;
        Ok(file)
    }
}

/// Flush a file by path. Windows needs a handle opened for writing.
pub(crate) fn sync_file(path: &Path) -> io::Result<()> {
    let mut open = OpenOptions::new();
    open.read(true);
    #[cfg(windows)]
    open.write(true);
    open.open(path)?.sync_all()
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
    let file = nonblocking(OpenOptions::new().read(true)).open(path)?;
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

/// An open file's identity, the same through any path to it: its device
/// and inode.
#[cfg(unix)]
pub(crate) fn file_id(file: &File) -> io::Result<(u64, u64)> {
    file.metadata().map(|meta| metadata_id(&meta))
}

/// An open file's identity, the same through any path to it: its
/// volume's serial number and its index on that volume.
#[cfg(windows)]
pub(crate) fn file_id(file: &File) -> io::Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    // SAFETY: the handle is open while `file` lives; the call only fills `info`
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok((info.dwVolumeSerialNumber.into(), (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn handle_identity_stays_the_same_through_a_hard_link() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        let alias = dir.path().join("alias");
        let other = dir.path().join("other");
        fs::write(&path, b"one").unwrap();
        fs::write(&other, b"one").unwrap();
        fs::hard_link(&path, &alias).unwrap();
        let file = open_for_identity(&path).unwrap();
        assert!(is_disk_file(&file));
        assert_eq!(file_id(&file).unwrap(), file_id(&open_for_identity(&alias).unwrap()).unwrap());
        assert_ne!(file_id(&file).unwrap(), file_id(&open_for_identity(&other).unwrap()).unwrap());
        #[cfg(unix)]
        assert!(!one_link_on_unix(&file.metadata().unwrap()));
    }

    #[cfg(unix)]
    #[test]
    fn nonblocking_no_follow_rejects_the_last_link_without_rejecting_regular_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        let link = dir.path().join("link");
        fs::write(&path, b"one").unwrap();
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(nonblocking_no_follow(OpenOptions::new().read(true)).open(&path).is_ok());
        assert!(nonblocking_no_follow(OpenOptions::new().read(true)).open(&link).is_err());
        assert!(nonblocking(OpenOptions::new().read(true)).open(&link).is_ok());
    }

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
        // The token's default owner can be a group. Change only the owner,
        // so the credential check still verifies the inherited DACL.
        windows::set_fixture_owner(&path).unwrap();
        let file = File::open(&path).unwrap();
        protected_file(&file).unwrap();
        assert!(is_executable_file(&file.metadata().unwrap()));

        let explicit = dir.path().join("explicit");
        fs::write(&explicit, b"secret").unwrap();
        windows::set_fixture_owner(&explicit).unwrap();
        protect_mcp_credential(&explicit).unwrap();
        protected_file(&File::open(&explicit).unwrap()).unwrap();
    }
}
