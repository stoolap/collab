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

//! The compiled dependencies of a project, kept on disk. A member's cargo
//! target goes from the memory disk once its work merged; its next one is
//! filled from here, so cargo compiles only the project's own crates.
//!
//! The archive holds units of crates from outside the repository only: a
//! unit of the project's own crates could give one branch the binary of
//! another. Cargo's fingerprints decide what is fresh, so an old archive
//! costs a build some time and never gives it a wrong output.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use super::builds::CLEAN_BUILD;
use super::checks::{End, run_limited};
use crate::platform::files::{file_text, read_file};
use crate::platform::scratch::{bytes, size};

/// A directory of a cargo target that has an archive of its own.
pub(super) struct Root {
    pub(super) name: &'static str,
    /// Where the archive is, under the group's archive directory.
    pub(super) folder: &'static [&'static str],
    /// The most the archive takes unpacked: each working member that gets
    /// it holds that much of the memory disk.
    limit: u64,
    /// Whether it holds the packages of the lock files one directory below
    /// the project's too (collab's desktop application has its own).
    nested: bool,
}

/// `cargo build`, `clippy` and `nextest` build here. Collab's own took
/// 873 MiB on 24 December.
pub(super) const DEBUG: Root = Root { name: "debug", folder: &[], limit: 2 << 30, nested: false };

/// Release builds and packages. Collab's own took 1670 MiB on 24 December,
/// half of it for the desktop application.
pub(super) const RELEASE: Root = Root { name: "release", folder: &["release"], limit: 3 << 30, nested: true };

impl Root {
    /// The list in an archive: its own file name, then each unit it holds.
    fn list(&self) -> String {
        format!("collab-archive-{}", self.name)
    }

    /// Whether cargo built in this root of `built`: a build leaves more
    /// there than the units a fill puts there.
    pub(super) fn used(&self, built: &Path) -> bool {
        names(&built.join(self.name)).iter().any(|n| n != UNITS)
    }
}

/// How long `tar` or `rustc` may take: a full archive takes seconds.
const TOOL_LIMIT: Duration = Duration::from_secs(60);

/// Where cargo keeps the units of a target's root (`debug`), as
/// `PACKAGE/HASH`. An older cargo has another layout there, and then no
/// unit is found.
const UNITS: &str = "build";

const TAG: &str = "CACHEDIR.TAG";
const SUFFIX: &str = ".tar.zst";
const PARTIAL: &str = ".new-";

/// Removes what a crash left of an archive that was being written.
pub(super) fn remove_partials(dir: &Path) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.file_name().to_str().is_some_and(|f| f.starts_with(PARTIAL)) {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// The name a target has while it is archived: no build writes there.
pub(super) fn packing(target: &Path) -> PathBuf {
    target.with_extension("pack")
}

/// The build a target is unpacked in before it takes the target's name.
pub(super) fn filling(target: &Path) -> PathBuf {
    target.with_extension("fill")
}

/// What an archive's file name says: the compiler, the lock file and the
/// bytes its files take unpacked.
#[derive(Clone, Debug, PartialEq)]
struct Name {
    rustc: String,
    lock: String,
    unpacked: u64,
}

impl Name {
    fn parse(file: &str) -> Option<Self> {
        let mut parts = file.strip_suffix(SUFFIX)?.split('-');
        let (rustc, lock, unpacked) = (parts.next()?, parts.next()?, parts.next()?);
        let hash = |s: &str| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit());
        let name = (hash(rustc) && hash(lock)).then(|| Some(Self { rustc: rustc.into(), lock: lock.into(), unpacked: unpacked.parse().ok()? }))??;
        // the one way to write it: `file` finds it again
        (name.file() == file).then_some(name)
    }

    fn file(&self) -> String {
        format!("{}-{}-{}{SUFFIX}", self.rustc, self.lock, self.unpacked)
    }
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))[..16].to_owned()
}

/// The archive in `dir`: the newest, when a crash left two.
fn current(dir: &Path) -> Option<Name> {
    let entries = fs::read_dir(dir).ok()?.flatten();
    entries
        .filter_map(|e| Some((e.metadata().ok().filter(|m| m.is_file())?.modified().ok()?, Name::parse(e.file_name().to_str()?)?)))
        .max_by_key(|(at, _)| *at)
        .map(|(_, name)| name)
}

/// The hash of the compiler that builds in `tree`.
fn compiler(tree: &Path, stop: &dyn Fn() -> bool) -> Option<String> {
    let (end, text) = run_limited(Command::new("rustc").arg("-V").current_dir(tree), TOOL_LIMIT, stop).ok()?;
    let version = text.lines().find(|l| l.starts_with("rustc "))?;
    matches!(end, End::Exit(s) if s.success()).then(|| hash(version.as_bytes()))
}

