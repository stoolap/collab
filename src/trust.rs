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

//! Repository trust before a member starts. A provider supplies the paths it
//! can load. A digest covers the files we read, not the programs they name
//! or changes between this read and the provider's own read.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write};
use std::fs::{self, Metadata, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::platform::paths::{Paths, canonical, whole};

pub(crate) const FILE: &str = "trust";
pub(crate) const PENDING_FILE: &str = "trust.new";
const VERSION: &str = "v1";
const MAX_FILE: u64 = 256 * 1024;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Key([u8; 32]);

impl fmt::Display for Key {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(out, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl Key {
    fn parse(text: &str) -> Option<Self> {
        let hex = |b| match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            _ => None,
        };
        let pairs: &[[u8; 2]; 32] = text.as_bytes().as_chunks::<2>().0.try_into().ok()?;
        if text.len() != 64 {
            return None;
        }
        let mut bytes = [0; 32];
        for (byte, &[high, low]) in bytes.iter_mut().zip(pairs) {
            *byte = hex(high)? * 16 + hex(low)?;
        }
        Some(Self(bytes))
    }
}

#[derive(Default)]
pub struct Records(BTreeSet<Key>);

impl Records {
    pub fn load(paths: &Paths) -> io::Result<Self> {
        let data = match canonical(&paths.data) {
            Ok(data) => data,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        if data.starts_with(&paths.root) {
            return match data.join(FILE).symlink_metadata() {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
                Ok(_) => Err(invalid("trust records cannot be in the repository")),
                Err(e) => Err(e),
            };
        }
        let Some((_, bytes)) = read(&data, Path::new(FILE), false, false)? else { return Ok(Self::default()) };
        let mut lines = std::str::from_utf8(&bytes).map_err(|_| invalid("invalid trust record"))?.lines();
        if lines.next() != Some(VERSION) {
            return Err(invalid("unknown trust record version"));
        }
        let keys = lines.map(|line| Key::parse(line).ok_or_else(|| invalid("invalid trust record digest"))).collect::<io::Result<_>>()?;
        Ok(Self(keys))
    }

    pub fn contains(&self, key: Key) -> bool {
        self.0.contains(&key)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Store only the digests the person saw. The screen must not re-read
    /// the files and trust a different digest when the person chooses Trust.
    pub fn approve(paths: &Paths, keys: impl IntoIterator<Item = Key>) -> io::Result<()> {
        let mut records = Self::load(paths)?;
        records.0.extend(keys);
        let mut text = format!("{VERSION}\n");
        for key in records.0 {
            let _ = writeln!(text, "{key}");
        }
        if text.len() as u64 > MAX_FILE {
            return Err(invalid("the trust record exceeds 256 KiB"));
        }
        if paths.data.starts_with(&paths.root) {
            return Err(invalid("trust records cannot be in the repository"));
        }
        paths.make_data()?;
        let data = canonical(&paths.data)?;
        if data.starts_with(&paths.root) {
            return Err(invalid("trust records cannot be in the repository"));
        }
        let pending = data.join(PENDING_FILE);
        match fs::remove_file(pending) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        whole(&data.join(FILE), &text)
    }
}

pub struct File {
    /// Relative launcher name for a provider to use when it reads a preview.
    pub name: PathBuf,
    /// Full path as the provider finds it, with no access to the file needed
    /// when the person reads the preview.
    pub path: PathBuf,
    pub bytes: Vec<u8>,
}

pub struct Snapshot {
    pub key: Key,
    pub location: PathBuf,
    pub external: bool,
    pub files: Vec<File>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Blocked {
    NotReviewed,
    Changed,
    Unreadable,
}

impl Blocked {
    pub fn reason(self) -> &'static str {
        match self {
            Self::NotReviewed => "not reviewed",
            Self::Changed => "changed since you trusted it",
            Self::Unreadable => "could not be read",
        }
    }
}

impl fmt::Display for Blocked {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(self.reason())
    }
}

impl std::error::Error for Blocked {}

/// Compare the complete set of sources. Return the approved digests for the
/// local prompt identity, never the source contents or names.
pub(crate) fn decide(paths: &Paths, sources: io::Result<Vec<Snapshot>>) -> Result<Vec<Key>, Blocked> {
    let sources = sources.map_err(|_| Blocked::Unreadable)?;
    let records = Records::load(paths).map_err(|_| Blocked::Unreadable)?;
    let mut keys = Vec::with_capacity(sources.len());
    for snapshot in sources {
        if !records.contains(snapshot.key) {
            return Err(if records.is_empty() { Blocked::NotReviewed } else { Blocked::Changed });
        }
        keys.push(snapshot.key);
    }
    Ok(keys)
}

pub(crate) fn worktrees(paths: &Paths) -> io::Result<BTreeMap<PathBuf, String>> {
    let mut trees = BTreeMap::new();
    let dir = match std::fs::read_dir(paths.data.join("worktrees")) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(trees),
        Err(e) => return Err(e),
    };
    for entry in dir {
        let entry = entry?;
        if let Some(name) = entry.file_name().to_str().filter(|name| crate::names::valid_name(name)) {
            let path = canonical(&entry.path())?;
            if path.metadata()?.is_dir() {
                trees.insert(path, name.to_owned());
            }
        }
    }
    Ok(trees)
}

/// Resolve the common checkout for the standard Git layout. An unfamiliar
/// `.git` pointer is not evidence that there are no shared launchers.
pub(crate) fn checkout(dir: &Path) -> io::Result<Option<PathBuf>> {
    for root in dir.ancestors() {
        let marker = root.join(".git");
        match marker.symlink_metadata() {
            Ok(meta) if meta.is_dir() && !link(&meta) => return Ok(Some(root.to_owned())),
            Ok(_) => {
                let unsupported = || invalid("cannot locate the main checkout for this Git worktree");
                let (_, bytes) = read(root, Path::new(".git"), false, false)?.ok_or_else(unsupported)?;
                let gitdir = std::str::from_utf8(&bytes).ok().and_then(|text| text.trim_end().strip_prefix("gitdir: ")).ok_or_else(unsupported)?;
                let gitdir = canonical(&root.join(gitdir))?;
                let worktrees = gitdir.parent().filter(|path| path.ends_with("worktrees")).ok_or_else(unsupported)?;
                let git = worktrees.parent().filter(|path| path.ends_with(".git")).ok_or_else(unsupported)?;
                let (_, common) = read(&gitdir, Path::new("commondir"), false, false)?.ok_or_else(unsupported)?;
                if !std::str::from_utf8(&common).is_ok_and(|text| text.trim_end() == "../..") {
                    return Err(unsupported());
                }
                return Ok(Some(git.parent().ok_or_else(unsupported)?.to_owned()));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}

/// `None` means no launcher files. An empty file is still a launcher.
/// External snapshots bind their path as well as their content.
pub fn scan<N: AsRef<Path>>(dir: &Path, names: &[N], external: bool) -> io::Result<Option<Snapshot>> {
    let base = canonical(dir).map_err(|e| at_path(dir, e))?;
    let mut digest = Sha256::new();
    let mut files = Vec::new();
    hash(&mut digest, b"collab repository trust v1");
    for name in names {
        let name = name.as_ref();
        if let Some((path, bytes)) = read(&base, name, external, true).map_err(|e| at_path(&base.join(name), e))? {
            hash(&mut digest, name.as_os_str().as_encoded_bytes());
            hash(&mut digest, if external { path.as_os_str().as_encoded_bytes() } else { b"" });
            hash(&mut digest, &bytes);
            files.push(File { name: name.into(), path, bytes });
        }
    }
    Ok((!files.is_empty()).then(|| Snapshot { key: Key(digest.finalize().into()), location: base, external, files }))
}

/// Bind the approval to this checkout and the exact instruction bytes.
pub(crate) fn instructions(dir: &Path, name: &Path) -> io::Result<Option<Snapshot>> {
    let Some((path, bytes)) = read(dir, name, false, true).map_err(|e| at_path(&dir.join(name), e))? else { return Ok(None) };
    let mut digest = Sha256::new();
    hash(&mut digest, b"collab checkout instructions v1");
    hash(&mut digest, path.as_os_str().as_encoded_bytes());
    hash(&mut digest, &bytes);
    let file = File { name: name.into(), path, bytes };
    Ok(Some(Snapshot { key: Key(digest.finalize().into()), location: dir.into(), external: false, files: vec![file] }))
}

/// Where a provider keeps its definitions under a tree.
#[derive(Clone, Copy)]
pub enum Layout {
    /// One directory for each, with this file in it.
    Named(&'static str),
    /// Every `.md` file, in subdirectories too.
    Markdown,
}

/// The definitions under `tree` in `dir` whose front matter may set `key`:
/// such a key can run programs. A file that cannot be read, or whose front
/// matter does not end, may set it. A link out of `dir`, or more than 8
/// levels or 256 entries, fails: what was not seen cannot be trusted.
pub fn definitions(dir: &Path, tree: &Path, layout: Layout, key: &str) -> io::Result<Vec<PathBuf>> {
    let base = canonical(dir)?;
    let mut found = Vec::new();
    if resolve(&base, tree, true)?.is_some() {
        definitions_in(&base, tree, layout, key, 0, &mut 0, &mut found)?;
    }
    found.sort();
    Ok(found)
}

/// How long a scan waits for `git ls-files`.
const GIT_WAIT: Duration = Duration::from_secs(5);
/// The most bytes of paths that `git ls-files` may print.
const GIT_OUTPUT: usize = 1 << 20;

/// The trees `<sub>/<tree>` below `dir` that hold files Git does not
/// ignore, `dir`'s own `<tree>` left out: Claude Code loads a nested
/// `.claude/skills` once a member works on files beside it. Outside a Git
/// repository there are none. A Git error, no answer in 5 seconds or more
/// than 1 MiB of paths fails.
pub fn nested(dir: &Path, tree: &str) -> io::Result<Vec<PathBuf>> {
    nested_stoppable(dir, tree, &|| false)
}

pub(crate) fn nested_stoppable(dir: &Path, tree: &str, stopped: &dyn Fn() -> bool) -> io::Result<Vec<PathBuf>> {
    nested_within(dir, tree, Path::new("git"), GIT_WAIT, stopped)
}

fn nested_within(dir: &Path, tree: &str, git: &Path, wait: Duration, stopped: &dyn Fn() -> bool) -> io::Result<Vec<PathBuf>> {
    if !dir.ancestors().any(|d| d.join(".git").symlink_metadata().is_ok()) {
        return Ok(Vec::new());
    }
    let out = ls_files(dir, git, wait, stopped, &["--cached", "--others", "--exclude-standard", "--", &format!(":(glob)**/{tree}/**")])?;
    let tree = Path::new(tree);
    let mut found = BTreeSet::new();
    for name in out.split(|&b| b == 0).filter(|name| !name.is_empty()) {
        let name = std::str::from_utf8(name).map_err(|_| io::Error::other("git ls-files returned a path that is not UTF-8"))?;
        let mut prefix = PathBuf::new();
        for part in Path::new(name).components() {
            prefix.push(part);
            if prefix.ends_with(tree) && prefix != tree {
                found.insert(prefix.clone());
            }
        }
    }
    Ok(found.into_iter().collect())
}

pub(crate) fn tracked(dir: &Path, name: &str, stopped: &dyn Fn() -> bool) -> io::Result<bool> {
    ls_files(dir, Path::new("git"), GIT_WAIT, stopped, &["--cached", "--", name]).map(|out| !out.is_empty())
}

fn ls_files(dir: &Path, git: &Path, wait: Duration, stopped: &dyn Fn() -> bool, args: &[&str]) -> io::Result<Vec<u8>> {
    let failed_as = |kind, why: String| io::Error::new(kind, format!("git ls-files failed: {why}"));
    let failed = |why| failed_as(io::ErrorKind::Other, why);
    let end = Instant::now() + wait;
    let cancelled = || stopped() || Instant::now() >= end;
    if git == Path::new("git") && !crate::platform::git::apple_tools_available(&cancelled) {
        if stopped() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "Collab startup stopped."));
        }
        return Err(failed("Git is not available. Install the Apple command line tools.".into()));
    }
    let mut stderr = tempfile::tempfile()?;
    let mut cmd = std::process::Command::new(git);
    for var in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR", "GIT_OBJECT_DIRECTORY", "GIT_NAMESPACE"] {
        cmd.env_remove(var);
    }
    cmd.arg("-C").arg(dir).args(["-c", "core.fsmonitor=false", "ls-files", "-z"]).args(args);
    cmd.env("GIT_TERMINAL_PROMPT", "0").stderr(stderr.try_clone()?);
    let ran = crate::platform::proc::run_command_capped(&mut cmd, &cancelled, Duration::from_millis(2), GIT_OUTPUT)?;
    if stopped() {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "Collab startup stopped."));
    }
    let Some((out, status)) = ran else { return Err(failed_as(io::ErrorKind::TimedOut, format!("no answer in {wait:?}"))) };
    if !status.success() {
        stderr.seek(SeekFrom::Start(0))?;
        let mut said = Vec::new();
        stderr.take(4096).read_to_end(&mut said)?;
        let said = String::from_utf8_lossy(&said);
        let line = said.lines().map(str::trim).find(|line| !line.is_empty());
        return Err(failed(line.map_or_else(|| status.to_string(), one_line)));
    }
    if out.more > 0 || out.cut {
        return Err(failed_as(io::ErrorKind::FileTooLarge, "more than 1 MiB of paths".to_owned()));
    }
    Ok(out.kept)
}

