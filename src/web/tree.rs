//! Serve the project folder to the paired browser tab: a folder's entries and one text file (save.rs writes one back).

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::fs;
use std::io::{self, BufReader};
use std::net::TcpStream;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;

use super::attachment::{Slot, Tab, reject};
use super::preview::{ReadError, claim, read_file};
use super::{Shared, save, wire};

/// The largest text file the viewer gets.
pub(super) const FILE_MAX: u64 = 1 << 20;
/// The most entries one listing returns; the rest are only counted.
const ENTRY_MAX: usize = 2000;
/// A NUL byte this early marks a file as binary even when it is valid UTF-8.
const BINARY_PROBE: usize = 8 << 10;
/// Entries read between checks for /stop and a closed tab.
const CHECK_EVERY: usize = 1024;
const HIDDEN: &str = ".git";

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Refusal {
    /// The request does not name a path under the root.
    Path,
    /// The path resolves outside the root, as through a link.
    Outside,
    /// Missing, unreadable, or not the requested kind.
    Unavailable,
}

#[derive(Serialize)]
struct Entry {
    name: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    dir: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    size: Option<u64>,
}

#[derive(Serialize)]
struct Listing {
    entries: Vec<Entry>,
    more: usize,
}

/// `/files` when `list`, else `/file`.
pub(super) fn receive(input: &mut BufReader<TcpStream>, shared: &Shared, id: u64, request: &wire::Request, length: usize, list: bool) -> io::Result<()> {
    let Some(root) = shared.root.as_deref() else {
        return reject(input, request, "404 Not Found", "unavailable");
    };
    let slot = if list { Slot::List } else { Slot::Read };
    let Some((reading, path)) = claim(input, shared, id, request, length, slot, Tab::permits_files)? else {
        return Ok(());
    };
    let path = match locate(root, &path) {
        Ok(path) => path,
        Err(refusal) => return refuse(input, request, refusal),
    };
    if list {
        let result = list_dir(&path, || reading.active());
        if !reading.active() {
            return Ok(());
        }
        match result {
            Ok(listing) => wire::response(input.get_mut(), "200 OK", "application/json", &request.host, &serde_json::to_vec(&listing)?),
            Err(_) => refuse(input, request, Refusal::Unavailable),
        }
    } else {
        let result = read_file(&path, FILE_MAX, || reading.active());
        if !reading.active() {
            return Ok(());
        }
        match result {
            Ok(bytes) if text(&bytes) => {
                // A save names the version it edits, so it cannot overwrite a newer one (save.rs).
                let version = save::version(&bytes);
                wire::response_with(input.get_mut(), "200 OK", "text/plain; charset=utf-8", &request.host, &[(save::VERSION_HEADER, &version)], &bytes)
            }
            Ok(_) => reject(input, request, "415 Unsupported Media Type", "binary"),
            Err(ReadError::Size) => reject(input, request, "413 Content Too Large", "size"),
            Err(ReadError::Unavailable) => refuse(input, request, Refusal::Unavailable),
        }
    }
}

pub(super) fn refuse(input: &mut BufReader<TcpStream>, request: &wire::Request, refusal: Refusal) -> io::Result<()> {
    match refusal {
        Refusal::Path => reject(input, request, "400 Bad Request", "path"),
        Refusal::Outside => reject(input, request, "403 Forbidden", "outside"),
        Refusal::Unavailable => reject(input, request, "404 Not Found", "unavailable"),
    }
}

/// Resolves a root-relative, `/`-separated path. The canonical result must
/// stay under the canonical root and outside every `.git` folder.
pub(super) fn locate(root: &Path, value: &str) -> Result<PathBuf, Refusal> {
    let mut path = root.to_path_buf();
    if !value.is_empty() {
        for part in value.split('/') {
            let plain = !matches!(part, "" | "." | ".." | HIDDEN) && !part.contains('\0') && !(cfg!(windows) && part.contains(['\\', ':']));
            if !plain {
                return Err(Refusal::Path);
            }
            path.push(part);
        }
    }
    let path = path.canonicalize().map_err(|_| Refusal::Unavailable)?;
    let inner = path.strip_prefix(root).map_err(|_| Refusal::Outside)?;
    if inner.components().any(|part| matches!(part, Component::Normal(name) if name == HIDDEN)) {
        return Err(Refusal::Unavailable);
    }
    Ok(path)
}

/// Folders first, then by name ignoring case; at most ENTRY_MAX entries.
/// Names that are not UTF-8 cannot be opened by name, so they are only counted.
fn list_dir(path: &Path, active: impl Fn() -> bool) -> io::Result<Listing> {
    let stopped = || io::Error::from(io::ErrorKind::Interrupted);
    if !active() {
        return Err(stopped());
    }
    if !fs::metadata(path)?.is_dir() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // The first ENTRY_MAX in sort order; the heap's top is the last of them.
    let mut found = BinaryHeap::with_capacity(ENTRY_MAX + 1);
    let mut more = 0;
    for (n, entry) in fs::read_dir(path)?.enumerate() {
        if n % CHECK_EVERY == 0 && !active() {
            return Err(stopped());
        }
        let Ok(entry) = entry else {
            more += 1;
            continue;
        };
        let Ok(name) = entry.file_name().into_string() else {
            more += 1;
            continue;
        };
        if name == HIDDEN || save::temporary(&name) {
            continue;
        }
        // A link counts as what it points to; the viewer refuses one that leaves the root when opened.
        let dir = match entry.file_type() {
            Ok(kind) if kind.is_symlink() => fs::metadata(entry.path()).is_ok_and(|meta| meta.is_dir()),
            Ok(kind) => kind.is_dir(),
            Err(_) => false,
        };
        found.push((Reverse(dir), name.to_lowercase(), name));
        if found.len() > ENTRY_MAX {
            found.pop();
            more += 1;
        }
    }
    let mut entries = Vec::with_capacity(found.len());
    for (n, (Reverse(dir), _, name)) in found.into_sorted_vec().into_iter().enumerate() {
        if n % CHECK_EVERY == 0 && !active() {
            return Err(stopped());
        }
        let size = (!dir).then(|| fs::metadata(path.join(&name)).ok().filter(|meta| meta.is_file()).map(|meta| meta.len())).flatten();
        entries.push(Entry { name, dir, size });
    }
    Ok(Listing { entries, more })
}

