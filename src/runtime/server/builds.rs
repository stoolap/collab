//! Room under the person's build-dir, a memory disk all members share: an
//! idle member's builds go once its work merged, or when a check needs
//! the room. A member whose turn runs keeps them.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use super::deps_archive::{self, DEBUG, RELEASE, Root};
use crate::platform::scratch;
use crate::platform::scratch::{archive_dir, build_parts, build_root, free_bytes, member_builds};
use crate::runtime::hub::{About, Hub};
use crate::runtime::worktree::{TARGET_VAR, build_size, built_at, idle_for, member_target, remove_build, vars_in};
use crate::store::Held;

pub(super) use crate::platform::scratch::CLEAN_BUILD;

#[derive(Default)]
pub(super) struct ScratchWatch {
    warned: bool,
}

impl ScratchWatch {
    pub(super) fn check(&mut self, hub: &Hub, data: &Path) {
        // Server tests must not depend on free space on the host.
        if cfg!(test) || hub.is_stopping() {
            return;
        }
        let Ok(root) = scratch::root(data) else { return };
        self.sample(scratch::free_space(&root), |free| {
            let projects = scratch::projects_text(&root, false, Instant::now() + Duration::from_secs(10), || hub.is_stopping());
            if hub.is_stopping() {
                return false;
            }
            let body = scratch_warning(free, &projects);
            let about = About { step: Some(scratch::SPACE_WARNING.into()), ..About::default() };
            match hub.notice_to("scratch", &body, None, about) {
                Ok(_) => true,
                Err(e) => {
                    crate::log!("collab: scratch space notice: {e}");
                    false
                }
            }
        });
    }

    fn sample(&mut self, free: Option<scratch::FreeSpace>, post: impl FnOnce(scratch::FreeSpace) -> bool) {
        if let Some(free) = free {
            self.warned = scratch::low_space(free.bytes) && (self.warned || post(free));
        }
    }
}

fn scratch_warning(free: scratch::FreeSpace, projects: &str) -> String {
    let space = scratch::free_text(Some(free));
    format!(
        "Low scratch space — {space}\n\
         A write can fail with `Disk quota exceeded` while `df` shows free space. Free space before you start the same build again.\n\
         Run `collab scratch` to see what uses space.\n\n{projects}"
    )
}

/// A build written to this recently is taken as in use, whatever the
/// screen saw: `collab serve` has no screen to tell a running turn.
const IN_USE: Duration = Duration::from_secs(10 * 60);

/// How long a merged member's builds wait for its turn to end.
const TURN_END: Duration = Duration::from_secs(10 * 60);

/// Whether member `who` may lose its builds: it owns and reviews no task
/// in hand (`held`), and its turn does not run.
fn idle(hub: &Hub, held: &[Held], who: &str) -> bool {
    !hub.working(who) && !held.iter().any(|h| h.owner == who || h.reviewer.as_deref() == Some(who))
}

/// Removes member `who`'s build `dir` if `who` is idle now: its size is
/// counted first, so its tasks, its turn and `stop` are read just before
/// the removal. A member may have started work since the build was listed.
fn drop_if_idle(hub: &Hub, who: &str, dir: &Path, stop: &dyn Fn() -> bool) {
    if stop() {
        return;
    }
    let size = build_size(dir, stop);
    if idle_now(hub, who, stop) {
        remove_build(dir, size);
    }
}

/// `idle`, with the tasks in hand read now; false when stopped.
fn idle_now(hub: &Hub, who: &str, stop: &dyn Fn() -> bool) -> bool {
    let mut held = Vec::new();
    !stop() && hub.write(|s| s.held(&mut held)).is_ok() && idle(hub, &held, who)
}