/// The lock files whose packages the archive of `root` holds, as one text:
/// None without one at the top of `tree`. A damaged one is an error: its own
/// crates would not be known as the project's.
fn lock_text(tree: &Path, root: &Root) -> Result<Option<String>, String> {
    let top = tree.join("Cargo.lock");
    let Ok(mut text) = fs::read_to_string(&top) else { return Ok(None) };
    if !whole(&text) {
        return Err(format!("{} is not a lock file", top.display()));
    }
    if !root.nested {
        return Ok(Some(text));
    }
    let entries = fs::read_dir(tree).and_then(Iterator::collect::<io::Result<Vec<_>>>).map_err(|e| format!("{}: {e}", tree.display()))?;
    let mut locks: Vec<_> = entries.iter().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path().join("Cargo.lock")).collect();
    locks.sort();
    for path in locks {
        let bytes = match read_file(&path) {
            Ok((_, bytes)) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let own = String::from_utf8(bytes).ok().filter(|t| whole(t)).ok_or_else(|| format!("{} is not a lock file", path.display()))?;
        text.push('\n');
        text.push_str(&own);
    }
    Ok(Some(text))
}

/// Whether `lock` lists packages and each has one valid name.
fn whole(lock: &str) -> bool {
    let mut packages = packages(lock).peekable();
    packages.peek().is_some() && packages.all(|p| p.is_some())
}

/// Each package of lock file `lock`: its name, and whether it has a source.
/// None for one without exactly one name that cargo allows: the name becomes
/// a part of a path, so an empty one or `..` must not pass.
fn packages(lock: &str) -> impl Iterator<Item = Option<(&str, bool)>> {
    lock.split("[[package]]").skip(1).map(|text| {
        // another table can follow the last package: `[[patch.unused]]` has
        // a name and a source too
        let lines = || text.lines().take_while(|l| !l.starts_with('['));
        let mut names = lines().filter_map(|l| l.strip_prefix("name = "));
        let name = names.next()?.strip_prefix('"')?.strip_suffix('"')?;
        let valid = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_');
        let source = lines().any(|l| l.strip_prefix("source = \"").is_some_and(|s| s.ends_with('"')));
        (valid && names.next().is_none()).then_some((name, source))
    })
}

/// The packages of lock file `lock` that come from outside the repository.
/// A workspace crate or a path dependency has no source there; a name that
/// both kinds use is left out.
fn outside(lock: &str) -> BTreeSet<&str> {
    let (mut all, mut own) = (BTreeSet::new(), BTreeSet::new());
    for (name, source) in packages(lock).flatten() {
        if source { &mut all } else { &mut own }.insert(name);
    }
    all.retain(|name| !own.contains(name));
    all
}

/// The units of `packages` in `root` of build `built`, as `PACKAGE/HASH`.
fn units(built: &Path, root: &str, packages: &BTreeSet<&str>) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for package in packages {
        for unit in fs::read_dir(built.join(root).join(UNITS).join(package)).into_iter().flatten().flatten() {
            if unit.file_type().is_ok_and(|t| t.is_dir())
                && let Some(hash) = unit.file_name().to_str()
            {
                out.insert(format!("{package}/{hash}"));
            }
        }
    }
    out
}

/// The list of `root` in build `built`: the archive it was filled from, and
/// its units.
fn list_in(built: &Path, root: &Root) -> Option<(Name, BTreeSet<String>)> {
    let (_, text) = file_text(&built.join(root.list()))?;
    let mut lines = std::str::from_utf8(&text).ok()?.lines().map(str::to_owned);
    Some((Name::parse(&lines.next()?)?, lines.collect()))
}

/// Writes the list of archive `name` in build `built` as a new file `list`:
/// what had that name can be a link to a file elsewhere, which stays as it is.
fn write_list(built: &Path, list: &str, name: &Name, units: &BTreeSet<String>) -> io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(built)?;
    write!(file, "{}", name.file())?;
    for unit in units {
        write!(file, "\n{unit}")?;
    }
    file.persist(built.join(list))?;
    Ok(())
}

/// Runs `cmd`: Ok(false) when stopped, an error with its last line when it
/// failed or took too long.
fn tool(cmd: &mut Command, stop: &dyn Fn() -> bool) -> Result<bool, String> {
    let name = cmd.get_program().to_string_lossy().into_owned();
    match run_limited(cmd, TOOL_LIMIT, stop).map_err(|e| format!("{name}: {e}"))? {
        (End::Exit(s), _) if s.success() => Ok(true),
        (End::Stopped, _) => Ok(false),
        (End::Exit(s), text) => Err(format!("{name} failed ({s}): {}", text.lines().last().unwrap_or_default())),
        (End::Late, _) => Err(format!("{name} took over {} s", TOOL_LIMIT.as_secs())),
    }
}

