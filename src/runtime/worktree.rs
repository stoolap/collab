use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub(crate) use crate::platform::git::{branch, branch_member};
use crate::platform::{
    paths::{MainFlow, Paths},
    run::container,
};
use crate::runtime::{hub::Hub, move_lines, server};

/// One side per repository: a running group holds `collab.lock` in the git
/// folder, a container's alone and the computer's shared, as groups there run
/// beside each other. Two sides at once would move one main branch and one
/// index from two places, and neither sees the other's processes.
pub(crate) struct RepositorySide(File);

impl RepositorySide {
    /// None outside a git repository, and where the file system has no such
    /// lock: only a lock that is held ends a start.
    pub(crate) fn acquire(root: &Path) -> io::Result<Option<Self>> {
        use crate::platform::files::nonblocking_no_follow;
        let Some(dir) = server::git(root, &["rev-parse", "--git-common-dir"]) else { return Ok(None) };
        let path = root.join(dir).join("collab.lock");
        let open = || {
            let mut options = OpenOptions::new();
            options.read(true).write(true).create(true).truncate(false);
            // the other side can write here: not through a link it left
            let file = nonblocking_no_follow(&mut options).open(&path)?;
            if file.metadata()?.is_file() { Ok(file) } else { Err(io::Error::other("not a regular file")) }
        };
        let locked = open().map(|file| (if container() { file.try_lock() } else { file.try_lock_shared() }, file));
        match locked {
            Ok((Ok(()), file)) => Ok(Some(Self(file))),
            Ok((Err(TryLockError::WouldBlock), _)) => Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                if container() {
                    "A group outside this container works in this repository. Stop it, then open the project again.".to_owned()
                } else {
                    format!("A group in Docker works in this repository: {}. Stop it in Collab Desktop, then start again.", root.display())
                },
            )),
            Ok((Err(TryLockError::Error(e)), _)) | Err(e) => {
                crate::log!("collab: {} cannot be locked, so a group of this repository in Docker and one outside it can run at once: {e}", path.display());
                Ok(None)
            }
        }
    }
}

impl Drop for RepositorySide {
    fn drop(&mut self) {
        // A forked child can still have the descriptor until it execs.
        let _ = self.0.unlock();
    }
}

/// Why a container's worktrees are locked, as `git worktree list` shows it
/// on the computer: Collab Desktop finds their records by it.
pub const LOCKED: &str = "Collab in Docker";

/// `git worktree add`, up to its own options. The computer cannot see a
/// container's folders, so a `git worktree prune` there would remove their
/// records: they are locked from the start.
pub(crate) fn add() -> &'static [&'static str] {
    if container() { &["worktree", "add", "--lock", "--reason", LOCKED] } else { &["worktree", "add"] }
}

/// `git worktree remove` of one of collab's, by path, also when its folder is
/// gone. The second `--force` is for the lock. collab never prunes: a record
/// whose folder is not in sight can be the other side's, or on a disk that
/// is not connected.
pub(crate) fn remove() -> &'static [&'static str] {
    if container() { &["worktree", "remove", "--force", "--force"] } else { &["worktree", "remove", "--force"] }
}

/// Removes collab's own worktree at `dir`, its files and its record.
pub(crate) fn discard(root: &Path, dir: &Path) {
    let d = dir.to_string_lossy();
    let record = || server::git(root, &[remove(), &[&d]].concat());
    // git leaves a folder it cannot read as a worktree: without the folder
    // it removes the record
    if record().is_none() && std::fs::remove_dir_all(dir).is_ok() {
        let _ = record();
    }
}

/// `git worktree move`: a locked one stays locked.
fn relocate() -> &'static [&'static str] {
    if container() { &["worktree", "move", "--force", "--force"] } else { &["worktree", "move"] }
}

/// What `git` says in `root`, or why it failed.
fn git_says(root: &Path, args: &[&str]) -> Result<String, String> {
    match Command::new("git").arg("-C").arg(root).args(args).output() {
        Ok(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).trim().to_owned()),
        Ok(o) => Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim())),
        Err(e) => Err(format!("git: {e}")),
    }
}

