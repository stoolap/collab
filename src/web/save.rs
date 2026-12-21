//! Write one edited text file back for the paired browser tab: only a file that exists, only over the version the
//! tab read, and atomically (a temporary file renamed over it), so the file is the old text or the new, never half.

use std::fs::{self, File};
use std::io::{self, BufReader, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};

use super::attachment::{Slot, Tab, reject};
use super::preview::{ReadError, claim_body, read_file};
use super::project_files::Reply;
use super::tree::{FILE_MAX, locate};
use super::{Shared, auth, wire};

/// The response header of `/file` that names the version of the text it sends.
pub(super) const VERSION_HEADER: &str = "X-Collab-Version";
/// The largest save request: the text as JSON escapes it (at most six bytes per byte) and the other fields.
pub(super) const SAVE_REQUEST_MAX: usize = 6 * FILE_MAX as usize + 4096;
const PREFIX: &str = ".collab-save-";
const SUFFIX: &str = ".part";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Save {
    path: String,
    /// The version the tab read and edited.
    base: String,
    text: String,
}

#[derive(Debug, PartialEq, Eq)]
enum Failure {
    /// The file on disk is not the version the tab edited: the version it is now.
    Changed(String),
    /// The user may not write the file, or a rename would split it from its other hard links.
    ReadOnly,
    /// The file on disk is larger than the viewer reads.
    Size,
    Unavailable,
    /// The tab closed or /stop came before the rename: the file is unchanged.
    Stopped,
    Write,
}

/// The version of a file's text: its SHA-256, in hex.
pub(super) fn version(bytes: &[u8]) -> String {
    auth::hex(&Sha256::digest(bytes))
}

/// A save's temporary file, which a folder listing leaves out.
pub(super) fn temporary(name: &str) -> bool {
    name.starts_with(PREFIX) && name.ends_with(SUFFIX)
}

/// `/file-save`. The request's text and path are not logged.
pub(super) fn receive(input: &mut BufReader<TcpStream>, shared: &Shared, id: u64, request: &wire::Request, length: usize) -> io::Result<()> {
    let Some(root) = shared.root.as_deref() else {
        return reject(input, request, "404 Not Found", "unavailable");
    };
    let Some((saving, body)) = claim_body(input, shared, id, request, length, Slot::Save, Tab::permits_files)? else {
        return Ok(());
    };
    let result = edit(root, body, || saving.active(), |from, to| saving.commit(from, to))?;
    match result.filter(|_| saving.active()) {
        Some(reply) => reply.send(input, request),
        None => Ok(()),
    }
}

pub(super) fn edit(root: &Path, body: Vec<u8>, active: impl Fn() -> bool, commit: impl FnOnce(&Path, &Path) -> io::Result<()>) -> io::Result<Option<Reply>> {
    let Ok(save) = serde_json::from_slice::<Save>(&body) else {
        return Reply::error("400 Bad Request", "request").map(Some);
    };
    drop(body);
    if save.text.len() as u64 > FILE_MAX {
        return Reply::error("413 Content Too Large", "size").map(Some);
    }
    // The text is UTF-8 (a JSON string); a NUL anywhere in it makes it binary, not only in a read's probe.
    if save.text.contains('\0') {
        return Reply::error("415 Unsupported Media Type", "binary").map(Some);
    }
    let path = match locate(root, &save.path) {
        Ok(path) => path,
        Err(refusal) => return refusal.reply().map(Some),
    };
    let result = write(&path, &save.base, save.text.as_bytes(), active, commit);
    let (status, body) = match result {
        Ok(version) => ("200 OK", json!({ "version": version })),
        Err(Failure::Changed(version)) => ("409 Conflict", json!({ "error": "changed", "version": version })),
        Err(Failure::ReadOnly) => ("403 Forbidden", json!({ "error": "readonly" })),
        Err(Failure::Size) => ("413 Content Too Large", json!({ "error": "size" })),
        Err(Failure::Unavailable) => ("404 Not Found", json!({ "error": "unavailable" })),
        Err(Failure::Stopped) => return Ok(None),
        Err(Failure::Write) => ("500 Internal Server Error", json!({ "error": "write" })),
    };
    Reply::json(status, &body).map(Some)
}

/// The temporary file, removed unless it was renamed over the target.
struct Temporary(Option<PathBuf>);

impl Drop for Temporary {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_file(path);
        }
    }
}

