use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::platform::paths::Paths;
use crate::runtime::{hub::Hub, move_lines};

/// Gives each member a git worktree under `worktrees` in the data, on its own
/// branch. Outside a git repository every member works in the root.
pub fn workdir(paths: &Paths, name: &str) -> PathBuf {
    workdir_for(paths, name, None)
}

pub(crate) fn workdir_for(paths: &Paths, name: &str, hub: Option<&Hub>) -> PathBuf {
    let dir = paths.data.join("worktrees").join(name);
    if dir.exists() {
        // a move the last run left half done, before the member runs
        let recovered = match hub {
            Some(hub) => hub.moves.recover_member(&paths.data, name, hub.stop_flag()),
            None => move_lines::State::default().recover_member(&paths.data, name, &std::sync::atomic::AtomicBool::default()),
        };
        if let Err(e) = recovered {
            crate::log!("collab: @{name}'s interrupted move_lines: {e}");
        }
        return dir;
    }
    if paths.shared() || !crate::platform::git::apple_tools_available(&|| hub.is_some_and(Hub::is_stopping)) {
        return paths.root.clone();
    }
    let git = |args: &[&str]| {
        Command::new("git").arg("-C").arg(&paths.root).args(args).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
    };
    if !git(&["rev-parse", "--verify", "HEAD"]) {
        return paths.root.clone(); // no git, or no commit to branch from
    }
    let branch = format!("collab/{name}");
    let d = dir.to_string_lossy();
    if git(&["worktree", "add", "-b", &branch, &d]) || git(&["worktree", "add", &d, &branch]) {
        dir
    } else {
        crate::log!("collab: no worktree for @{name}; it works in the root");
        paths.root.clone()
    }
}

/// Moves member `old`'s branch, worktree and env file to `new`'s names
/// (/rename @old new); its uncommitted files go with the worktree. One
/// that works in the root has none to move. All or nothing: a step that
/// fails undoes those before it. The worktree it works in now.
pub fn rename_tree(paths: &Paths, old: &str, new: &str) -> Result<PathBuf, String> {
    let git = |args: &[&str]| {
        let out = Command::new("git").arg("-C").arg(&paths.root).args(args).stdout(Stdio::null()).stderr(Stdio::piped()).output();
        match out {
            Ok(o) if o.status.success() => Ok(()),
            Ok(o) => Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim())),
            Err(e) => Err(format!("git: {e}")),
        }
    };
    rename_free(paths, new)?;
    let trees = paths.data.join("worktrees");
    let (from, to) = (trees.join(old), trees.join(new));
    let env = paths.data.join("env");
    let prompt = prompt_file(paths, old);
    let (ob, nb) = (format!("collab/{old}"), format!("collab/{new}"));
    let moved = from.exists();
    if moved {
        git(&["branch", "-m", &ob, &nb])?;
        if let Err(e) = git(&["worktree", "move", &from.to_string_lossy(), &to.to_string_lossy()]) {
            let _ = git(&["branch", "-m", &nb, &ob]);
            return Err(e);
        }
    }
    if env.join(old).exists()
        && let Err(e) = std::fs::rename(env.join(old), env.join(new))
    {
        if moved {
            let _ = git(&["worktree", "move", &to.to_string_lossy(), &from.to_string_lossy()]);
            let _ = git(&["branch", "-m", &nb, &ob]);
        }
        return Err(format!("{}: {e}", env.join(old).display()));
    }
    if prompt.exists() {
        // The caller rolls back the tree and env if moving the attestation
        // fails, as it does when a later rename step fails.
        std::fs::rename(&prompt, prompt_file(paths, new)).map_err(|e| format!("{}: {e}", prompt.display()))?;
    }
    Ok(if moved { to } else { paths.root.clone() })
}

