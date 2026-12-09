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

//! Byte-only part of Move Lines. Its caller holds the worktree edit lock,
//! checks permissions, and gives it a private marker path outside the tree.

use std::fs::{self, File, Permissions};
use std::io::{self, Read, Write};
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

const MAX_FILE: u64 = 16 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Move {
    source: PathBuf,
    first: usize,
    last: usize,
    first_text: String,
    last_text: String,
    target: PathBuf,
    at: At,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum At {
    End,
    After { line: usize, text: String },
}

struct Text {
    bytes: Vec<u8>,
    permissions: Permissions,
}

fn check_path(root: &Path, rel: &Path) -> io::Result<PathBuf> {
    let mut path = root.to_path_buf();
    let mut parts = rel.components().peekable();
    if parts.peek().is_none() || rel.is_absolute() || !root.is_dir() {
        return Err(io::Error::other("Use a file path relative to the worktree."));
    }
    while let Some(part) = parts.next() {
        let Component::Normal(part) = part else { return Err(io::Error::other("Use a file path relative to the worktree without '..'.")) };
        path.push(part);
        let leaf = parts.peek().is_none();
        match fs::symlink_metadata(&path) {
            Ok(m) if !link(&m) && if leaf { m.is_file() } else { m.is_dir() } => {}
            Err(e) if leaf && e.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(io::Error::other(format!("Not a regular worktree path: {}.", rel.display()))),
        }
    }
    Ok(path)
}

fn link(m: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        if m.file_attributes() & REPARSE_POINT != 0 {
            return true;
        }
    }
    m.file_type().is_symlink()
}

fn aliases(source: &Path, target: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let (a, b) = (fs::metadata(source)?, fs::metadata(target)?);
        Ok((a.dev(), a.ino()) == (b.dev(), b.ino()))
    }
    #[cfg(not(unix))]
    Ok(source.canonicalize()? == target.canonicalize()?)
}

fn read(root: &Path, rel: &Path) -> io::Result<Option<Text>> {
    let path = check_path(root, rel)?;
    let f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let permissions = f.metadata()?.permissions();
    let mut bytes = Vec::new();
    f.take(MAX_FILE + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(io::Error::other(format!("File is larger than 16 MiB: {}.", rel.display())));
    }
    Ok(Some(Text { bytes, permissions }))
}

fn guard(bytes: &[u8], path: &Path, number: usize, text: &str) -> io::Result<Range<usize>> {
    let mut start = 0;
    for (i, line) in bytes.split_inclusive(|&b| b == b'\n').enumerate() {
        if i + 1 == number {
            let content = line.strip_suffix(b"\n").map_or(line, |s| s.strip_suffix(b"\r").unwrap_or(s));
            if text.as_bytes() == content {
                return Ok(start..start + line.len());
            }
            let shown = String::from_utf8_lossy(&content[..content.len().min(512)]);
            let more = if content.len() > 512 { " (first 512 bytes)" } else { "" };
            return Err(io::Error::other(format!("{}:{number} has {shown:?}{more}. Read the file again.", path.display())));
        }
        start += line.len();
    }
    Err(io::Error::other(format!("{} has no line {number}.", path.display())))
}

fn stopped(stop: &AtomicBool) -> io::Result<()> {
    if stop.load(Ordering::Relaxed) { Err(io::Error::other("The person stopped the move.")) } else { Ok(()) }
}

fn parent(path: &Path) -> io::Result<&Path> {
    path.parent().filter(|p| !p.as_os_str().is_empty()).ok_or_else(|| io::Error::other("Missing parent directory."))
}

fn stage(path: &Path, bytes: &[u8], mode: Option<&Permissions>) -> io::Result<NamedTempFile> {
    let mut temp = NamedTempFile::new_in(parent(path)?)?;
    temp.write_all(bytes)?;
    if let Some(mode) = mode {
        temp.as_file().set_permissions(mode.clone())?;
    }
    temp.as_file().sync_all()?;
    Ok(temp)
}