/// Writes `bytes` over the file at the canonical `path` when its text is still the version `base`.
/// The comparison runs after the temporary file is written, just before the rename, so the window in
/// which another writer can come between is as short as it can be.
fn write(path: &Path, base: &str, bytes: &[u8], active: impl Fn() -> bool, commit: impl FnOnce(&Path, &Path) -> io::Result<()>) -> Result<String, Failure> {
    let meta = fs::metadata(path).map_err(|_| Failure::Unavailable)?;
    if !meta.is_file() {
        return Err(Failure::Unavailable);
    }
    if !writable(path, &meta) {
        return Err(Failure::ReadOnly);
    }
    let folder = path.parent().ok_or(Failure::Unavailable)?;
    let (mut file, temporary) = create(folder).map_err(|_| Failure::Write)?;
    file.write_all(bytes).map_err(|_| Failure::Write)?;
    file.set_permissions(meta.permissions()).map_err(|_| Failure::Write)?;
    file.sync_all().map_err(|_| Failure::Write)?;
    drop(file);
    let now = match read_file(path, FILE_MAX, &active) {
        Ok(now) => version(&now),
        Err(ReadError::Size) => return Err(Failure::Size),
        Err(ReadError::Unavailable) if !active() => return Err(Failure::Stopped),
        Err(ReadError::Unavailable) => return Err(Failure::Unavailable),
    };
    if now != base {
        return Err(Failure::Changed(now));
    }
    let mut temporary = temporary;
    let from = temporary.0.as_deref().ok_or(Failure::Write)?;
    if let Err(error) = commit(from, path) {
        return Err(if error.kind() == io::ErrorKind::ConnectionAborted { Failure::Stopped } else { Failure::Write });
    }
    temporary.0.take();
    // The rename is on disk once its folder is.
    #[cfg(unix)]
    let _ = File::open(folder).and_then(|folder| folder.sync_all());
    Ok(version(bytes))
}

/// A new file only this user can read, beside the target so the rename stays in one file system.
fn create(folder: &Path) -> io::Result<(File, Temporary)> {
    let path = folder.join(format!("{PREFIX}{}{SUFFIX}", auth::hex(&auth::random::<8>()?)));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(&path)?;
    Ok((file, Temporary(Some(path))))
}

/// A rename replaces even a file its user may not write, and splits a hard-linked file from its other names:
/// both are refused.
fn writable(path: &Path, meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::MetadataExt;
        let Ok(name) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: `name` is a NUL-terminated path that outlives the call.
        meta.nlink() == 1 && unsafe { libc::access(name.as_ptr(), libc::W_OK) } == 0
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        !meta.permissions().readonly()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::path::Path;
    use std::{fs, io};

    use super::{Failure, temporary, version};

    fn write(path: &Path, base: &str, bytes: &[u8], active: impl Fn() -> bool) -> Result<String, Failure> {
        super::write(path, base, bytes, &active, |from, to| {
            if !active() {
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            fs::rename(from, to)
        })
    }

    fn leftovers(dir: &std::path::Path) -> Vec<String> {
        fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).filter(|name| temporary(name)).collect()
    }

    #[test]
    fn a_save_replaces_only_the_version_it_edited() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.rs");
        fs::write(&file, "old\r\n").unwrap();
        let base = version(b"old\r\n");
        // The same bytes give the same version: a save without an edit changes nothing.
        assert_eq!(write(&file, &base, b"old\r\n", || true), Ok(base.clone()));
        let new = write(&file, &base, b"new\n", || true).unwrap();
        assert_eq!((fs::read(&file).unwrap(), new.clone()), (b"new\n".to_vec(), version(b"new\n")));
        // The tab's version is now old: nothing is written, and the answer names the version on disk.
        assert_eq!(write(&file, &base, b"lost\n", || true), Err(Failure::Changed(new)));
        assert_eq!(fs::read(&file).unwrap(), b"new\n");
        assert!(leftovers(dir.path()).is_empty());
        assert_eq!(write(&dir.path().join("missing"), &base, b"x", || true), Err(Failure::Unavailable));
        assert_eq!(write(dir.path(), &base, b"x", || true), Err(Failure::Unavailable));
    }

    #[test]
    fn a_stop_before_the_rename_leaves_the_old_file_and_no_temporary() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.md");
        fs::write(&file, "old").unwrap();
        // Active while the temporary file is written and the version read; closed at the rename.
        for last in 0..4 {
            let calls = Cell::new(0);
            let active = || {
                calls.set(calls.get() + 1);
                calls.get() <= last
            };
            assert_eq!(write(&file, &version(b"old"), b"new", active), Err(Failure::Stopped), "stop after {last} checks");
            assert_eq!(fs::read(&file).unwrap(), b"old");
            assert!(leftovers(dir.path()).is_empty());
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_or_hard_linked_file_is_refused_and_modes_are_kept() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("run.sh");
        fs::write(&file, "a").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o750)).unwrap();
        write(&file, &version(b"a"), b"b", || true).unwrap();
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o750);

        let locked = dir.path().join("locked");
        fs::write(&locked, "a").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o444)).unwrap();
        // root may write any file: the check then has nothing to refuse.
        if unsafe { libc::geteuid() } != 0 {
            assert_eq!(write(&locked, &version(b"a"), b"b", || true), Err(Failure::ReadOnly));
            assert_eq!(fs::read(&locked).unwrap(), b"a");
        }

        let linked = dir.path().join("linked");
        fs::write(&linked, "a").unwrap();
        fs::hard_link(&linked, dir.path().join("other")).unwrap();
        assert_eq!(write(&linked, &version(b"a"), b"b", || true), Err(Failure::ReadOnly));
        assert!(leftovers(dir.path()).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_write_removes_its_temporary_file() {
        use std::os::unix::fs::PermissionsExt;
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("sub");
        fs::create_dir(&sub).unwrap();
        let file = sub.join("a");
        fs::write(&file, "a").unwrap();
        // A folder the user may not write: no temporary file can be made, and the file stays.
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o555)).unwrap();
        assert_eq!(write(&file, &version(b"a"), b"b", || true), Err(Failure::Write));
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"a");
        assert!(leftovers(&sub).is_empty());
    }
}