/// Text another program wrote, safe for one line: control and direction
/// characters escaped, at most 200 bytes.
fn one_line(text: &str) -> String {
    let mut line = String::new();
    for c in text.chars() {
        if c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
            line.extend(c.escape_unicode());
        } else {
            line.push(c);
        }
        if line.len() > 200 {
            line.truncate(line.floor_char_boundary(200));
            line.push('…');
            break;
        }
    }
    line
}

fn definitions_in(base: &Path, name: &Path, layout: Layout, key: &str, depth: u8, entries: &mut usize, found: &mut Vec<PathBuf>) -> io::Result<()> {
    if depth > 8 {
        return Err(invalid("a definitions tree exceeds 8 directory levels or contains a link cycle"));
    }
    let absent = || invalid("a definition disappeared during the trust check");
    let dir = resolve(base, name, true)?.ok_or_else(absent)?;
    if !dir.metadata()?.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        *entries += 1;
        if *entries > 256 {
            return Err(invalid("a definitions tree exceeds 256 entries"));
        }
        let name = name.join(entry?.file_name());
        let directory = resolve(base, &name, true)?.ok_or_else(absent)?.metadata()?.is_dir();
        let file = match (layout, directory) {
            (Layout::Named(file), true) => name.join(file),
            (Layout::Markdown, true) => {
                definitions_in(base, &name, layout, key, depth + 1, entries, found)?;
                continue;
            }
            (Layout::Markdown, false) if name.extension().is_some_and(|e| e == "md") => name,
            _ => continue,
        };
        let sets = match read(base, &file, false, true) {
            Ok(Some((_, bytes))) => front_matter_has(&bytes, key),
            Ok(None) => false,
            Err(_) => true,
        };
        if sets {
            found.push(file);
        }
    }
    Ok(())
}

