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
use crate::platform::files::file_text;
use crate::platform::scratch::{bytes, size};

/// The most an archive takes unpacked: each working member holds that
/// much of the memory disk. Collab's own took 873 MiB on 24 December.
const LIMIT: u64 = 2 << 30;

/// How long `tar` or `rustc` may take: a full archive takes seconds.
const TOOL_LIMIT: Duration = Duration::from_secs(60);

/// Where cargo keeps the units of a target's root (`debug`), as
/// `PACKAGE/HASH`. An older cargo has another layout there, and then no
/// unit is found.
const UNITS: &str = "build";

/// The list in an archive: its own file name, then each unit it holds.
const LIST: &str = "collab-archive";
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

/// The packages of lock file `lock` that come from outside the repository.
/// A workspace crate or a path dependency has no source there; a name that
/// both kinds use is left out.
fn outside(lock: &str) -> BTreeSet<&str> {
    let (mut all, mut own) = (BTreeSet::new(), BTreeSet::new());
    for package in lock.split("[[package]]").skip(1) {
        let value = |key: &str| package.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(" = \"")?.strip_suffix('"'));
        let Some(name) = value("name") else { continue };
        if value("source").is_some() { &mut all } else { &mut own }.insert(name);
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

/// The list in build `built`: the archive it was filled from, and its units.
fn list_in(built: &Path) -> Option<(Name, BTreeSet<String>)> {
    let (_, text) = file_text(&built.join(LIST))?;
    let mut lines = std::str::from_utf8(&text).ok()?.lines().map(str::to_owned);
    Some((Name::parse(&lines.next()?)?, lines.collect()))
}

/// Writes the list of archive `name` in build `built` as a new file: what
/// had that name can be a link to a file elsewhere, which stays as it is.
fn write_list(built: &Path, name: &Name, units: &BTreeSet<String>) -> io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(built)?;
    write!(file, "{}", name.file())?;
    for unit in units {
        write!(file, "\n{unit}")?;
    }
    file.persist(built.join(LIST))?;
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
pub(super) fn store(dir: &Path, tree: &Path, built: &Path, root: &str, stop: &dyn Fn() -> bool) -> Result<Option<String>, String> {
    store_within(dir, tree, built, root, LIMIT, stop)
}

fn store_within(dir: &Path, tree: &Path, built: &Path, root: &str, limit: u64, stop: &dyn Fn() -> bool) -> Result<Option<String>, String> {
    let start = Instant::now();
    let Ok(lock) = fs::read_to_string(tree.join("Cargo.lock")) else { return Ok(None) };
    let units = units(built, root, &outside(&lock));
    if units.is_empty() || stop() {
        return Ok(None);
    }
    let Some(rustc) = compiler(tree, stop) else { return Ok(None) };
    let mut name = Name { rustc, lock: hash(lock.as_bytes()), unpacked: 0 };
    let old = current(dir);
    let same = old.as_ref().is_some_and(|o| o.rustc == name.rustc && o.lock == name.lock);
    if same && !list_in(built).is_some_and(|(from, had)| Some(&from) == old.as_ref() && !units.is_subset(&had)) {
        return Ok(None);
    }
    for unit in &units {
        match size(&built.join(root).join(UNITS).join(unit), false, start + TOOL_LIMIT, stop) {
            Some(n) => name.unpacked += n,
            None => return Ok(None),
        }
    }
    if name.unpacked > limit {
        // units of old lock files add up: the next build then starts from
        // nothing. An archive for this lock file is still of use.
        if !same {
            remove_others(dir, None);
        }
        return Err(format!("the dependencies take {}, over the limit of {}", bytes(name.unpacked), bytes(limit)));
    }
    write_list(built, &name, &units).map_err(|e| format!("{LIST}: {e}"))?;
    // removed when dropped: a stopped or failed write leaves no part
    let partial = tempfile::Builder::new().prefix(PARTIAL).tempfile_in(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut tar = Command::new("tar");
    // posix keeps the parts of a second in the times, which cargo compares
    tar.args(["--zstd", "--format=posix", "-cf"]).arg(partial.path()).arg("-C").arg(built).arg(LIST);
    if built.join(TAG).is_file() {
        tar.arg(TAG);
    }
    tar.args(units.iter().map(|u| format!("{root}/{UNITS}/{u}"))).env("ZSTD_NBTHREADS", "4");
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

/// Fills `target`, absent or empty, with the archive in `dir` of `root` for
/// a build of worktree `tree`; `free` reads the free bytes there. The answer
/// is a line for the log; None when there was nothing to do, no room or
/// `stop` said so. A build that starts meanwhile keeps the target it made.
pub(super) fn fill(
    dir: &Path,
    tree: &Path,
    target: &Path,
    root: &str,
    free: &dyn Fn() -> Option<u64>,
    stop: &dyn Fn() -> bool,
) -> Result<Option<String>, String> {
    let start = Instant::now();
    let Some(name) = current(dir) else { return Ok(None) };
    if stop() || !tree.join("Cargo.lock").is_file() || !absent_or_empty(target) {
        return Ok(None);
    }
    let archive = dir.join(name.file());
    let discard = |why: String| {
        let _ = fs::remove_file(&archive);
        Err(format!("removed {}: {why}", archive.display()))
    };
    if name.unpacked > LIMIT {
        return discard(format!("its name says {}, over the limit of {}", bytes(name.unpacked), bytes(LIMIT)));
    }
    if free().is_some_and(|n| n < name.unpacked + CLEAN_BUILD) || compiler(tree, stop).is_none_or(|rustc| rustc != name.rustc) {
        return Ok(None);
    }
    let part = filling(target);
    match crate::platform::paths::make_private_dir(&part, false) {
        // another claim fills it now
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(None),
        made => made.map_err(|e| format!("{}: {e}", part.display()))?,
    }
    // tar takes the leading / from a name and refuses one with ..
    let mut tar = Command::new("tar");
    tar.args(["--zstd", "--no-same-owner", "-xf"]).arg(&archive).arg("-C").arg(&part);
    let unpacked = tool(&mut tar, stop).and_then(|done| if done { holds(&part, root, &name).map(Some) } else { Ok(None) });
    let out = match unpacked {
        Ok(Some(_)) if stop() => Ok(None),
        // it fails on a target that a build put a file in
        Ok(Some(units)) => Ok(fs::rename(&part, target)
            .ok()
            .map(|()| format!("filled {} ({}, {units} units) in {:.1} s", target.display(), bytes(name.unpacked), start.elapsed().as_secs_f64()))),
        Ok(None) => Ok(None),
        Err(why) => discard(why),
    };
    if part.exists() {
        let _ = fs::remove_dir_all(&part);
    }
    out
}

fn absent_or_empty(target: &Path) -> bool {
    match fs::symlink_metadata(target) {
        Err(e) => e.kind() == io::ErrorKind::NotFound,
        Ok(m) => m.is_dir() && fs::read_dir(target).is_ok_and(|mut d| d.next().is_none()),
    }
}

/// How many units unpacked build `part` holds, if it is archive `name` of
/// `root` and has nothing its list does not name.
fn holds(part: &Path, root: &str, name: &Name) -> Result<usize, String> {
    let names =
        |dir: &Path| -> BTreeSet<String> { fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect() };
    let (from, units) = list_in(part).ok_or("it has no list")?;
    let mut held = BTreeSet::new();
    let packages = part.join(root).join(UNITS);
    for package in names(&packages) {
        held.extend(names(&packages.join(&package)).into_iter().map(|hash| format!("{package}/{hash}")));
    }
    let top = names(part).iter().all(|n| [LIST, TAG, root].contains(&n.as_str()));
    let known = from == *name && top && names(&part.join(root)).iter().eq([UNITS]) && held == units;
    if known { Ok(units.len()) } else { Err("it is not this archive".into()) }
}

#[cfg(all(test, unix))]
mod tests;