/// Writes the dependencies in `root` of `built`, a build of worktree `tree`
/// that no one writes to any more, as the archive in `dir`. The answer is a
/// line for the log; None when nothing had to be written or `stop` said so.
///
/// It writes for a new lock file or compiler, and for a build that was
/// filled from the present archive and has more units than it.
pub(super) fn store(dir: &Path, tree: &Path, built: &Path, root: &Root, stop: &dyn Fn() -> bool) -> Result<Option<String>, String> {
    let start = Instant::now();
    let Some(lock) = lock_text(tree, root)? else { return Ok(None) };
    let units = units(built, root.name, &outside(&lock));
    if units.is_empty() || stop() {
        return Ok(None);
    }
    let Some(rustc) = compiler(tree, stop) else { return Ok(None) };
    let mut name = Name { rustc, lock: hash(lock.as_bytes()), unpacked: 0 };
    let old = current(dir);
    let same = old.as_ref().is_some_and(|o| o.rustc == name.rustc && o.lock == name.lock);
    if same && !list_in(built, root).is_some_and(|(from, had)| Some(&from) == old.as_ref() && !units.is_subset(&had)) {
        return Ok(None);
    }
    for unit in &units {
        match size(&built.join(root.name).join(UNITS).join(unit), false, start + TOOL_LIMIT, stop) {
            Some(n) => name.unpacked += n,
            None => return Ok(None),
        }
    }
    if name.unpacked > root.limit {
        // units of old lock files add up: the next build then starts from
        // nothing. An archive for this lock file is still of use.
        if !same {
            remove_others(dir, None);
        }
        return Err(format!("the dependencies take {}, over the limit of {}", bytes(name.unpacked), bytes(root.limit)));
    }
    let list = root.list();
    write_list(built, &list, &name, &units).map_err(|e| format!("{list}: {e}"))?;
    // removed when dropped: a stopped or failed write leaves no part
    let partial = tempfile::Builder::new().prefix(PARTIAL).tempfile_in(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut tar = Command::new("tar");
    // posix keeps the parts of a second in the times, which cargo compares
    tar.args(["--zstd", "--format=posix", "-cf"]).arg(partial.path()).arg("-C").arg(built).arg(list);
    if built.join(TAG).is_file() {
        tar.arg(TAG);
    }
    tar.args(units.iter().map(|u| format!("{}/{UNITS}/{u}", root.name))).env("ZSTD_NBTHREADS", "4");
    if !tool(&mut tar, stop)? || stop() {
        return Ok(None);
    }
    let packed = partial.path().metadata().map_or(0, |m| m.len());
    let file = name.file();
    partial.persist(dir.join(&file)).map_err(|e| format!("{file}: {}", e.error))?;
    remove_others(dir, Some(&file));
    Ok(Some(format!(
        "wrote {} ({}, {} units, {} unpacked) in {:.1} s",
        dir.join(&file).display(),
        bytes(packed),
        units.len(),
        bytes(name.unpacked),
        start.elapsed().as_secs_f64()
    )))
}

/// Removes the archives in `dir` but `keep`.
fn remove_others(dir: &Path, keep: Option<&str>) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let file = e.file_name();
        if file.to_str().is_some_and(|f| Some(f) != keep && Name::parse(f).is_some()) {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// An archive that a fill takes.
struct Take<'a> {
    file: PathBuf,
    root: &'a Root,
    name: Name,
}

impl Take<'_> {
    /// Removes an archive that is of no use; the answer says so.
    fn discard(&self, why: &str) -> String {
        let _ = fs::remove_file(&self.file);
        format!("removed {}: {why}", self.file.display())
    }

    /// Unpacks it in `dir`, a new directory: how many units it holds, None
    /// when stopped, or why it is of no use.
    fn unpack(&self, dir: &Path, stop: &dyn Fn() -> bool) -> Result<Option<usize>, String> {
        // tar takes the leading / from a name and refuses one with ..
        let mut tar = Command::new("tar");
        tar.args(["--zstd", "--no-same-owner", "-xf"]).arg(&self.file).arg("-C").arg(dir);
        if tool(&mut tar, stop)? { holds(dir, self.root, &self.name).map(Some) } else { Ok(None) }
    }
}

