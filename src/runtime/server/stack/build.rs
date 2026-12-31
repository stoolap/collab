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

//! `collab stack pr` and `collab stack adopt`: a pull request branch made
//! from commits of the stack, and what collab knows of it. Collab picks the
//! commits in a detached worktree in the caller's scratch directory. The
//! branch moves once, when all are picked, and only from the head that the
//! build began at: no half-made branch is ever there.
//!
//! The build's row is written before its first git call that changes
//! anything, and each pick is stored as it is made. A build that a stop, a
//! conflict or a restart cut goes on from the last stored pick.

use super::history::patch_ids;
use super::*;
use crate::platform::proc::SayOrigin;
use crate::platform::scratch;
use crate::store::{Fate, StackBuild};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::process::Command;

pub(crate) const HELLO: &str = "collab-stack ";
/// The most each git call may take. A commit is signed where the user's git
/// says so, and a signing program can wait for a password.
pub(super) const GIT_TIME: Duration = Duration::from_secs(60);

#[derive(Serialize, Deserialize)]
pub(crate) struct Request {
    /// The member that asks, or the user.
    pub name: String,
    pub member: bool,
    pub ask: Ask,
}

/// `names` are tasks, commits and ranges, as the caller wrote them.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Ask {
    Pr { branch: String, names: Vec<String> },
    Continue { branch: String },
    Abort { branch: String },
    Adopt { branch: String, names: Vec<String> },
    Sync,
}

/// Serves one connection whose first line had `request` after `HELLO`: the
/// answer, or "error: " and why. `origin`: whose process sent it, if the
/// system says so.
pub(in crate::runtime::server) fn serve(group: &door::Group, request: &[u8], mut stream: Stream, origin: Option<SayOrigin>) -> io::Result<()> {
    let hub = &*group.hub;
    let Ok(Request { name, member, ask }) = serde_json::from_slice(request) else { return Err(io::Error::other("refused an invalid collab stack")) };
    let open = hub.verifies.open(&name, &stream)?;
    let stop = || open.stopped() || hub.is_stopping();
    // a sync of the user can accept other files on main: a member's shell
    // that says it is the user cannot
    let is_member = member || matches!(ask, Ask::Sync) && !matches!(origin, Some(SayOrigin::Person) | None);
    let caller = Caller { hub, root: &group.root, data: &group.data, name: &name, member: is_member, limit: GIT_TIME, stop: &stop };
    let said = match hub.admit() {
        None => Err("Collab is closing.".to_owned()),
        Some(_) if !hub::valid_name(&name) || (member && !hub.may_join(&name)) => Err(format!("{name:?} is not a member of this group.")),
        Some(_work) => caller.answer(&ask),
    };
    match said {
        Ok(text) => stream.write_all(text.as_bytes()),
        Err(why) => write!(stream, "error: {why}"),
    }
}

/// Why a git call did not go well.
pub(super) enum Fault {
    Stopped,
    Late,
    /// What git said.
    Failed(String),
}

/// How the pick of a commit ended.
pub(super) enum Pick {
    /// In this new commit.
    Made(String),
    /// The branch had its change already.
    Empty,
    /// These files conflict.
    Conflict(Vec<String>),
}

/// Who asks, and where. For a move of the stack it can be the worker.
pub(super) struct Caller<'a> {
    pub hub: &'a Hub,
    pub root: &'a Path,
    pub data: &'a Path,
    pub name: &'a str,
    /// A member, not the user.
    pub member: bool,
    pub limit: Duration,
    pub stop: &'a dyn Fn() -> bool,
}

pub(super) fn stored<T>(result: stoolap::Result<T>) -> Result<T, String> {
    result.map_err(|e| format!("Collab could not read or store its record: {e}"))
}

pub(super) fn short(sha: &str) -> &str {
    &sha[..sha.len().min(7)]
}

fn hex(text: &str) -> bool {
    (4..=64).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn reference(branch: &str) -> String {
    format!("refs/heads/{branch}")
}

/// The commits `shas` as the caller writes them.
fn listed<'s>(shas: impl Iterator<Item = &'s str>) -> String {
    shas.map(short).collect::<Vec<_>>().join(" ")
}