/// The front matter, between a first line `---` and the next, has `key`
/// as a key: the word, quoted or not, then `:`, at any depth; text that is
/// no UTF-8 or front matter with no end may have it. No front matter has
/// nothing.
fn front_matter_has(bytes: &[u8], key: &str) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else { return true };
    let mut lines = text.strip_prefix('\u{feff}').unwrap_or(text).lines().skip_while(|l| l.trim().is_empty());
    if lines.next().map(str::trim_end) != Some("---") {
        return false;
    }
    for line in lines {
        if line.trim_end() == "---" {
            return false;
        }
        if line.match_indices(key).any(|(at, _)| line[at + key.len()..].trim_start_matches(['"', '\'']).trim_start().starts_with(':')) {
            return true;
        }
    }
    true
}

/// A launcher tree can contain executable files as well as definitions. Hash
/// all its files, including names, and bound the directory walk itself.
pub fn scan_tree(dir: &Path, name: &Path) -> io::Result<Option<Snapshot>> {
    let base = canonical(dir)?;
    let Some(tree) = resolve(&base, name, true)? else { return Ok(None) };
    if !tree.symlink_metadata()?.is_dir() {
        return Err(invalid("the plugins path is not a directory"));
    }
    let mut seen = Tree { base: &base, root: &tree, files: Vec::new(), dirs: Vec::new(), entries: 0, bytes: 0 };
    seen.walk(name, 0)?;
    seen.files.sort_by(|a, b| a.name.cmp(&b.name));
    seen.dirs.sort();
    let mut digest = Sha256::new();
    hash(&mut digest, b"collab repository trust tree v1");
    hash(&mut digest, name.as_os_str().as_encoded_bytes());
    for dir in seen.dirs {
        hash(&mut digest, b"dir");
        hash(&mut digest, dir.as_os_str().as_encoded_bytes());
    }
    for file in &seen.files {
        hash(&mut digest, b"file");
        hash(&mut digest, file.name.as_os_str().as_encoded_bytes());
        hash(&mut digest, &file.bytes);
    }
    Ok(Some(Snapshot { key: Key(digest.finalize().into()), location: base.join(name), external: false, files: seen.files }))
}