/// Refused when a worktree, env or prompt file is there under `new`'s name:
/// a rename would move onto it.
pub fn rename_free(paths: &Paths, new: &str) -> Result<(), String> {
    if let Some(there) = [paths.data.join("worktrees").join(new), paths.data.join("env").join(new), prompt_file(paths, new)].into_iter().find(|p| p.exists()) {
        return Err(format!("{} is there already", there.display()));
    }
    // nor its branch: an undo would find one under both names
    let branch = format!("refs/heads/collab/{new}");
    let has =
        Command::new("git").arg("-C").arg(&paths.root).args(["rev-parse", "--verify", "--quiet", &branch]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    match has {
        Ok(s) if s.success() => Err(format!("branch collab/{new} is there already")),
        _ => Ok(()),
    }
}

/// Finishes what rename_tree began before collab stopped: each of the
/// branch, worktree, env file and prompt file still under `old`'s name moves
/// to `new`'s; one there under both names is not this rename's to finish.
pub fn finish_tree(paths: &Paths, old: &str, new: &str) -> Result<(), String> {
    if !crate::platform::git::apple_tools_available(&|| false) {
        return Err("Install the Apple command line tools to finish the rename.".into());
    }
    let git = |args: &[&str]| Command::new("git").arg("-C").arg(&paths.root).args(args).stdout(Stdio::null()).stderr(Stdio::piped()).output();
    let has = |b: &str| git(&["rev-parse", "--verify", "--quiet", &format!("refs/heads/{b}")]).is_ok_and(|o| o.status.success());
    let run = |args: &[&str]| match git(args) {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim())),
        Err(e) => Err(format!("git: {e}")),
    };
    let (ob, nb) = (format!("collab/{old}"), format!("collab/{new}"));
    let (trees, env) = (paths.data.join("worktrees"), paths.data.join("env"));
    let (from, to) = (trees.join(old), trees.join(new));
    let (prompt, new_prompt) = (prompt_file(paths, old), prompt_file(paths, new));
    let branch = (has(&ob), has(&nb));
    // nothing moves when one is
    for (both, what) in [
        (branch == (true, true), ob.clone()),
        (from.exists() && to.exists(), from.display().to_string()),
        (env.join(old).exists() && env.join(new).exists(), env.join(old).display().to_string()),
        (prompt.exists() && new_prompt.exists(), prompt.display().to_string()),
    ] {
        if both {
            return Err(format!("{what} is there under both @{old}'s and @{new}'s names"));
        }
    }
    if branch.0 {
        run(&["branch", "-m", &ob, &nb])?;
    }
    if from.exists() {
        run(&["worktree", "move", &from.to_string_lossy(), &to.to_string_lossy()])?;
    }
    if env.join(old).exists() {
        std::fs::rename(env.join(old), env.join(new)).map_err(|e| format!("{}: {e}", env.join(old).display()))?;
    }
    if prompt.exists() {
        std::fs::rename(&prompt, new_prompt).map_err(|e| format!("{}: {e}", prompt.display()))?;
    }
    Ok(())
}

/// Puts `main` in the data, a detached worktree, at the main checkout's
/// HEAD: where members build, measure or try the main branch without a
/// build of their own. Made at start, moved on each merge; its untracked
/// files (a build) stay. Outside a git repository there is none.
pub fn main_tree(paths: &Paths) {
    let Some((mut cmd, dir, head)) = main_tree_git(paths) else {
        return;
    };
    if !cmd.stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success()) {
        crate::log!("collab: {} could not be put at {head}", dir.display());
    }
}

/// The git command that puts `main` at the main checkout's HEAD, with its
/// directory and that HEAD, for a caller that bounds it: a merge, whose
/// post-checkout hook can hang. None outside a git repository.
pub fn main_tree_git(paths: &Paths) -> Option<(Command, PathBuf, String)> {
    if paths.shared() || !crate::platform::git::apple_tools_available(&|| false) {
        return None;
    }
    let head = Command::new("git")
        .arg("-C")
        .arg(&paths.root)
        .args(["rev-parse", "--verify", "HEAD"])
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let head = String::from_utf8_lossy(&head.stdout).trim().to_owned();
    let (cmd, dir) = main_tree_at(paths, &head);
    Some((cmd, dir, head))
}

pub(crate) fn main_tree_at(paths: &Paths, head: &str) -> (Command, PathBuf) {
    let dir = paths.data.join("main");
    let mut cmd = Command::new("git");
    if dir.exists() {
        cmd.arg("-C").arg(&dir).args(["checkout", "--quiet", "--force", "--detach", head]);
    } else {
        cmd.arg("-C").arg(&paths.root).args(["worktree", "add", "--quiet", "--detach"]).arg(&dir).arg(head);
    }
    (cmd, dir)
}

/// How big a build may grow before a restart removes it.
pub const BUILD_LIMIT: u64 = 10 << 30;

