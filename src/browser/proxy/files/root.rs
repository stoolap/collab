//! A folder whose files the browser may read. Each system opens a file so
//! that a link added during the check cannot lead out of the folder.

use std::fs::File;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::platform::paths::plain;

pub(super) struct Root {
    supplied: PathBuf,
    path: PathBuf,
    dir: system::Dir,
}

impl Root {
    pub(super) fn new(path: &Path) -> io::Result<Self> {
        let supplied = std::path::absolute(path)?;
        let path = supplied.canonicalize()?;
        let dir = system::open_root(&path)?;
        Ok(Self { supplied, path: plain(path), dir })
    }

    /// The part of an absolute `path` below this folder.
    pub(super) fn below<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        path.strip_prefix(&self.supplied).or_else(|_| path.strip_prefix(&self.path)).ok()
    }

    /// The regular file at `relative`, with its real path. `readable` gives its content.
    pub(super) fn regular(&self, relative: &Path) -> io::Result<(PathBuf, File)> {
        if relative.as_os_str().is_empty() || !relative.components().all(|c| matches!(c, Component::Normal(_))) {
            return Err(denied());
        }
        let (resolved, file) = system::open(&self.dir, &self.path, relative)?;
        if !file.metadata()?.is_file() {
            return Err(denied());
        }
        Ok((resolved, file))
    }
}

pub(super) use system::{readable, unavailable};

fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

#[cfg(unix)]
mod system {
    use std::ffi::CString;
    use std::fs::File;
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, RawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    pub(super) type Dir = File;

    pub(super) fn open(dir: &Dir, root: &Path, relative: &Path) -> io::Result<(PathBuf, File)> {
        let resolved = root.join(relative).canonicalize()?;
        let relative = resolved.strip_prefix(root).map_err(|_| super::denied())?;
        // The kernel resolves this name again, but refuses a link added after canonicalize.
        let file = open_file(dir.as_raw_fd(), relative)?;
        Ok((resolved, file))
    }

    fn c_path(path: &Path) -> io::Result<CString> {
        Ok(CString::new(path.as_os_str().as_bytes())?)
    }

    /// Takes the descriptor that a successful open returned.
    fn opened(fd: RawFd) -> io::Result<File> {
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the open returned a new descriptor with one owner.
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    #[cfg(target_os = "linux")]
    mod kernel {
        use super::*;

        pub(in super::super) fn open_root(path: &Path) -> io::Result<File> {
            open_at(libc::AT_FDCWD, path, libc::O_PATH | libc::O_DIRECTORY, libc::RESOLVE_NO_SYMLINKS)
        }

        pub(super) fn open_file(dir: RawFd, path: &Path) -> io::Result<File> {
            open_at(dir, path, libc::O_PATH, libc::RESOLVE_BENEATH | libc::RESOLVE_NO_SYMLINKS)
        }

        fn open_at(dir: RawFd, path: &Path, flags: libc::c_int, resolve: u64) -> io::Result<File> {
            let path = c_path(path)?;
            // libc's struct may grow; initialize all bytes, including unused fields.
            // SAFETY: open_how has only integer fields.
            let mut how: libc::open_how = unsafe { std::mem::zeroed() };
            how.flags = (flags | libc::O_CLOEXEC) as u64;
            how.resolve = resolve;
            // SAFETY: both pointers refer to live values of the lengths openat2 reads.
            opened(unsafe { libc::syscall(libc::SYS_openat2, dir, path.as_ptr(), &how, size_of::<libc::open_how>()) } as RawFd)
        }

        /// Opens the checked regular inode again, not the name that led to it.
        pub(in super::super::super) fn readable(file: File) -> io::Result<File> {
            File::open(format!("/proc/self/fd/{}", file.as_raw_fd()))
        }

        pub(in super::super::super) fn unavailable(e: &io::Error) -> bool {
            matches!(e.raw_os_error(), Some(libc::ENOSYS | libc::EPERM))
        }
    }

    #[cfg(not(target_os = "linux"))]
    mod kernel {
        use super::*;

        pub(in super::super) fn open_root(path: &Path) -> io::Result<File> {
            open_at(libc::AT_FDCWD, path, libc::O_DIRECTORY)
        }

        /// `path` is a resolved path below `dir`, so it holds no `..`.
        pub(super) fn open_file(dir: RawFd, path: &Path) -> io::Result<File> {
            // A FIFO in the file's place must not block the open.
            open_at(dir, path, libc::O_NONBLOCK)
        }

        fn open_at(dir: RawFd, path: &Path, flags: libc::c_int) -> io::Result<File> {
            let path = c_path(path)?;
            // SAFETY: path is a live C string.
            opened(unsafe { libc::openat(dir, path.as_ptr(), flags | libc::O_RDONLY | libc::O_NOFOLLOW_ANY | libc::O_CLOEXEC) })
        }

        pub(in super::super::super) fn readable(file: File) -> io::Result<File> {
            Ok(file)
        }

        pub(in super::super::super) fn unavailable(_: &io::Error) -> bool {
            false
        }
    }

    use kernel::open_file;
    pub(super) use kernel::open_root;
    pub(in super::super) use kernel::{readable, unavailable};
}

#[cfg(windows)]
mod system {
    use std::ffi::OsString;
    use std::fs::File;
    use std::io;
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::{Path, PathBuf};

    use windows_sys::Win32::Storage::FileSystem::{FILE_NAME_NORMALIZED, GetFinalPathNameByHandleW, VOLUME_NAME_DOS};

    /// The folder's verbatim path. Windows reads no device name and drops
    /// no last dot or space in a path below it.
    pub(super) type Dir = PathBuf;

    pub(super) fn open_root(path: &Path) -> io::Result<Dir> {
        if !path.is_dir() {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        Ok(path.into())
    }

    /// Opens the file first, then asks its handle for the real path: no
    /// change of a name can come between the check and the open.
    pub(super) fn open(dir: &Dir, _: &Path, relative: &Path) -> io::Result<(PathBuf, File)> {
        let mut path = dir.clone();
        for part in relative.components() {
            // `name:stream` reads the same file under another name.
            if part.as_os_str().as_encoded_bytes().contains(&b':') {
                return Err(super::denied());
            }
            path.push(part);
        }
        // Rust shares the file for read, write and delete.
        let file = File::open(path)?;
        let resolved = real_path(&file)?;
        if !resolved.starts_with(dir) {
            return Err(super::denied());
        }
        Ok((super::plain(resolved), file))
    }

    fn real_path(file: &File) -> io::Result<PathBuf> {
        let mut path = vec![0_u16; 512];
        loop {
            // SAFETY: the file keeps its handle open, and path is writable for its length.
            let n =
                unsafe { GetFinalPathNameByHandleW(file.as_raw_handle().cast(), path.as_mut_ptr(), path.len() as u32, FILE_NAME_NORMALIZED | VOLUME_NAME_DOS) }
                    as usize;
            if n == 0 {
                return Err(io::Error::last_os_error());
            }
            if n < path.len() {
                path.truncate(n);
                return Ok(OsString::from_wide(&path).into());
            }
            path.resize(n + 1, 0);
        }
    }

    pub(in super::super) fn readable(file: File) -> io::Result<File> {
        Ok(file)
    }

    pub(in super::super) fn unavailable(_: &io::Error) -> bool {
        false
    }
}