/// Fills `target`, absent or empty, with the archives `kept` (each root's
/// directory) for a build of worktree `tree`; `free` reads the free bytes
/// there. A root is left out when the room for it and the roots before it
/// lacks, and when its archive is damaged, which removes that archive. The
/// answer is a line for the log; None when there was nothing to do, no room
/// or `stop` said so. A build that starts meanwhile keeps the target it made.
pub(super) fn fill(
    kept: &[(PathBuf, &Root)],
    tree: &Path,
    target: &Path,
    free: &dyn Fn() -> Option<u64>,
    stop: &dyn Fn() -> bool,
) -> Result<Option<String>, String> {
    let start = Instant::now();
    if stop() || !tree.join("Cargo.lock").is_file() || !absent_or_empty(target) {
        return Ok(None);
    }
    let (mut takes, mut need, mut lines) = (Vec::new(), CLEAN_BUILD, Vec::new());
    for (dir, root) in kept {
        let Some(name) = current(dir) else { continue };
        let take = Take { file: dir.join(name.file()), root, name };
        let unpacked = take.name.unpacked;
        if unpacked > root.limit {
            lines.push(take.discard(&format!("its name says {}, over the limit of {}", bytes(unpacked), bytes(root.limit))));
        } else if free().is_none_or(|n| n >= need + unpacked) {
            need += unpacked;
            takes.push(take);
        }
    }
    if !takes.is_empty() {
        let rustc = compiler(tree, stop);
        takes.retain(|t| rustc.as_ref() == Some(&t.name.rustc));
    }
    let mut filled = None;
    if !takes.is_empty() {
        let part = filling(target);
        match crate::platform::paths::make_private_dir(&part, false) {
            // another claim fills it now
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(None),
            made => made.map_err(|e| format!("{}: {e}", part.display()))?,
        }
        filled = unpack_all(&takes, &part, &mut lines, stop)
            .map_err(|e| format!("{}: {e}", part.display()))
            // the rename fails on a target that a build put a file in
            .map(|held| held.filter(|_| !stop() && fs::rename(&part, target).is_ok()))
            .unwrap_or_else(|why| {
                lines.push(why);
                None
            });
        if part.exists() {
            let _ = fs::remove_dir_all(&part);
        }
    }
    if let Some((units, unpacked)) = filled {
        lines.insert(0, format!("filled {} ({}, {units} units) in {:.1} s", target.display(), bytes(unpacked), start.elapsed().as_secs_f64()));
        return Ok(Some(lines.join("; ")));
    }
    if lines.is_empty() { Ok(None) } else { Err(lines.join("; ")) }
}

/// Unpacks `takes` in directory `part`: their units and bytes, None when
/// stopped or none was of use. Each is unpacked and checked in a directory
/// of its own first, so a damaged one leaves nothing beside the others.
fn unpack_all(takes: &[Take], part: &Path, lines: &mut Vec<String>, stop: &dyn Fn() -> bool) -> io::Result<Option<(usize, u64)>> {
    let mut sum = None;
    for take in takes {
        let own = tempfile::Builder::new().prefix(PARTIAL).tempdir_in(part)?;
        match take.unpack(own.path(), stop) {
            Ok(Some(units)) => {
                for name in names(own.path()) {
                    fs::rename(own.path().join(&name), part.join(&name))?;
                }
                let (n, unpacked) = sum.unwrap_or((0, 0));
                sum = Some((n + units, unpacked + take.name.unpacked));
            }
            Ok(None) => return Ok(None),
            Err(why) => lines.push(take.discard(&why)),
        }
        own.close()?;
    }
    Ok(sum)
}

fn absent_or_empty(target: &Path) -> bool {
    match fs::symlink_metadata(target) {
        Err(e) => e.kind() == io::ErrorKind::NotFound,
        Ok(m) => m.is_dir() && fs::read_dir(target).is_ok_and(|mut d| d.next().is_none()),
    }
}

/// How many units unpacked build `part` holds, if it is archive `name` of
/// `root` and has nothing its list does not name.
fn holds(part: &Path, root: &Root, name: &Name) -> Result<usize, String> {
    let (from, units) = list_in(part, root).ok_or("it has no list")?;
    let mut held = BTreeSet::new();
    let packages = part.join(root.name).join(UNITS);
    for package in names(&packages) {
        held.extend(names(&packages.join(&package)).into_iter().map(|hash| format!("{package}/{hash}")));
    }
    let top = names(part).iter().all(|n| [&root.list(), TAG, root.name].contains(&n.as_str()));
    let known = from == *name && top && names(&part.join(root.name)).iter().eq([UNITS]) && held == units;
    if known { Ok(units.len()) } else { Err("it is not this archive".into()) }
}

/// The names in directory `dir`.
fn names(dir: &Path) -> BTreeSet<String> {
    fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()
}

#[cfg(all(test, unix))]
mod tests;