struct Tree<'a> {
    base: &'a Path,
    root: &'a Path,
    files: Vec<File>,
    dirs: Vec<PathBuf>,
    entries: usize,
    bytes: usize,
}

impl Tree<'_> {
    fn walk(&mut self, name: &Path, depth: u8) -> io::Result<()> {
        if depth > 8 {
            return Err(invalid("the plugins tree exceeds 8 directory levels or contains a link cycle"));
        }
        let absent = || invalid("a plugins entry disappeared during the trust check");
        let dir = resolve(self.base, name, true)?.ok_or_else(absent)?;
        self.dirs.push(name.to_owned());
        for entry in fs::read_dir(dir)? {
            self.entries += 1;
            if self.entries > 256 {
                return Err(invalid("the plugins tree exceeds 256 entries"));
            }
            let name = name.join(entry?.file_name());
            let resolved = resolve(self.base, &name, true)?.ok_or_else(absent)?;
            let child = resolved.strip_prefix(self.root).map_err(|_| invalid("a plugin link leaves the plugins tree"))?;
            if resolved.symlink_metadata()?.is_dir() {
                self.walk(&name, depth + 1)?;
            } else {
                let (_, bytes) = read(self.root, child, false, false)?.ok_or_else(absent)?;
                self.bytes += bytes.len();
                if self.bytes > 2 * 1024 * 1024 {
                    return Err(invalid("the plugins tree exceeds 2 MiB"));
                }
                let path = self.base.join(&name);
                self.files.push(File { name, path, bytes });
            }
        }
        Ok(())
    }
}