/// Writes the dependencies in idle member `who`'s target `dir` to the
/// archives, then removes the target. False when it did not take the target.
fn archive_if_idle(hub: &Hub, data: &Path, who: &str, dir: &Path, stop: &dyn Fn() -> bool) -> bool {
    let tree = data.join("worktrees").join(who);
    if !tree.join("Cargo.lock").is_file() {
        return false;
    }
    let release = RELEASE.used(dir);
    let kept = archives(data, if release { &[&DEBUG, &RELEASE] } else { &[&DEBUG] });
    let pack = deps_archive::packing(dir);
    if kept.is_empty() || !idle_now(hub, who, stop) || std::fs::rename(dir, &pack).is_err() {
        return false;
    }
    // without it, or when it is lost, the next release build compiles all
    let mark = release_mark(dir);
    let _ = if release { std::fs::File::create_new(mark).map(drop) } else { std::fs::remove_file(mark) };
    for (archive, root) in &kept {
        log_end(deps_archive::store(archive, &tree, &pack, root, stop));
    }
    remove_build(&pack, build_size(&pack, &|| false));
    true
}

/// The empty file beside a member's `target` that says its last merged
/// work built in `release`: the next fill then takes that archive too, which
/// is the larger one.
fn release_mark(target: &Path) -> PathBuf {
    target.with_extension("release")
}

/// The archive directory of each of `roots`, but one that cannot be used.
fn archives<'a>(data: &Path, roots: &[&'a Root]) -> Vec<(PathBuf, &'a Root)> {
    let usable = |root: &&'a Root| {
        let dir = archive_dir(data, root.folder)?.inspect_err(|why| crate::log!("collab: no dependency archive: {why}"));
        Some((dir.ok()?, *root))
    };
    roots.iter().filter_map(usable).collect()
}

fn log_end(end: Result<Option<String>, String>) {
    match end {
        Ok(Some(line)) => crate::log!("collab: {line}"),
        Ok(None) => {}
        Err(why) => crate::log!("collab: dependency archive: {why}"),
    }
}

/// Fills the target that member `who` builds in from the archive, if it is
/// absent or empty, on a thread of its own: the claim does not wait. A
/// target that the person's or the member's environment names is left alone.
pub(super) fn after_claim(hub: &Arc<Hub>, data: &Path, who: &str) {
    let inherited = std::env::var_os(TARGET_VAR).is_some();
    let Some(target) = member_target(data, who, &vars_in(data, who), inherited) else { return };
    let tree = data.join("worktrees").join(who);
    if !tree.join("Cargo.lock").is_file() {
        return;
    }
    let Some(stop) = hub.start_fill(who) else { return };
    let (own, data, name) = (hub.clone(), data.to_owned(), who.to_owned());
    let started = crate::platform::log::spawn(std::thread::Builder::new().name("fill".into()), move || {
        // collab's end waits for this, so that no part stays
        if let Some(_work) = own.admit() {
            let stopped = || stop.load(Ordering::Acquire) || own.is_stopping();
            let roots: &[&Root] = if release_mark(&target).is_file() { &[&DEBUG, &RELEASE] } else { &[&DEBUG] };
            log_end(deps_archive::fill(&archives(&data, roots), &tree, &target, &|| free_bytes(&target), &stopped));
        }
        own.end_fill(&name);
    });
    if started.is_err() {
        hub.end_fill(who);
    }
}

/// Removes what a crash left of a fill or an archive: it holds the memory
/// disk, and no list of builds shows it.
pub(super) fn remove_parts(root: &Path, data: &Path) {
    let Some(Ok(builds)) = build_root(data) else { return };
    for dir in build_parts(&builds) {
        remove_build(&dir, build_size(&dir, &|| false));
    }
    if root.join("Cargo.lock").is_file() {
        for (dir, _) in archives(data, &[&DEBUG, &RELEASE]) {
            deps_archive::remove_partials(&dir);
        }
    }
}

/// The benchmark runner can outlast the age cutoff without writing. Keep
/// its flock for the removal, and leave the lock file in place afterward.
#[cfg(unix)]
fn drop_bench_if_idle(root: &Path, stop: &dyn Fn() -> bool) {
    use crate::platform::files::nonblocking_no_follow;
    use crate::platform::scratch::bench_build;
    use std::fs::OpenOptions;

    let Some(dir) = bench_build(root) else { return };
    let Some(cache) = dir.parent() else { return };
    let Ok(lock) = nonblocking_no_follow(OpenOptions::new().read(true).write(true)).open(cache.join("lock")) else { return };
    if !lock.metadata().is_ok_and(|m| m.is_file()) || lock.try_lock().is_err() {
        return;
    }
    let old = lock.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age >= IN_USE));
    if !old || !idle_for(&dir, IN_USE) || stop() {
        return;
    }
    let size = build_size(&dir, stop);
    if !stop() && bench_build(root).as_deref() == Some(dir.as_path()) {
        remove_build(&dir, size);
    }
}

