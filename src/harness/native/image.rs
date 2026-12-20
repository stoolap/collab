// Copyright 2026 Stoolap Contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! view_image: a PNG or JPEG file read for the model, as codex's
//! view_image gives it (core/src/tools/handlers/view_image.rs): from the
//! worktrees or the shots a done card keeps, or elsewhere as the member's
//! permission mode allows. It reads; it changes nothing. The text the model reads here is Simplified Technical English.

use std::io::Read;
use std::path::Path;

/// How much is read between two looks at /stop.
const CHUNK: usize = 64 << 10;
/// An image's item goes again in each request until a compaction.
pub(crate) const IMAGE_MAX: u64 = 2 << 20;

pub(crate) fn kind(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("png"),
        [0xff, 0xd8, 0xff, ..] => Some("jpeg"),
        _ => None,
    }
}

/// The file at `path` (relative to `dir`, the member's worktree, or
/// absolute) as a data URL, with what the screen shows of it: its path,
/// type and size, never its bytes. It must be at most `max` bytes, and a
/// PNG or JPEG by its first bytes. It opens only if `allowed` allows its
/// real path, told whether that is inside `data`'s worktrees and shots:
/// the group's Read rules hold for each file, and the member's permission
/// mode for one outside, as a person's attachment. Err says why
/// not. `stopped` (/stop) is asked before each chunk read.
pub fn view(
    path: &str,
    dir: &Path,
    data: &Path,
    max: u64,
    stopped: &dyn Fn() -> bool,
    allowed: &mut dyn FnMut(&Path, bool) -> Result<(), String>,
) -> Result<(String, String), String> {
    let bytes = read(path, dir, data, max, stopped, allowed)?;
    let kind = kind(&bytes).ok_or_else(|| format!("{path} is not a PNG or JPEG file."))?;
    let mut url = String::with_capacity(22 + bytes.len().div_ceil(3) * 4);
    url.push_str("data:image/");
    url.push_str(kind);
    url.push_str(";base64,");
    crate::text::base64(&bytes, &mut url);
    Ok((format!("{path}: {}, {} bytes", kind.to_uppercase(), bytes.len()), url))
}

pub(super) fn read(
    path: &str,
    dir: &Path,
    data: &Path,
    max: u64,
    stopped: &dyn Fn() -> bool,
    allowed: &mut dyn FnMut(&Path, bool) -> Result<(), String>,
) -> Result<Vec<u8>, String> {
    if path.is_empty() {
        return Err("the call has no path.".into());
    }
    // opened without a wait: a FIFO with no writer would block the open;
    // its handle then shows it is no file
    let mut open = std::fs::OpenOptions::new();
    open.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut open, libc::O_NONBLOCK);
    // a folder opens too, so its handle shows it is no file
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(&mut open, windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS);
    let cannot = |e: std::io::Error| format!("{path} cannot be read: {e}.");
    // opened before its permission is asked: the file read is the file
    // asked for, even if the path leads elsewhere once the card is
    // answered; the real path must name that file
    let mut file = open.open(dir.join(path)).map_err(cannot)?;
    let at = dir.join(path).canonicalize().map_err(cannot)?;
    if id(&file).map_err(cannot)? != id(&open.open(&at).map_err(cannot)?).map_err(cannot)? {
        return Err(format!("{path} changed while it was opened."));
    }
    let meta = file.metadata().map_err(cannot)?;
    let inside = ["worktrees", "shots"].iter().any(|d| data.join(d).canonicalize().is_ok_and(|root| at.starts_with(root)));
    allowed(&at, inside)?;
    if stopped() {
        return Err("the person stopped the turn.".into());
    }
    if !meta.is_file() {
        return Err(format!("{path} is not a file."));
    }
    if meta.len() > max {
        return Err(format!("{path} has {} bytes. The limit is {max} bytes.", meta.len()));
    }
    // the size is known: one buffer, and the file may not grow past the limit
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    let mut chunk = vec![0; CHUNK];
    loop {
        if stopped() {
            return Err("the person stopped the turn.".into());
        }
        let n = file.read(&mut chunk).map_err(|e| format!("{path} cannot be read: {e}."))?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..n]);
        if bytes.len() as u64 > max {
            return Err(format!("{path} has more than {max} bytes. The limit is {max} bytes."));
        }
    }
    Ok(bytes)
}

/// An open file's identity, the same through any path to it: its device
/// and inode.
#[cfg(unix)]
fn id(file: &std::fs::File) -> std::io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    Ok((meta.dev(), meta.ino()))
}