fn sync_parent(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(parent(path)?)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

type Hash = [u8; 32];

fn hash(bytes: &[u8]) -> Hash {
    Sha256::digest(bytes).into()
}

fn fingerprint(text: &Option<Text>) -> Option<Hash> {
    text.as_ref().map(|t| hash(&t.bytes))
}

fn unchanged(root: &Path, path: &Path, before: Option<Hash>) -> io::Result<()> {
    if fingerprint(&read(root, path)?) != before {
        return Err(io::Error::other(format!("{} changed. Read the file again.", path.display())));
    }
    Ok(())
}

/// The target is installed first. If it is still the old target, no cut
/// went through. Otherwise cut the source only if both fingerprints agree.
#[derive(Serialize, Deserialize)]
struct Pending {
    source: PathBuf,
    target: PathBuf,
    cut: Range<usize>,
    source_before: Hash,
    source_after: Hash,
    target_before: Option<Hash>,
    target_after: Hash,
}

fn clear(marker: &Path) -> io::Result<()> {
    fs::remove_file(marker)?;
    sync_parent(marker)
}

pub(crate) fn recover(root: &Path, marker: &Path) -> io::Result<()> {
    finish(root, marker, false)
}

fn finish(root: &Path, marker: &Path, installed: bool) -> io::Result<()> {
    let record = match fs::read(marker) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let p: Pending = serde_json::from_slice(&record)?;
    let target = fingerprint(&read(root, &p.target)?);
    if !installed && target == p.target_before {
        if fingerprint(&read(root, &p.source)?) != Some(p.source_before) {
            return Err(io::Error::other(format!(
                "Cannot finish the move: {} changed and {} has its old contents. The move record remains.",
                p.source.display(),
                p.target.display()
            )));
        }
        return clear(marker);
    }
    if target != Some(p.target_after) {
        return Err(io::Error::other(format!("Cannot finish the move: {} changed. The move record remains.", p.target.display())));
    }
    // A process can stop after the target rename but before its directory sync.
    sync_parent(&check_path(root, &p.target)?)?;
    let mut source = read(root, &p.source)?.ok_or_else(|| io::Error::other("The move source is missing. The move record remains."))?;
    let before = hash(&source.bytes);
    if before != p.source_after {
        if before != p.source_before || source.bytes.get(p.cut.clone()).is_none() {
            return Err(io::Error::other(format!("Cannot finish the move: {} changed. The move record remains.", p.source.display())));
        }
        source.bytes.drain(p.cut);
        if hash(&source.bytes) != p.source_after {
            return Err(io::Error::other("The move record does not match the source."));
        }
        let path = check_path(root, &p.source)?;
        let temp = stage(&path, &source.bytes, Some(&source.permissions))?;
        unchanged(root, &p.target, Some(p.target_after))?;
        unchanged(root, &p.source, Some(p.source_before))?;
        temp.persist(&path)?;
    }
    sync_parent(&check_path(root, &p.source)?)?;
    clear(marker)
}

pub(crate) fn run(root: &Path, marker: &Path, m: &Move, stop: &AtomicBool) -> io::Result<String> {
    move_on(root, marker, m, stop, |_| {})
}

enum Point {
    Staged,
    TargetInstalled,
}

fn move_on(root: &Path, marker: &Path, m: &Move, stop: &AtomicBool, mut at: impl FnMut(Point)) -> io::Result<String> {
    stopped(stop)?;
    recover(root, marker)?;
    let source = read(root, &m.source)?.ok_or_else(|| io::Error::other(format!("No source file: {}.", m.source.display())))?;
    if m.first == 0 || m.last < m.first {
        return Err(io::Error::other("Use a non-empty range of line numbers, starting at one."));
    }
    let first = guard(&source.bytes, &m.source, m.first, &m.first_text)?;
    let last = guard(&source.bytes, &m.source, m.last, &m.last_text)?;
    let cut = first.start..last.end;
    let path = check_path(root, &m.target)?;
    let source_path = check_path(root, &m.source)?;
    let same = source_path == path;
    let target = if same { None } else { read(root, &m.target)? };
    if target.is_some() && aliases(&source_path, &path)? {
        return Err(io::Error::other("Source and target name the same file. Use the same path for both."));
    }
    let bytes = if same { &source.bytes[..] } else { target.as_ref().map_or(&[][..], |t| &t.bytes) };
    if !same && target.is_none() && cut.len() == source.bytes.len() {
        return Err(io::Error::other("To move a whole file to a new path, use git mv or Move to."));
    }
    let insert = match &m.at {
        At::End => bytes.len(),
        At::After { line, text } => guard(bytes, &m.target, *line, text)?.end,
    };
    if same && (cut.start..=cut.end).contains(&insert) {
        return Err(io::Error::other("The insertion point overlaps the move range."));
    }
    let block = &source.bytes[cut.clone()];
    if (insert != 0 && bytes[insert - 1] != b'\n') || (insert != bytes.len() && block.last() != Some(&b'\n')) {
        return Err(io::Error::other("This move needs a new line separator. No file changed."));
    }
    let mut rest = source.bytes.clone();
    rest.drain(cut.clone());
    let (mut output, place) = if same { (rest.clone(), if insert > cut.end { insert - cut.len() } else { insert }) } else { (bytes.to_vec(), insert) };
    let new_first = 1 + output[..place].iter().filter(|&&b| b == b'\n').count();
    let count = m.last - m.first + 1;
    output.splice(place..place, block.iter().copied());
    if output.len() as u64 > MAX_FILE {
        return Err(io::Error::other("The target would be larger than 16 MiB."));
    }
    let mode = if same { Some(&source.permissions) } else { target.as_ref().map(|t| &t.permissions) };
    let temp = stage(&path, &output, mode)?;
    let source_before = hash(&source.bytes);
    let target_before = fingerprint(&target);
    at(Point::Staged);
    stopped(stop)?;
    if same {
        unchanged(root, &m.source, Some(source_before))?;
        stopped(stop)?;
        temp.persist(&path)?;
        sync_parent(&path)?;
    } else {
        let p = Pending {
            source: m.source.clone(),
            target: m.target.clone(),
            cut,
            source_before,
            source_after: hash(&rest),
            target_before,
            target_after: hash(&output),
        };
        unchanged(root, &m.source, Some(source_before))?;
        unchanged(root, &m.target, target_before)?;
        let record = stage(marker, &serde_json::to_vec(&p)?, None)?;
        record.persist_noclobber(marker)?;
        sync_parent(marker)?;
        let ready = unchanged(root, &m.source, Some(source_before)).and_then(|()| unchanged(root, &m.target, target_before)).and_then(|()| stopped(stop));
        if let Err(e) = ready {
            clear(marker)?;
            return Err(e);
        }
        if target.is_some() {
            temp.persist(&path)?;
        } else {
            temp.persist_noclobber(&path)?;
        }
        at(Point::TargetInstalled);
        finish(root, marker, true)?;
    }
    Ok(format!("Moved {count} lines from {} to {}:{}–{}.", m.source.display(), m.target.display(), new_first, new_first + count - 1))
}

#[cfg(test)]
mod tests;