impl Caller<'_> {
    pub(super) fn answer(&self, ask: &Ask) -> Result<String, String> {
        in_use(self.hub)?;
        let _turn = self.turn()?;
        match ask {
            Ask::Pr { branch, names } => self.pr(branch, names),
            Ask::Continue { branch } => self.go_on(branch),
            Ask::Abort { branch } => self.abort(branch),
            Ask::Adopt { branch, names } => self.adopt(branch, names),
            Ask::Sync => self.sync(|branches| prs::read(self.root, branches, self.stop)),
        }
    }

    /// Waits until no other call changes a branch or the stack.
    pub(super) fn turn(&self) -> Result<MutexGuard<'_, ()>, String> {
        let start = Instant::now();
        loop {
            if (self.stop)() {
                return Err("It was stopped before it started. Nothing changed.".into());
            }
            match self.hub.stack_build.try_lock() {
                Ok(turn) => return Ok(turn),
                Err(std::sync::TryLockError::Poisoned(e)) => return Ok(e.into_inner()),
                Err(std::sync::TryLockError::WouldBlock) if start.elapsed() >= self.limit => {
                    return Err("Another `collab stack` call still runs. Try again when it ends.".into());
                }
                Err(std::sync::TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(20)),
            }
        }
    }

    /// What git prints of the repository.
    pub(super) fn read(&self, args: &[&str]) -> Option<String> {
        hub::git_text_within(self.root, args, STACK_BYTES, self.limit, self.stop)
    }

    /// Runs a git call that makes commits or files in `dir`.
    pub(super) fn run(&self, dir: &Path, args: &[&str]) -> Result<(), Fault> {
        let mut cmd = Command::new("git");
        cmd.arg("-C").arg(dir).args(args).env("GIT_TERMINAL_PROMPT", "0").env("GIT_EDITOR", "true");
        match run_limited(&mut cmd, self.limit, self.stop) {
            Ok((End::Exit(status), _)) if status.success() => Ok(()),
            Ok((End::Exit(_), said)) => Err(Fault::Failed(said.lines().filter(|l| !l.starts_with("hint: ")).collect::<Vec<_>>().join("\n"))),
            Ok((End::Late, _)) => Err(Fault::Late),
            Ok((End::Stopped, _)) => Err(Fault::Stopped),
            Err(e) => Err(Fault::Failed(e.to_string())),
        }
    }

    fn head(&self, branch: &str) -> Option<String> {
        git(self.root, &["rev-parse", "--verify", "--quiet", &reference(branch)])
    }

    /// Commit `sha` as a line shows it.
    pub(super) fn shown(&self, sha: &str) -> String {
        let title = git(self.root, &["log", "-1", "--no-show-signature", "--format=%s", sha]).unwrap_or_default();
        format!("{} {title}", short(sha))
    }

    fn valid_branch(&self, branch: &str) -> Result<(), String> {
        if branch.starts_with('-') || branch == "HEAD" || git(self.root, &["check-ref-format", &reference(branch)]).is_none() {
            return Err(format!("{branch:?} is not a branch name."));
        }
        if branch == "main" { Err("main is the stack itself. Name a pull request branch.".into()) } else { Ok(()) }
    }

    /// Refuses a branch that a worktree has checked out: its files would not
    /// follow the branch.
    fn not_checked_out(&self, branch: &str) -> Result<(), String> {
        let trees = git(self.root, &["worktree", "list", "--porcelain"]).ok_or("Git could not list the worktrees.")?;
        let line = format!("branch {}", reference(branch));
        match trees.split("\n\n").find(|tree| tree.lines().any(|l| l == line)) {
            Some(tree) => {
                let at = tree.lines().find_map(|l| l.strip_prefix("worktree ")).unwrap_or("a worktree");
                Err(format!("{branch} is checked out in {at}. Check out another branch there, then try again."))
            }
            None => Ok(()),
        }
    }

    fn build_of(&self, branch: &str) -> Result<Option<StackBuild>, String> {
        Ok(stored(self.hub.read(|s| s.stack_builds()))?.into_iter().find(|build| build.branch == branch))
    }

    fn no_build(&self, branch: &str) -> Result<(), String> {
        match self.build_of(branch)? {
            Some(build) => Err(format!(
                "A build of {branch} by @{} did not end. Run `collab stack pr --continue {branch}` to go on, or `collab stack pr --abort {branch}` to remove it.",
                build.member
            )),
            None => Ok(()),
        }
    }

    /// The build of `branch` that this caller may go on with or remove.
    fn own_build(&self, branch: &str) -> Result<StackBuild, String> {
        let build = self.build_of(branch)?.ok_or_else(|| format!("{branch} has no build that did not end."))?;
        if self.member && build.member != self.name {
            return Err(format!("The build of {branch} is @{}'s, with their resolution in it. Ask them, or the user.", build.member));
        }
        Ok(build)
    }

    /// The commits of the stack that `names` name, each once, in the
    /// stack's order: there each comes after what it was made on.
    fn named(&self, names: &[String]) -> Result<Vec<String>, String> {
        let stack = Stack::read(&|args: &[&str]| self.read(args))?;
        let shas = stack.shas();
        let tasks = stored(self.hub.read(|s| s.stack_tasks(&shas)))?;
        let one = |name: &str| {
            let start = name.to_ascii_lowercase();
            let found: Vec<&str> = if hex(name) { shas.iter().copied().filter(|sha| sha.starts_with(&start)).collect() } else { Vec::new() };
            match found[..] {
                [sha] => Ok(sha.to_owned()),
                [] => Err(format!("{name} is not a task, or a commit of the stack. `collab stack` lists them.")),
                _ => Err(format!("{name} names {} of the stack. Write more of its id.", counted(found.len()))),
            }
        };
        let mut wanted = HashSet::new();
        for name in names {
            if let Some((from, to)) = name.split_once("..") {
                let to = one(to)?;
                let range = if hex(from) { self.read(&["rev-list", &format!("{from}..{to}"), &format!("^{ORIGIN}")]) } else { None };
                let range = range.ok_or_else(|| format!("Git does not know the range {name}."))?;
                if range.is_empty() {
                    return Err(format!("The range {name} has no commit of the stack."));
                }
                wanted.extend(range.lines().map(str::to_owned));
                continue;
            }
            // a number is a task first: few commit ids have only digits
            let task = name.parse::<i64>().ok().filter(|_| name.bytes().all(|b| b.is_ascii_digit()));
            match task {
                Some(id) if stored(self.hub.read(|s| s.task(id)))?.is_some() => {
                    let before = wanted.len();
                    wanted.extend(tasks.iter().filter(|(_, (task, _))| *task == id).map(|(sha, _)| sha.clone()));
                    if wanted.len() == before && !tasks.values().any(|(task, _)| *task == id) {
                        return Err(format!("Task {id} has no commit in the stack. `collab stack` lists those that have."));
                    }
                }
                _ => _ = wanted.insert(one(name)?),
            }
        }
        Ok(shas.into_iter().filter(|sha| wanted.contains(*sha)).map(str::to_owned).collect())
    }

    /// A new, empty folder for a build to work in: in the scratch of the
    /// caller's task, or in the caller's own. It is no folder that was there,
    /// nor one of `builds`, whose folder can be gone for a while.
    fn place(&self, builds: &[StackBuild]) -> Result<String, String> {
        let root = scratch::root(self.data)?;
        let task = if self.member { self.hub.read(|s| verify::task_of(s, self.name, None)).ok() } else { None };
        let dir = match task {
            Some(id) => scratch::task_dir(&root, self.name, id),
            None => scratch::member_dir(&root, self.name),
        };
        let all = dir.map_err(|e| e.to_string())?.join("stack");
        let failed = |e: io::Error| format!("Collab could not make a folder in {}: {e}", all.display());
        std::fs::create_dir_all(&all).map_err(failed)?;
        let mut n = 1;
        loop {
            let dir = all.join(n.to_string());
            let text = dir.to_string_lossy().into_owned();
            if !builds.iter().any(|build| build.dir == text) {
                match std::fs::create_dir(&dir) {
                    Ok(()) => return Ok(text),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(failed(e)),
                }
            }
            n += 1;
        }
    }

    /// Removes a build's worktree at `dir`. Files there that are of no
    /// worktree are someone's own, and stay.
    fn clear(&self, dir: &Path) {
        if dir.join(".git").is_file() {
            worktree::discard(self.root, dir);
        } else {
            let _ = std::fs::remove_dir(dir);
            // the record of a folder that is gone
            let _ = git(self.root, &[worktree::remove(), &[&dir.to_string_lossy()]].concat());
        }
    }

    /// Refuses a new branch that git cannot have beside another: `fix` and
    /// `fix/a`. It would refuse only the last step of the build.
    fn no_clash(&self, branch: &str, builds: &[StackBuild]) -> Result<(), String> {
        let there = self.read(&["for-each-ref", "--format=%(refname:lstrip=2)", "refs/heads/"]).ok_or("Git could not list the branches.")?;
        let under = |a: &str, b: &str| a.strip_prefix(b).is_some_and(|rest| rest.starts_with('/'));
        match there.lines().chain(builds.iter().map(|build| build.branch.as_str())).find(|other| under(branch, other) || under(other, branch)) {
            Some(other) => Err(format!("Git cannot have {branch} beside the branch {other}. Use another name.")),
            None => Ok(()),
        }
    }

    fn pr(&self, branch: &str, names: &[String]) -> Result<String, String> {
        self.valid_branch(branch)?;
        if crate::platform::git::branch_member(branch).is_some() {
            return Err(format!("{branch} is a member's own branch. Name another branch for the pull request."));
        }
        self.no_build(branch)?;
        let named = self.named(names)?;
        let old = self.head(branch);
        let (known, set, builds) = stored(self.hub.read(|s| Ok((s.stack_branch(branch)?, s.stack_set(branch)?, s.stack_builds()?))))?;
        let released = known.as_ref().is_some_and(|b| b.released);
        match (&old, known.as_ref().map(|b| &b.head)) {
            (Some(head), Some(known)) if head != known => {
                return Err(format!(
                    "{branch} is at {}, and collab knows it at {}: another program moved it. Run `collab stack adopt {branch}` if it carries the same stack \
                     commits. Else name all that it carries: `collab stack adopt {branch} TASK|SHA...`. Then try again.",
                    short(head),
                    short(known)
                ));
            }
            (Some(_), None) => {
                return Err(format!(
                    "{branch} is there, and collab does not know what it carries. Run `collab stack adopt {branch} TASK|SHA...` with all its stack commits, \
                     then try again."
                ));
            }
            (Some(_), Some(_)) if released => {
                return Err(format!(
                    "The pull request of {branch} closed without a merge, so its commits do not count as on this branch. To use the branch again, run `collab stack \
                     adopt {branch}`, then try again."
                ));
            }
            (Some(_), Some(_)) => self.not_checked_out(branch)?,
            // its pull request can still be open
            (None, Some(known)) => {
                return Err(format!(
                    "There is no local branch {branch}, and collab knows what it carries at {}. Its pull request can still be open. Restore it: \
                     `git branch {branch} {known}`. If GitHub has a newer head: `git fetch origin {branch}:{branch}`. Then try again. For a new pull \
                     request, use another name.",
                    short(known)
                ));
            }
            (None, None) => self.no_clash(branch, &builds)?,
        }
        let carried = |sha: &str| set.iter().any(|c| c.sha == sha);
        let (had, todo): (Vec<&str>, Vec<&str>) = named.iter().map(String::as_str).partition(|sha| carried(sha));
        let had = if had.is_empty() { String::new() } else { format!("It carried these before: {}\n", listed(had.into_iter())) };
        if todo.is_empty() {
            return Ok(format!("{branch} has nothing to add.\n{had}"));
        }
        let at = match &old {
            Some(head) => head.clone(),
            None => git(self.root, &["rev-parse", "--verify", "--quiet", ORIGIN]).ok_or("There is no origin/main.")?,
        };
        let dir = self.place(&builds)?;
        let build = StackBuild { branch: branch.to_owned(), member: self.name.to_owned(), dir, old, at: at.clone(), conflict: false };
        if let Err(why) = stored(self.hub.write(|s| s.start_stack_build(&build, &todo))) {
            self.clear(Path::new(&build.dir));
            return Err(why);
        }
        self.pick_all(&build, at, false, true).map(|text| text + &had)
    }

    /// `--continue`: ends the resolved commit, then picks the others.
    fn go_on(&self, branch: &str) -> Result<String, String> {
        let build = self.own_build(branch)?;
        let at = if build.conflict { self.resolved(&build)? } else { build.at.clone() };
        self.pick_all(&build, at, build.conflict, false)
    }

    /// Commits what the member resolved, or takes the commit that they made
    /// of it. Where the build is then. A fault keeps the resolution.
    fn resolved(&self, build: &StackBuild) -> Result<String, String> {
        let StackBuild { branch, dir, at, .. } = build;
        let commits = stored(self.hub.read(|s| s.stack_build_commits(branch)))?;
        let sha = &commits.iter().find(|c| c.left).ok_or("The build has no commit left.")?.sha;
        let tree = Path::new(dir);
        if !tree.join(".git").exists() {
            return Err(format!(
                "The worktree {dir} is gone, and the resolution of {} with it. {branch} is not changed. Run `collab stack pr --abort {branch}`, then \
                 `collab stack pr {branch} {}` to start again.",
                self.shown(sha),
                listed(commits.iter().map(|c| c.sha.as_str()))
            ));
        }
        let open = git(tree, &["-c", "core.quotePath=false", "diff", "--name-only"]).ok_or_else(|| format!("Git could not read {dir}."))?;
        if !open.is_empty() {
            // git lists one with a conflict twice
            let mut files: Vec<&str> = open.lines().collect();
            files.dedup();
            return Err(format!("These files in {dir} have changes that are not staged: {}. Resolve them, run `git add`, then try again.", files.join(", ")));
        }
        let head = |of: &str| git(tree, &["rev-parse", "--verify", "--quiet", of]);
        let picks = head("CHERRY_PICK_HEAD").as_deref() == Some(sha) && head("HEAD").as_deref() == Some(at);
        let made = if picks && self.is_empty(tree) {
            git(tree, &["reset", "--quiet", "--hard"]).ok_or_else(|| format!("Git could not end the pick in {dir}."))?;
            None
        } else {
            if picks && let Err(fault) = self.run(tree, &["cherry-pick", "--continue"]) {
                unlock(tree);
                return Err(format!("{}\nThe resolution is still in {dir}. Run `collab stack pr --continue {branch}` to try again.", self.why(&fault, sha)));
            }
            // git's commit now, or the one that the member made of the pick
            let made = head("HEAD").filter(|_| head("HEAD^").as_deref() == Some(at)).ok_or_else(|| {
                format!(
                    "{dir} does not have the pick of {} as one commit on {}. Run `collab stack pr --abort {branch}`, then start again.",
                    self.shown(sha),
                    short(at)
                )
            })?;
            Some(made)
        };
        let now = made.clone().unwrap_or_else(|| at.clone());
        stored(self.hub.write(|s| s.stack_picked(branch, sha, made.as_deref(), &now)))?;
        Ok(now)
    }

    /// Whether the pick in `tree` changes nothing.
    fn is_empty(&self, tree: &Path) -> bool {
        git(tree, &["rev-parse", "--verify", "--quiet", "CHERRY_PICK_HEAD"]).is_some() && git(tree, &["diff", "--cached", "--quiet", "HEAD"]).is_some()
    }

    fn why(&self, fault: &Fault, sha: &str) -> String {
        match fault {
            Fault::Stopped => format!("It was stopped at {}.", self.shown(sha)),
            Fault::Late => {
                format!(
                    "Git did not end in {} s at {}. If git signs commits, its signing program can wait for a password.",
                    self.limit.as_secs(),
                    self.shown(sha)
                )
            }
            Fault::Failed(said) => format!("Git could not pick {}:\n{said}", self.shown(sha)),
        }
    }

    /// Picks what is left of `build` from commit `at`, then moves the branch.
    /// `made`: its worktree is there, at `at`. A `first` call that is stopped
    /// leaves nothing.
    fn pick_all(&self, build: &StackBuild, mut at: String, mut made: bool, first: bool) -> Result<String, String> {
        let StackBuild { branch, dir, .. } = build;
        let tree = Path::new(dir);
        let commits = stored(self.hub.read(|s| s.stack_build_commits(branch)))?;
        for sha in commits.iter().filter(|c| c.left).map(|c| &c.sha) {
            let mut pick = || {
                if !made {
                    // what a cut call left; `add` takes an empty folder
                    if !first {
                        self.clear(tree);
                    }
                    self.run(self.root, &[worktree::add(), &["--quiet", "--detach", "--force", dir, &at]].concat())?;
                    made = true;
                }
                self.pick(tree, sha, &[])
            };
            let picked = match pick() {
                Ok(Pick::Made(new)) => {
                    at = new;
                    Some(at.as_str())
                }
                Ok(Pick::Empty) => None,
                Ok(Pick::Conflict(files)) => {
                    stored(self.hub.write(|s| s.stack_conflict(branch)))?;
                    return Err(self.conflict(build, sha, &files));
                }
                Err(fault) => {
                    self.clear(tree);
                    let why = self.why(&fault, sha);
                    if first && matches!(fault, Fault::Stopped) {
                        stored(self.hub.write(|s| s.drop_stack_build(branch)))?;
                        return Err(format!("{why} Nothing is left of the build, and {branch} is not changed."));
                    }
                    let left = stored(self.hub.read(|s| s.stack_build_commits(branch)))?.iter().filter(|c| c.left).count();
                    return Err(format!(
                        "{why}\n{branch} is not changed. The build keeps {} of {}. Run `collab stack pr --continue {branch}` to go on, or `collab stack pr \
                         --abort {branch}` to remove it.",
                        commits.len() - left,
                        counted(commits.len())
                    ));
                }
            };
            stored(self.hub.write(|s| s.stack_picked(branch, sha, picked, &at)))?;
        }
        self.finish(build, &at)
    }

    /// Picks commit `sha` in `tree`, with `options` of `git cherry-pick`.
    pub(super) fn pick(&self, tree: &Path, sha: &str, options: &[&str]) -> Result<Pick, Fault> {
        // a resolution that git remembers is still for the member to stage
        let ran = self.run(tree, &[&["-c", "rerere.autoUpdate=false", "cherry-pick"], options, &[sha]].concat());
        let Err(fault) = ran else {
            return git(tree, &["rev-parse", "HEAD"]).map(Pick::Made).ok_or_else(|| Fault::Failed("git did not name the new commit".into()));
        };
        if !matches!(fault, Fault::Failed(_)) {
            return Err(fault);
        }
        let files = git(tree, &["-c", "core.quotePath=false", "diff", "--name-only", "--diff-filter=U"]).unwrap_or_default();
        if !files.is_empty() {
            return Ok(Pick::Conflict(files.lines().map(str::to_owned).collect()));
        }
        if self.is_empty(tree) && git(tree, &["reset", "--quiet", "--hard"]).is_some() {
            return Ok(Pick::Empty);
        }
        Err(fault)
    }

    /// Moves the branch to `at` and stores what it carries. A call that was
    /// cut between the two finds the branch there already.
    fn finish(&self, build: &StackBuild, at: &str) -> Result<String, String> {
        let StackBuild { branch, dir, old, .. } = build;
        let head = self.head(branch);
        if head.as_deref() != Some(at) {
            if head != *old {
                return Err(format!(
                    "{branch} moved after this build began, and collab did not move it back. Run `collab stack pr --abort {branch}`, then `collab stack adopt \
                     {branch}`."
                ));
            }
            let again = |why: String| format!("{why}\nAll commits are picked. Run `collab stack pr --continue {branch}` to move the branch.");
            self.not_checked_out(branch).map_err(again)?;
            // no old value: there must be no such branch
            git(self.root, &["update-ref", "-m", "collab stack pr", &reference(branch), at, old.as_deref().unwrap_or_default()])
                .ok_or_else(|| again(format!("Git could not move {branch}.")))?;
        }
        let commits = stored(self.hub.read(|s| s.stack_build_commits(branch)))?;
        let landed = stored(self.hub.write(|s| s.finish_stack_build(branch, at)))?;
        self.hub.pr_poll.wake(false);
        self.clear(Path::new(dir));
        let base = match old {
            Some(old) => short(old).to_owned(),
            None => format!("origin/main ({})", git(self.root, &["merge-base", at, ORIGIN]).as_deref().map_or("not known", short)),
        };
        let (made, empty): (Vec<_>, Vec<_>) = commits.iter().partition(|c| c.picked.is_some());
        let mut out = format!("{branch} is at {}: {} picked on {base}. Nothing is pushed.\n", short(at), counted(made.len()));
        for commit in empty {
            let _ = writeln!(out, "No new commit for {}: the branch has its content already. It counts as carried.", self.shown(&commit.sha));
        }
        for (sha, pr) in landed {
            let how = pr.map_or_else(|| "origin/main got its change".to_owned(), |pr| format!("PR #{pr} merged with it"));
            let _ = writeln!(out, "{} left the stack during the build: {how}. {branch} does not count as its carrier.", self.shown(&sha));
        }
        Ok(out)
    }

    /// What the member is to do about the conflict of `sha` in `files`, and
    /// the commits that it can depend on.
    fn conflict(&self, build: &StackBuild, sha: &str, files: &[String]) -> String {
        let StackBuild { branch, dir, .. } = build;
        let mut out = format!(
            "{} conflicts. {branch} is not changed.\nFiles: {}\nResolve them in {dir} and run `git add` there. Then run `collab stack pr --continue {branch}`. \
             To give up, run `collab stack pr --abort {branch}`.",
            self.shown(sha),
            files.join(", ")
        );
        let paths: Vec<String> = files.iter().map(|file| format!(":(top,literal){file}")).collect();
        // the stack can have moved since the build began
        let now = match self.hub.read(|s| s.stack_fate(sha)) {
            Ok(Fate::Now(now)) => now,
            Ok(Fate::Landed { .. }) => return out,
            Err(_) => sha.to_owned(),
        };
        let range = format!("{ORIGIN}..{now}^");
        let args = ["log", "--no-show-signature", "--reverse", "--topo-order", "--format=%H %s", &range, "--"];
        let args: Vec<&str> = args.into_iter().chain(paths.iter().map(String::as_str)).collect();
        let before = self.read(&args).and_then(|log| titled(&log)).unwrap_or_default();
        let known = self.hub.read(|s| {
            let shas: Vec<&str> = before.iter().map(|(sha, _)| sha.as_str()).collect();
            Ok::<_, stoolap::Error>((s.stack_sets()?, s.stack_build_commits(branch)?, s.stack_tasks(&shas)?))
        });
        let Ok((sets, commits, tasks)) = known else { return out };
        let here = |sha: &str| commits.iter().any(|c| c.sha == sha) || sets.iter().any(|c| c.branch == *branch && c.sha == sha);
        let missing: Vec<_> = before.iter().filter(|(sha, _)| !here(sha)).collect();
        if missing.is_empty() {
            return out;
        }
        out.push_str("\nThese earlier commits of the stack change the same files, and the branch does not carry them:");
        for (sha, title) in &missing {
            let _ = write!(out, "\n- {} {title}", short(sha));
            if let Some((id, _)) = tasks.get(sha) {
                let _ = write!(out, " · task {id}");
            }
            let on = carriers(&[sha], &sets);
            if !on.is_empty() {
                let _ = write!(out, " · {on}");
            }
        }
        let _ = write!(
            out,
            "\nIf {} needs one of them, run `--abort`, then `collab stack pr {branch}` with {} and that commit.",
            short(sha),
            listed(commits.iter().map(|c| c.sha.as_str()))
        );
        out
    }

    fn abort(&self, branch: &str) -> Result<String, String> {
        let build = self.own_build(branch)?;
        let left = stored(self.hub.read(|s| s.stack_build_commits(branch)))?.iter().any(|c| c.left);
        // cut between the move of the branch and its record
        if !left && build.old.as_ref() != Some(&build.at) && self.head(branch).as_ref() == Some(&build.at) {
            return Err(format!("The branch {branch} is complete. Run `collab stack pr --continue {branch}` to store what it carries."));
        }
        self.clear(Path::new(&build.dir));
        stored(self.hub.write(|s| s.drop_stack_build(branch)))?;
        let state = if build.old.is_some() { "is not changed" } else { "was not made" };
        Ok(format!("The build is removed. The branch {branch} {state}.\n"))
    }

    fn adopt(&self, branch: &str, names: &[String]) -> Result<String, String> {
        self.valid_branch(branch)?;
        self.no_build(branch)?;
        let head = self.head(branch).ok_or_else(|| format!("There is no local branch {branch}."))?;
        let (known, carried) = stored(self.hub.read(|s| Ok((s.stack_branch(branch)?, s.stack_set(branch)?))))?;
        let before: HashMap<String, Option<String>> = carried.iter().map(|c| (c.sha.clone(), c.picked.clone())).collect();
        let set = if !names.is_empty() {
            self.named(names)?
        } else if known.is_some() {
            carried.into_iter().map(|c| c.sha).collect()
        } else {
            return Err(format!("Collab does not know {branch}. Name the stack commits that it carries: `collab stack adopt {branch} TASK|SHA...`."));
        };
        let on = self.read(&["rev-list", "--no-merges", &head, &format!("^{ORIGIN}")]).ok_or("Git could not list the commits of the branch.")?;
        let on: Vec<&str> = on.lines().collect();
        let patches = |shas: &[&str]| patch_ids(self.root, shas, self.limit, self.stop).ok_or("Git could not compare the patches.");
        let by_patch: HashMap<String, String> = patches(&on)?.into_iter().map(|(sha, patch)| (patch, sha)).collect();
        let patches = patches(&set.iter().map(String::as_str).collect::<Vec<_>>())?;
        // a pair that a member resolved by hand has another patch
        let kept = |sha: &String| before.get(sha).cloned().flatten().filter(|picked| on.contains(&picked.as_str()));
        let pair = |sha: String| {
            let picked = patches.get(&sha).and_then(|patch| by_patch.get(patch)).cloned().or_else(|| kept(&sha));
            (sha, picked)
        };
        let set: Vec<(String, Option<String>)> = set.into_iter().map(pair).collect();
        stored(self.hub.write(|s| s.adopt_stack_branch(branch, &head, &set)))?;
        self.hub.pr_poll.wake(false);
        let mut out = format!("{branch} is known at {}. It carries {} of the stack.\n", short(&head), counted(set.len()));
        for (sha, _) in set.iter().filter(|(_, picked)| picked.is_none()) {
            let _ = writeln!(out, "No commit of the branch has the patch of {}. It counts as carried.", self.shown(sha));
        }
        Ok(out)
    }
}

/// Removes the locks that a git which collab ended left in its own worktree
/// `tree`.
fn unlock(tree: &Path) {
    for lock in ["index.lock", "HEAD.lock"] {
        if let Some(path) = git(tree, &["rev-parse", "--git-path", lock]) {
            let _ = std::fs::remove_file(tree.join(path));
        }
    }
}

#[cfg(all(test, unix))]
mod tests;