fn hash(digest: &mut Sha256, bytes: &[u8]) {
    digest.update((bytes.len() as u64).to_be_bytes());
    digest.update(bytes);
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn at_path(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}

/// Resolve links in each component. A dangling link is not an absent file.
fn resolve(base: &Path, name: &Path, links: bool) -> io::Result<Option<PathBuf>> {
    let mut path = base.to_path_buf();
    for component in name.components() {
        let Component::Normal(part) = component else { return Err(invalid("invalid launcher path")) };
        path.push(part);
        let meta = match path.symlink_metadata() {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        if link(&meta) {
            if !links {
                return Err(invalid("the trust record is a link"));
            }
            path = canonical(&path)?;
            if !path.starts_with(base) {
                return Err(invalid("a launcher link leaves its directory"));
            }
        }
    }
    Ok(Some(path))
}

/// Limit the open file even if it grows after the size check. Do not wait
/// for a FIFO swapped in at open. The base is already canonical.
fn read(base: &Path, name: &Path, external: bool, links: bool) -> io::Result<Option<(PathBuf, Vec<u8>)>> {
    let Some(path) = resolve(base, name, links)? else { return Ok(None) };
    let before = path.symlink_metadata()?;
    regular(&before)?;
    if external {
        owner(&base.metadata()?)?;
        owner(&path.parent().ok_or_else(|| invalid("a launcher has no directory"))?.metadata()?)?;
    }
    use crate::platform::files::{nonblocking_no_follow, open_reparse_point, unix_id};
    let file = open_reparse_point(nonblocking_no_follow(OpenOptions::new().read(true))).open(&path)?;
    let after = file.metadata()?;
    regular(&after)?;
    if unix_id(&before) != unix_id(&after) {
        return Err(invalid("a launcher changed while it was opened"));
    }
    if external {
        owner(&after)?;
    }
    let mut bytes = Vec::with_capacity(after.len() as usize);
    file.take(MAX_FILE + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(invalid("a launcher or trust record exceeds 256 KiB"));
    }
    Ok(Some((base.join(name), bytes)))
}

fn regular(meta: &Metadata) -> io::Result<()> {
    if !meta.is_file() || link(meta) {
        return Err(invalid("a launcher or trust record is not a regular file"));
    }
    if meta.len() > MAX_FILE {
        return Err(invalid("a launcher or trust record exceeds 256 KiB"));
    }
    Ok(())
}

fn link(meta: &Metadata) -> bool {
    crate::platform::files::is_link(meta)
}

fn owner(meta: &Metadata) -> io::Result<()> {
    use crate::platform::files::{has_mode_bits, owned_by_euid};
    if owned_by_euid(meta) && !has_mode_bits(meta, 0o022) {
        return Ok(());
    }
    Err(invalid("an external launcher or its directory is not private to the person"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAUNCHERS: &[&str] = &[".mcp.json", ".claude/settings.json"];

    /// A Git that hangs gives up after the wait, its process group gone;
    /// one that fails says why on one bounded line, its control and
    /// direction characters escaped.
    #[cfg(unix)]
    #[test]
    fn a_hung_or_failing_git_fails_the_nested_scan_in_bounds() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        let fake = |name: &str, script: &str| {
            let path = tmp.path().join(name);
            fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            path
        };
        let hung = fake("hung", "sleep 30");
        let start = Instant::now();
        let e = nested_within(&repo, ".claude/skills", &hung, Duration::from_millis(300), &|| false).unwrap_err();
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
        assert_eq!((e.kind(), e.to_string()), (io::ErrorKind::TimedOut, "git ls-files failed: no answer in 300ms".to_owned()));
        let long = "x".repeat(300);
        let failing = fake("failing", &format!("printf '\\n  fatal: bad\\033[31m \\342\\200\\256 {long}\\nsecond line\\n' >&2; exit 128"));
        let e = nested_within(&repo, ".claude/skills", &failing, GIT_WAIT, &|| false).unwrap_err().to_string();
        let shown = e.strip_prefix("git ls-files failed: fatal: bad\\u{1b}[31m \\u{202e} xxx").unwrap();
        assert!(shown.ends_with('…') && !shown.contains("second") && e.len() < 240, "{e}");
        let big = fake("big", "head -c 1100000 /dev/zero | tr '\\0' a");
        let e = nested_within(&repo, ".claude/skills", &big, GIT_WAIT, &|| false).unwrap_err();
        assert_eq!((e.kind(), e.to_string()), (io::ErrorKind::FileTooLarge, "git ls-files failed: more than 1 MiB of paths".to_owned()));
    }

    #[cfg(unix)]
    #[test]
    fn stop_prevents_or_ends_the_nested_git_scan() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        let git = tmp.path().join("git");
        fs::write(&git, "#!/bin/sh\nprintf '%s\\n' \"$$\" > \"$2/started\"\nexec sleep 30\n").unwrap();
        fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).unwrap();
        let started = repo.join("started");
        let scan = |stopped| nested_within(&repo, ".claude/skills", &git, GIT_WAIT, stopped);
        assert_eq!(scan(&|| true).unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert!(!started.exists());

        let pid = || fs::read_to_string(&started).ok().and_then(|s| s.trim().parse::<u32>().ok());
        let start = Instant::now();
        assert_eq!(scan(&|| pid().is_some()).unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert!(start.elapsed() < GIT_WAIT);
        assert!(!crate::platform::proc::group_left(pid().unwrap()));
    }

    #[test]
    fn trust_records_match_the_seen_bytes_and_are_not_read_from_a_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonical(tmp.path()).unwrap().join("repo");
        let mut paths = Paths::new(root.clone(), tmp.path().join("sock"));
        fs::create_dir(&root).unwrap();
        assert!(scan(&root, LAUNCHERS, false).unwrap().is_none());
        fs::write(root.join(".mcp.json"), "").unwrap();
        let empty = scan(&root, LAUNCHERS, false).unwrap().unwrap().key;
        fs::write(root.join(".mcp.json"), "{}").unwrap();
        let seen = scan(&root, LAUNCHERS, false).unwrap().unwrap();
        assert_ne!(empty, seen.key);
        assert_eq!(seen.files[0].bytes, b"{}");
        fs::create_dir(&paths.data).unwrap();
        fs::write(paths.data.join(FILE), format!("{VERSION}\n{}\n", seen.key)).unwrap();
        assert!(Records::load(&paths).is_err());
        assert!(Records::approve(&paths, [seen.key]).is_err());
        paths.data = tmp.path().join("data");
        assert!(Records::load(&paths).unwrap().is_empty());
        fs::write(root.join(".mcp.json"), "{ } ").unwrap();
        let changed = scan(&root, LAUNCHERS, false).unwrap().unwrap().key;
        Records::approve(&paths, [seen.key]).unwrap();
        assert!(!paths.data.join(PENDING_FILE).exists());
        let records = Records::load(&paths).unwrap();
        assert!(records.contains(seen.key));
        assert!(!records.contains(changed));
        fs::write(paths.data.join(FILE), format!("v2\n{}\n", changed)).unwrap();
        assert!(Records::load(&paths).is_err());
        fs::write(paths.data.join(FILE), "v1\nnot-a-digest\n").unwrap();
        assert!(Records::load(&paths).is_err());
    }

    #[test]
    fn trust_rejects_large_and_non_regular_sources() {
        let tmp = tempfile::tempdir().unwrap();
        let at = tmp.path().join(".mcp.json");
        fs::create_dir(&at).unwrap();
        assert!(scan(tmp.path(), LAUNCHERS, false).is_err());
        fs::remove_dir(&at).unwrap();
        fs::File::create(&at).unwrap().set_len(MAX_FILE + 1).unwrap();
        assert!(scan(tmp.path(), LAUNCHERS, false).is_err());
    }

    #[test]
    fn plugin_tree_hashes_relative_names_and_contents_with_a_bounded_walk() {
        let tmp = tempfile::tempdir().unwrap();
        let name = Path::new(".agents/plugins");
        let plugins = tmp.path().join(name);
        assert!(scan_tree(tmp.path(), name).unwrap().is_none());
        let left = plugins.join("a");
        let right = plugins.join("b");
        fs::create_dir_all(&left).unwrap();
        fs::create_dir_all(&right).unwrap();
        fs::write(right.join("hooks.json"), "{}").unwrap();
        fs::write(left.join("plugin.json"), "{}").unwrap();
        let seen = scan_tree(tmp.path(), name).unwrap().unwrap();
        assert_eq!(seen.files.iter().map(|file| file.name.as_path()).collect::<Vec<_>>(), [name.join("a/plugin.json"), name.join("b/hooks.json")]);
        fs::rename(left.join("plugin.json"), left.join("other.json")).unwrap();
        assert_ne!(scan_tree(tmp.path(), name).unwrap().unwrap().key, seen.key);
        let deep = plugins.join("0/1/2/3/4/5/6/7/8");
        fs::create_dir_all(&deep).unwrap();
        assert!(scan_tree(tmp.path(), name).err().unwrap().to_string().contains("8 directory levels"));
        fs::remove_dir_all(plugins.join("0")).unwrap();
        for i in 0..257 {
            fs::write(plugins.join(i.to_string()), "").unwrap();
        }
        assert!(scan_tree(tmp.path(), name).err().unwrap().to_string().contains("256 entries"));
    }

    #[cfg(unix)]
    #[test]
    fn trust_rejects_fifos_and_links_that_escape_or_have_no_target() {
        use std::ffi::CString;
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let fifo = CString::new(dir.join(".mcp.json").as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: path is a live, NUL-terminated temporary path.
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        assert!(scan(dir, LAUNCHERS, false).is_err());
        fs::remove_file(dir.join(".mcp.json")).unwrap();
        symlink("missing.json", dir.join(".mcp.json")).unwrap();
        assert!(scan(dir, LAUNCHERS, false).is_err());
        fs::write(dir.join("missing.json"), "{}").unwrap();
        assert!(scan(dir, LAUNCHERS, false).unwrap().is_some());
        symlink(outside.path(), dir.join(".claude")).unwrap();
        assert!(scan(dir, LAUNCHERS, false).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn trust_binds_external_files_to_their_path_and_requires_private_ownership() {
        use std::os::unix::fs::PermissionsExt;
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        for dir in [&a, &b] {
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
            let path = dir.path().join(".mcp.json");
            fs::write(&path, "{}").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let key = |dir, external| scan(dir, LAUNCHERS, external).unwrap().unwrap().key;
        assert_eq!(key(a.path(), false), key(b.path(), false));
        assert_ne!(key(a.path(), true), key(b.path(), true));
        fs::set_permissions(a.path(), fs::Permissions::from_mode(0o777)).unwrap();
        assert!(scan(a.path(), LAUNCHERS, true).is_err());
    }
}