/// Renames branch `old` to `new`. A container has the repository's config
/// read-only, and `git branch -m` ends with an error there after it renamed
/// the branch: the same is done without that write. As git does, it moves
/// the HEAD of each worktree on the branch and of no other, and refuses a
/// branch in a rebase or bisect, which would end on the old name. A run that
/// stopped half way can be run again.
fn rename_branch(root: &Path, old: &str, new: &str) -> Result<(), String> {
    let git = |args: &[&str]| git_says(root, args);
    if !container() {
        return git(&["branch", "-m", old, new]).map(drop);
    }
    let (from, to) = (format!("refs/heads/{old}"), format!("refs/heads/{new}"));
    // by git's own records: a worktree's folder can be out of sight
    let common = root.join(git(&["rev-parse", "--git-common-dir"])?);
    let linked = std::fs::read_dir(common.join("worktrees")).into_iter().flatten().flatten().map(|d| d.path());
    let mut on_branch = Vec::new();
    for dir in std::iter::once(common.clone()).chain(linked) {
        let busy = |file| std::fs::read_to_string(dir.join(file)).is_ok_and(|b| b.trim() == from || b.trim() == old);
        let git_dir = dir.to_string_lossy().into_owned();
        match git(&["--git-dir", &git_dir, "symbolic-ref", "--quiet", "HEAD"]) {
            Ok(head) if head == from => on_branch.push(git_dir),
            Err(_) if ["rebase-merge/head-name", "rebase-apply/head-name", "BISECT_START"].into_iter().any(busy) => {
                return Err(format!("branch {old} is in a rebase or bisect. End that first."));
            }
            _ => {}
        }
    }
    let heads = |branch: &str| on_branch.iter().try_for_each(|dir| git(&["--git-dir", dir, "symbolic-ref", "HEAD", branch]).map(drop));
    // each only while the other name is at the same commit
    let remove = |branch: &str, other: &str| git(&["update-ref", "-d", branch, other]).map(drop);
    let made = git(&["rev-parse", "--verify", "--quiet", &to]).is_err();
    if made {
        git(&["update-ref", &to, &from, ""])?;
    }
    heads(&to).and_then(|()| remove(&from, &to)).inspect_err(|_| {
        if heads(&from).is_ok() && made {
            let _ = remove(&to, &from);
        }
    })
}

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
    let branch = branch(name).to_string();
    let d = dir.to_string_lossy();
    // its record from before, when only the folder was removed: git adds no
    // other at that path
    let _ = git(&[remove(), &[&d]].concat());
    if git(&[add(), &["-b", &branch, &d]].concat()) || git(&[add(), &[&d, &branch]].concat()) {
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
    let git = |args: &[&str]| git_says(&paths.root, args);
    rename_free(paths, new)?;
    let trees = paths.data.join("worktrees");
    let (from, to) = (trees.join(old), trees.join(new));
    let env = paths.data.join("env");
    let prompt = prompt_file(paths, old);
    let (ob, nb) = (branch(old).to_string(), branch(new).to_string());
    let moved = from.exists();
    if moved {
        rename_branch(&paths.root, &ob, &nb)?;
        if let Err(e) = git(&[relocate(), &[&from.to_string_lossy(), &to.to_string_lossy()]].concat()) {
            let _ = rename_branch(&paths.root, &nb, &ob);
            return Err(e);
        }
    }
    if env.join(old).exists()
        && let Err(e) = std::fs::rename(env.join(old), env.join(new))
    {
        if moved {
            let _ = git(&[relocate(), &[&to.to_string_lossy(), &from.to_string_lossy()]].concat());
            let _ = rename_branch(&paths.root, &nb, &ob);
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
    let branch = branch(new);
    let r = format!("refs/heads/{branch}");
    let has =
        Command::new("git").arg("-C").arg(&paths.root).args(["rev-parse", "--verify", "--quiet", &r]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    match has {
        Ok(s) if s.success() => Err(format!("branch {branch} is there already")),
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
    let git = |args: &[&str]| git_says(&paths.root, args);
    let at = |b: &str| git(&["rev-parse", "--verify", "--quiet", &format!("refs/heads/{b}")]).ok();
    let (ob, nb) = (branch(old).to_string(), branch(new).to_string());
    let (trees, env) = (paths.data.join("worktrees"), paths.data.join("env"));
    let (from, to) = (trees.join(old), trees.join(new));
    let (prompt, new_prompt) = (prompt_file(paths, old), prompt_file(paths, new));
    let branch = (at(&ob), at(&nb));
    // a container's rename has the branch under both names for a moment, at
    // one commit
    let both = branch.0.is_some() && branch.1.is_some() && !(container() && branch.0 == branch.1);
    // nothing moves when one is
    for (both, what) in [
        (both, ob.clone()),
        (from.exists() && to.exists(), from.display().to_string()),
        (env.join(old).exists() && env.join(new).exists(), env.join(old).display().to_string()),
        (prompt.exists() && new_prompt.exists(), prompt.display().to_string()),
    ] {
        if both {
            return Err(format!("{what} is there under both @{old}'s and @{new}'s names"));
        }
    }
    if branch.0.is_some() {
        rename_branch(&paths.root, &ob, &nb)?;
    }
    if from.exists() {
        git(&[relocate(), &[&from.to_string_lossy(), &to.to_string_lossy()]].concat())?;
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
        // its record from before, as in workdir_for
        let _ = Command::new("git").arg("-C").arg(&paths.root).args(remove()).arg(&dir).stdout(Stdio::null()).stderr(Stdio::null()).status();
        cmd.arg("-C").arg(&paths.root).args(add()).args(["--quiet", "--detach"]).arg(&dir).arg(head);
    }
    (cmd, dir)
}

/// Advance an idle member branch, without changing another worktree's files.
/// Return the old and new HEAD only when the checked-out branch moved.
pub(crate) fn advance_member_branch(
    root: &Path,
    tree: &Path,
    name: &str,
    flow: MainFlow,
    stopped: &dyn Fn() -> bool,
) -> Result<Option<(String, String)>, &'static str> {
    use crate::runtime::hub::{git_ok_within, git_out_within, git_text_within};
    use std::time::Duration;

    if !tree.is_dir() {
        return Ok(None);
    }
    const LIMIT: Duration = Duration::from_secs(5);
    let git = |dir: &Path, args: &[&str]| git_out_within(dir, args, LIMIT, stopped);
    let branch = format!("refs/heads/{}", branch(name));
    let old = git(root, &["rev-parse", "--verify", &branch]).ok_or("cannot read the member branch")?;
    let main = git(root, &["rev-parse", "--verify", "HEAD"]).ok_or("cannot read the main checkout")?;
    if old == main {
        return Ok(None);
    }
    // its tip is a commit of main, now or, in the stack flow, before a move:
    // it has no commit of its own. The refs of the moves stay when the flow
    // changes
    let text = |dir: &Path, args: &[&str]| git_text_within(dir, args, 4 << 20, LIMIT, stopped);
    let fork = if flow == MainFlow::Stack {
        server::fork_point(&|args: &[&str]| text(root, args), &old).map(|fork| (fork.at, fork.moved))
    } else {
        git(root, &["merge-base", &old, &main]).map(|at| (at, false))
    };
    let (base, moved) = fork.ok_or("cannot find a common base")?;
    if base != old {
        return Ok(None);
    }

    let tree = crate::platform::paths::canonical(tree).map_err(|_| "cannot resolve the member worktree")?;
    let entries = git_text_within(root, &["worktree", "list", "--porcelain", "-z"], 1 << 20, LIMIT, stopped).ok_or("cannot list the repository worktrees")?;
    let mut member_found = false;
    let mut member_has_branch = false;
    for entry in entries.split("\0\0") {
        let mut fields = entry.split('\0');
        let Some(path) = fields.next().and_then(|field| field.strip_prefix("worktree ")) else { continue };
        let own = Path::new(path) == tree;
        member_found |= own;
        if fields.any(|field| field.strip_prefix("branch ") == Some(&branch)) {
            if !own {
                return Err("the member branch is checked out in another worktree");
            }
            member_has_branch = true;
        }
    }
    if !member_found {
        return Err("the member worktree is not registered in this repository");
    }
    if member_has_branch {
        let status = git(&tree, &["status", "--porcelain", "--untracked-files=no", "--ignore-submodules=none"]).ok_or("cannot check the member worktree")?;
        if !status.is_empty() {
            return Err("the member worktree has changed tracked files");
        }
        if git(&tree, &["symbolic-ref", "HEAD"]).as_deref() != Some(&branch) {
            return Err("the member worktree changed branches");
        }
        if moved {
            // the tree is DATA/worktrees/NAME
            let data = tree.ancestors().nth(2).ok_or("cannot resolve the member worktree")?;
            server::leave_old_main(data, name, &tree, &branch, &old, &main, &|args: &[&str]| text(&tree, args))?;
        } else if !git_ok_within(&tree, &["merge", "--ff-only", "--no-autostash", "--no-overwrite-ignore", "--no-stat", &main], LIMIT, stopped) {
            return Err("Git refused the fast-forward, or it was interrupted; check for files in the way");
        }
        Ok(Some((old, main)))
    } else {
        git(root, &["update-ref", &branch, &main, &old]).ok_or("cannot advance the member branch ref")?;
        Ok(None)
    }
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
        builds.extend(dirs.flatten().map(|d| d.path()).filter(|d| d.is_dir()).map(|d| d.join("target")));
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

#[cfg(test)]
mod tests;
