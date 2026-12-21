//! Room under the person's build-dir, a memory disk all members share: an
//! idle member's builds go once its work merged, or when a check needs
//! the room. A member whose turn runs keeps them.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::platform::scratch::{build_root, free_bytes, member_builds};
use crate::runtime::agents::{build_size, built_at, idle_for, remove_build};
use crate::runtime::hub::Hub;
use crate::store::Held;

/// What a build takes from nothing: a member's directory measured 2.1 GB
/// on 15 December (#21856). Task 1790 shrinks it; this follows.
pub(super) const CLEAN_BUILD: u64 = 2100 << 20;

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
    let mut held = Vec::new();
    if !stop() && hub.write(|s| s.held(&mut held)).is_ok() && idle(hub, &held, who) {
        remove_build(dir, size);
    }
}

/// The benchmark runner can outlast the age cutoff without writing. Keep
/// its flock for the removal, and leave the lock file in place afterward.
#[cfg(unix)]
fn drop_bench_if_idle(root: &Path, stop: &dyn Fn() -> bool) {
    use crate::platform::scratch::bench_build;
    use std::fs::OpenOptions;
    use std::os::unix::fs::OpenOptionsExt;

    let Some(dir) = bench_build(root) else { return };
    let Some(cache) = dir.parent() else { return };
    let Ok(lock) = OpenOptions::new().read(true).write(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(cache.join("lock")) else { return };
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
/// it holds no other task: its next task builds again (about 45 s). A
/// turn that runs (the one that called ready) is waited for, up to
/// `TURN_END`, on a thread of its own.
pub(super) fn after_merge(hub: Arc<Hub>, data: &Path, who: &str, stopped: impl Fn() -> bool + Send + 'static) {
    let Some(Ok(root)) = build_root(data) else { return };
    let who = who.to_owned();
    let _ = crate::platform::log::spawn(std::thread::Builder::new().name("builds".into()), move || {
        let start = std::time::Instant::now();
        while hub.working(&who) {
            if stopped() || start.elapsed() >= TURN_END {
                return;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        for (_, dir) in member_builds(&root).into_iter().filter(|(name, _)| *name == who) {
            drop_if_idle(&hub, &who, &dir, &stopped);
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