pub(super) fn text(bytes: &[u8]) -> bool {
    !bytes[..bytes.len().min(BINARY_PROBE)].contains(&0) && std::str::from_utf8(bytes).is_ok()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{ENTRY_MAX, Refusal, list_dir, locate, text};

    #[test]
    fn paths_stay_under_the_root_and_out_of_git() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("src/.git")).unwrap();
        fs::write(root.join("src/a.rs"), "").unwrap();
        assert_eq!(locate(&root, ""), Ok(root.clone()));
        assert_eq!(locate(&root, "src/a.rs"), Ok(root.join("src/a.rs")));
        for bad in ["/etc", "src/../src", "./src", "src//a.rs", "src/", ".git", "src/.git/config", "a\0b"] {
            assert_eq!(locate(&root, bad), Err(Refusal::Path), "{bad:?}");
        }
        assert_eq!(locate(&root, "missing"), Err(Refusal::Unavailable));
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            fs::write(outside.path().join("secret"), "x").unwrap();
            std::os::unix::fs::symlink(outside.path(), root.join("away")).unwrap();
            std::os::unix::fs::symlink(root.join("src/.git"), root.join("git")).unwrap();
            std::os::unix::fs::symlink(root.join("src/a.rs"), root.join("near")).unwrap();
            assert_eq!(locate(&root, "away/secret"), Err(Refusal::Outside));
            assert_eq!(locate(&root, "away"), Err(Refusal::Outside));
            assert_eq!(locate(&root, "git"), Err(Refusal::Unavailable));
            assert_eq!(locate(&root, "near"), Ok(root.join("src/a.rs")));
        }
    }

    #[test]
    fn listing_puts_folders_first_sorts_by_name_and_counts_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("b")).unwrap();
        fs::create_dir(root.join("A")).unwrap();
        fs::create_dir(root.join(".git")).unwrap();
        fs::write(root.join("c.md"), "hi").unwrap();
        fs::write(root.join(".env"), "").unwrap();
        let listing = list_dir(root, || true).unwrap();
        let shown: Vec<_> = listing.entries.iter().map(|e| (e.name.as_str(), e.dir, e.size)).collect();
        assert_eq!(shown, [("A", true, None), ("b", true, None), (".env", false, Some(0)), ("c.md", false, Some(2))]);
        assert_eq!(listing.more, 0);
        assert!(list_dir(&root.join("c.md"), || true).is_err());
        assert!(list_dir(root, || false).is_err());
        // The checks: before reading, then every CHECK_EVERY entries while scanning and again while sizing.
        let calls = std::cell::Cell::new(0);
        let stop_at = |last: usize| {
            calls.set(0);
            list_dir(root, || {
                calls.set(calls.get() + 1);
                calls.get() < last
            })
        };
        assert!(stop_at(4).is_ok());
        assert_eq!(stop_at(3).err().map(|e| e.kind()), Some(std::io::ErrorKind::Interrupted), "a stop after the scan");
        assert_eq!(stop_at(2).err().map(|e| e.kind()), Some(std::io::ErrorKind::Interrupted), "a stop during the scan");

        let many = tempfile::tempdir().unwrap();
        for n in 0..ENTRY_MAX + 5 {
            fs::write(many.path().join(format!("{n:05}")), "").unwrap();
        }
        let listing = list_dir(many.path(), || true).unwrap();
        assert_eq!((listing.entries.len(), listing.more), (ENTRY_MAX, 5));
        assert_eq!(listing.entries.last().unwrap().name, format!("{:05}", ENTRY_MAX - 1));
    }

    #[test]
    fn text_refuses_invalid_utf8_and_an_early_nul() {
        assert!(text(b""));
        assert!(text("é\n".as_bytes()));
        assert!(!text(b"\xff"));
        assert!(!text(b"ELF\0"));
        let mut late = vec![b'a'; super::BINARY_PROBE];
        late.push(0);
        assert!(text(&late));
    }

    #[cfg(unix)]
    #[test]
    fn listing_counts_names_that_are_not_utf8() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        let name = std::ffi::OsStr::from_bytes(b"bad\xff");
        if fs::write(dir.path().join(name), "").is_err() {
            return; // the file system refuses such names
        }
        fs::write(dir.path().join("good"), "").unwrap();
        let listing = list_dir(dir.path(), || true).unwrap();
        assert_eq!((listing.entries.len(), listing.more), (1, 1));
    }
}