/// An open file's identity, the same through any path to it: its
/// volume's serial number and its index on that volume.
#[cfg(windows)]
fn id(file: &std::fs::File) -> std::io::Result<(u64, u64)> {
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
    use std::cell::Cell;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest";

    fn on() -> bool {
        false
    }

    /// The permission a path outside is asked for: refused here; no rule
    /// refuses one inside.
    fn shut(at: &Path, inside: bool) -> Result<(), String> {
        if inside { Ok(()) } else { Err(format!("{} is not allowed.", at.display())) }
    }

    /// A group's data with ann's worktree and a shot.
    fn data() -> (tempfile::TempDir, std::path::PathBuf) {
        let data = tempfile::tempdir().unwrap();
        let dir = data.path().join("worktrees/ann");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(data.path().join("shots")).unwrap();
        (data, dir)
    }

    #[test]
    fn a_png_in_the_worktree_or_the_shots_is_a_data_url() {
        let (data, dir) = data();
        std::fs::write(dir.join("a.png"), PNG).unwrap();
        let shot = data.path().join("shots/task-1.png");
        std::fs::write(&shot, b"\xff\xd8\xff\xe0jpeg").unwrap();
        let stop = on;
        // no permission is asked in them
        let (said, url) = view("a.png", &dir, data.path(), 100, &stop, &mut shut).unwrap();
        assert_eq!((said.as_str(), url.as_str()), ("a.png: PNG, 12 bytes", "data:image/png;base64,iVBORw0KGgpyZXN0"));
        // the other members' worktrees and the done card's copy
        std::fs::create_dir_all(data.path().join("worktrees/bob")).unwrap();
        std::fs::write(data.path().join("worktrees/bob/b.png"), PNG).unwrap();
        assert!(view("../bob/b.png", &dir, data.path(), 100, &stop, &mut shut).is_ok());
        let (said, url) = view(shot.to_str().unwrap(), &dir, data.path(), 100, &stop, &mut shut).unwrap();
        assert!(said.ends_with(": JPEG, 8 bytes"), "{said}");
        assert!(url.starts_with("data:image/jpeg;base64,"), "{url}");
    }

    #[test]
    fn a_refusal_says_why() {
        let (data, dir) = data();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("o.png"), PNG).unwrap();
        std::fs::write(dir.join("t.png"), b"text, not an image").unwrap();
        std::fs::write(dir.join("big.png"), [PNG, &[0; 100]].concat()).unwrap();
        std::fs::write(data.path().join("rules"), PNG).unwrap();
        let stop = on;
        let o = outside.path().join("o.png");
        let real = |p: &Path| format!("{} is not allowed.", p.canonicalize().unwrap().display());
        let cases = [
            ("", "the call has no path.".into()),
            ("none.png", format!("none.png cannot be read: {}.", std::io::Error::from_raw_os_error(2))),
            (o.to_str().unwrap(), real(&o)),
            ("../../rules", real(&data.path().join("rules"))),
            (".", ". is not a file.".into()),
            ("t.png", "t.png is not a PNG or JPEG file.".into()),
            ("big.png", "big.png has 112 bytes. The limit is 100 bytes.".into()),
        ];
        for (path, why) in cases {
            let got = view(path, &dir, data.path(), 100, &stop, &mut shut).unwrap_err();
            assert_eq!(got, why, "{path}");
        }
    }

    /// A file outside, as a Tern attachment, opens once its
    /// permission allows it, asked with its real path: a link or `..` in
    /// a worktree that leads out is asked as the file it leads to.
    #[cfg(unix)]
    #[test]
    fn a_file_outside_opens_as_its_permission_says() {
        let (data, dir) = data();
        let outside = tempfile::tempdir().unwrap();
        let o = outside.path().join("o.png");
        std::fs::write(&o, PNG).unwrap();
        std::os::unix::fs::symlink(&o, dir.join("link.png")).unwrap();
        let mut asked = Vec::new();
        let mut allow = |at: &Path, inside: bool| {
            assert!(!inside);
            asked.push(at.to_owned());
            Ok(())
        };
        let rel = format!("{}{}", "../".repeat(dir.components().count()), o.strip_prefix("/").unwrap().display());
        for path in [o.to_str().unwrap(), "link.png", rel.as_str()] {
            let (said, url) = view(path, &dir, data.path(), 100, &on, &mut allow).unwrap();
            assert!(said.ends_with(": PNG, 12 bytes") && url.starts_with("data:image/png;base64,"), "{said}");
        }
        let real = o.canonicalize().unwrap();
        assert_eq!(asked, [real.clone(), real.clone(), real]);
    }

    /// A file replaced, or a link turned to another file, while its card
    /// waits: the file asked for is the one read, never the new one.
    /// A file's identity is the same through its real path and any other
    /// path to it, and differs from another file's.
    #[test]
    fn a_file_is_known_by_its_handle() {
        let (data, dir) = data();
        std::fs::write(dir.join("a.png"), PNG).unwrap();
        std::fs::write(dir.join("b.png"), PNG).unwrap();
        let open = |p: &Path| id(&std::fs::File::open(p).unwrap()).unwrap();
        let a = open(&dir.join("a.png"));
        assert_eq!(a, open(&data.path().join("worktrees/ann/../ann/a.png").canonicalize().unwrap()));
        assert_ne!(a, open(&dir.join("b.png")));
    }

    #[test]
    fn a_file_changed_while_asked_is_not_the_one_read() {
        let (data, dir) = data();
        let outside = tempfile::tempdir().unwrap();
        let o = outside.path().join("o.png");
        std::fs::write(&o, PNG).unwrap();
        let other = outside.path().join("other.jpg");
        std::fs::write(&other, b"\xff\xd8\xff\xe0jpeg").unwrap();
        // the file at the path is replaced
        let mut swap = |_: &Path, _| {
            let new = outside.path().join("new.png");
            std::fs::copy(&other, &new).unwrap();
            std::fs::rename(&new, &o).unwrap();
            Ok(())
        };
        let (said, url) = view(o.to_str().unwrap(), &dir, data.path(), 100, &on, &mut swap).unwrap();
        assert_eq!((said.ends_with(": PNG, 12 bytes"), url.as_str()), (true, "data:image/png;base64,iVBORw0KGgpyZXN0"));
        // the link is turned to another file
        #[cfg(unix)]
        a_link_turned_while_asked_is_not_followed(&data, &dir, &o, &other);
    }

    #[cfg(unix)]
    fn a_link_turned_while_asked_is_not_followed(data: &tempfile::TempDir, dir: &Path, o: &Path, other: &Path) {
        std::fs::write(o, PNG).unwrap();
        std::os::unix::fs::symlink(o, dir.join("link.png")).unwrap();
        let mut turn = |_: &Path, _| {
            std::fs::remove_file(dir.join("link.png")).unwrap();
            std::os::unix::fs::symlink(other, dir.join("link.png")).unwrap();
            Ok(())
        };
        let (said, url) = view("link.png", dir, data.path(), 100, &on, &mut turn).unwrap();
        assert_eq!((said.as_str(), url.as_str()), ("link.png: PNG, 12 bytes", "data:image/png;base64,iVBORw0KGgpyZXN0"));
    }

    /// /stop before the read and while it reads (each chunk looks).
    #[test]
    fn a_stop_ends_the_read() {
        let (data, dir) = data();
        std::fs::write(dir.join("a.png"), [PNG, &vec![0; 3 * CHUNK]].concat()).unwrap();
        assert_eq!(view("a.png", &dir, data.path(), 1 << 20, &|| true, &mut shut).unwrap_err(), "the person stopped the turn.");
        // set after the first chunk (one look before the open, one before
        // each chunk): the third look sees it
        let looks = Cell::new(0);
        let stop = || {
            looks.set(looks.get() + 1);
            looks.get() > 2
        };
        assert_eq!(view("a.png", &dir, data.path(), 1 << 20, &stop, &mut shut).unwrap_err(), "the person stopped the turn.");
        assert_eq!(looks.get(), 3);
    }

    /// A FIFO with no writer neither blocks the open nor outlives /stop.
    #[cfg(unix)]
    #[test]
    fn a_fifo_is_refused_at_once() {
        let (data, dir) = data();
        let fifo = std::ffi::CString::new(dir.join("f.png").to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        let (tx, rx) = std::sync::mpsc::channel();
        let root = data.path().to_owned();
        std::thread::spawn(move || {
            let not = view("f.png", &dir, &root, 100, &on, &mut shut);
            let stopped = view("f.png", &dir, &root, 100, &|| true, &mut shut);
            let _ = tx.send((not, stopped));
        });
        let (not, stopped) = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("view blocked on the FIFO");
        assert_eq!(not.unwrap_err(), "f.png is not a file.");
        assert_eq!(stopped.unwrap_err(), "the person stopped the turn.");
    }
}