/// Removes the builds in the data that grew past `limit` bytes: each
/// member's `target`, main's and the check's. Members never clean them,
/// so each grew to tens of gigabytes; at a restart none of them runs,
/// and the next build makes it again.
///
/// Under the person's build-dir, a memory disk that all members share,
/// a build untouched for `IDLE_BUILD` goes too: an idle member's would
/// hold the room the working ones need. Then the old builds in the data
/// are the person's to remove: `collab doctor` lists them.
pub fn clean_builds(paths: &Paths, limit: u64) {
    if let Some(Ok(root)) = crate::platform::scratch::build_root(&paths.data) {
        let builds = std::iter::once(root.join("check-target")).filter(|d| std::fs::symlink_metadata(d).is_ok_and(|m| m.is_dir()));
        for dir in builds.chain(crate::platform::scratch::member_builds(&root).into_iter().map(|(_, d)| d)) {
            let size = size(&dir);
            if idle_for(&dir, IDLE_BUILD) || size > limit {
                remove_build(&dir, size);
            }
        }
        return;
    }
    let mut builds = vec![paths.data.join("main").join("target"), paths.data.join("check-target")];
    if let Ok(dirs) = std::fs::read_dir(paths.data.join("worktrees")) {
        builds.extend(dirs.flatten().map(|d| d.path().join("target")));
    }
    for dir in builds {
        let size = size(&dir);
        if size > limit {
            remove_build(&dir, size);
        }
    }
}

/// How long a build under build-dir may sit unused before a restart
/// removes it.
pub const IDLE_BUILD: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// Whether the build at `dir` has not written for `time`.
pub fn idle_for(dir: &Path, time: std::time::Duration) -> bool {
    built_at(dir).is_some_and(|at| at.elapsed().is_ok_and(|d| d >= time))
}

/// The bytes of the build at `dir`, for the log line of its removal:
/// counted for up to 10 s and until `stop` says so, 0 after.
pub fn build_size(dir: &Path, stop: &dyn Fn() -> bool) -> u64 {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    crate::platform::scratch::size(dir, false, until, stop).unwrap_or(0)
}

/// Removes the build at `dir`, with a line in the log that says how big
/// it was (`size`).
pub fn remove_build(dir: &Path, size: u64) {
    match std::fs::remove_dir_all(dir) {
        Ok(()) => crate::log!("collab: removed {} ({} MB)", dir.display(), size >> 20),
        Err(e) => crate::log!("collab: could not remove {}: {e}", dir.display()),
    }
}

/// When a build last wrote: each build links its binaries anew into a
/// profile's `deps`, which moves that directory's time.
pub fn built_at(target: &Path) -> Option<std::time::SystemTime> {
    let mut dirs = vec![target.to_owned()];
    for profile in std::fs::read_dir(target).ok()?.flatten() {
        dirs.push(profile.path());
        dirs.push(profile.path().join("deps"));
    }
    dirs.iter().filter_map(|d| std::fs::symlink_metadata(d).ok()?.modified().ok()).max()
}

/// The bytes of the files under `path`, its links not followed.
fn size(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return 0 };
    if !meta.is_dir() {
        return meta.len();
    }
    std::fs::read_dir(path).map_or(0, |dirs| dirs.flatten().map(|d| size(&d.path())).sum())
}

/// Where Cargo builds.
pub(crate) const TARGET_VAR: &str = "CARGO_TARGET_DIR";

/// The build directory collab gives member `name`'s processes, from the
/// person's build-dir: none when the member's own environment (`vars`)
/// or collab's (`inherited`) names one, as that is the person's choice,
/// or with no usable setting.
pub(crate) fn member_target(data: &Path, name: &str, vars: &[(String, String)], inherited: bool) -> Option<PathBuf> {
    if inherited || vars.iter().any(|(k, _)| crate::platform::run::env_key(k, TARGET_VAR)) {
        return None;
    }
    crate::platform::scratch::member_build(data, name)
}

/// The pairs of member `name`'s own environment, in the order of its file.
pub(crate) fn vars_in(data: &Path, name: &str) -> Vec<(String, String)> {
    let bytes = crate::platform::files::file_text(&data.join("env").join(name)).map(|(_, t)| t).unwrap_or_default();
    let text = String::from_utf8(bytes).unwrap_or_default();
    text.lines()
        .filter_map(|l| {
            let l = l.trim();
            let l = l.strip_prefix("export ").unwrap_or(l);
            l.split_once('=').map(|(k, v)| (k.trim(), v.trim())).filter(|(k, _)| !k.is_empty() && !k.starts_with('#'))
        })
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

/// Where member `name`'s session's system prompt and tool list are kept.
pub(crate) fn prompt_file(paths: &Paths, name: &str) -> PathBuf {
    paths.data.join("prompt").join(name)
}