/// The idle members' builds under `root`, each with its member, least
/// recently built first.
fn idle_builds(hub: &Hub, root: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let mut held = Vec::new();
    hub.write(|s| s.held(&mut held)).map_err(|e| e.to_string())?;
    let mut builds: Vec<_> = member_builds(root)
        .into_iter()
        .filter(|(who, dir)| idle(hub, &held, who) && idle_for(dir, IN_USE))
        .map(|(who, dir)| (built_at(&dir), who, dir))
        .collect();
    builds.sort();
    Ok(builds.into_iter().map(|(_, who, dir)| (who, dir)).collect())
}

/// Removes member `who`'s builds under build-dir once its work merged and
/// it holds no other task. The dependencies in its target go to the
/// archive first, and its next claim takes them from there. A turn that
/// runs (the one that called ready) is waited for, up to `TURN_END`, on a
/// thread of its own.
pub(super) fn after_merge(hub: Arc<Hub>, data: &Path, who: &str, stopped: impl Fn() -> bool + Send + 'static) {
    let Some(Ok(root)) = build_root(data) else { return };
    let (data, who) = (data.to_owned(), who.to_owned());
    let _ = crate::platform::log::spawn(std::thread::Builder::new().name("builds".into()), move || {
        let start = std::time::Instant::now();
        while hub.working(&who) {
            if stopped() || start.elapsed() >= TURN_END {
                return;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        // collab's end waits for this, so that no part stays
        let Some(_work) = hub.admit() else { return };
        for (_, dir) in member_builds(&root).into_iter().filter(|(name, _)| *name == who) {
            // `target`, not `main-target`: that one builds main's copy
            if !dir.ends_with("target") || !archive_if_idle(&hub, &data, &who, &dir, &stopped) {
                drop_if_idle(&hub, &who, &dir, &stopped);
            }
        }
    });
}

/// Makes room for the check's build at `target`: what a clean build takes
/// less what `target` holds, at least `low`. Idle members' builds go,
/// least recently built first, until there is. Err is the reason the
/// check does not start.
pub(super) fn make_room(hub: &Hub, data: &Path, target: &Path, low: u64, stop: &dyn Fn() -> bool) -> Result<(), String> {
    room_with(hub, data, target, low, &|| free_bytes(target), stop)
}

/// `make_room`, with `free` reading the free bytes there.
pub(super) fn room_with(hub: &Hub, data: &Path, target: &Path, low: u64, free: &dyn Fn() -> Option<u64>, stop: &dyn Fn() -> bool) -> Result<(), String> {
    let Some(Ok(root)) = build_root(data) else { return Ok(()) };
    if !target.starts_with(&root) {
        return Ok(());
    }
    if free().is_none_or(|n| n >= CLEAN_BUILD) {
        return Ok(());
    }
    let until = std::time::Instant::now() + Duration::from_secs(10);
    let held = crate::platform::scratch::size(target, false, until, stop).unwrap_or(0);
    let need = CLEAN_BUILD.saturating_sub(held).max(low);
    let enough = || free().is_none_or(|n| n >= need);
    for (who, dir) in idle_builds(hub, &root)? {
        if enough() || stop() {
            break;
        }
        drop_if_idle(hub, &who, &dir, stop);
    }
    #[cfg(unix)]
    if !enough() && !stop() {
        drop_bench_if_idle(&root, stop);
    }
    match free() {
        Some(n) if n < need => Err(format!("The check did not start. {}", super::checks::space_line(target, n))),
        _ => Ok(()),
    }
}

#[cfg(all(test, unix))]
mod tests;
