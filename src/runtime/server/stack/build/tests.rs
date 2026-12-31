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

use super::*;
use crate::store::MergeNotice;

/// A group in the stack flow. On its main, past origin/main: "one" (task 1)
/// changes a, "two" (task 2) changes b, "three" (task 3) changes a again,
/// and "four", of no task, adds d. ann holds task 9.
struct Fixture {
    paths: Paths,
    hub: Option<Arc<Hub>>,
    server: Option<Server>,
    /// The commits one to four.
    made: Vec<String>,
    tmp: tempfile::TempDir,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.close();
    }
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = crate::platform::paths::canonical(tmp.path()).unwrap().join("repo");
        std::fs::create_dir(&root).unwrap();
        let mut f = Self { paths: Paths::new(root.clone(), root.join("sock")), hub: None, server: None, made: Vec::new(), tmp };
        f.git(&["init", "-q", "-b", "main"]);
        for (key, value) in [("user.name", "t"), ("user.email", "t@t"), ("commit.gpgSign", "false")] {
            f.git(&["config", key, value]);
        }
        for file in ["a", "b"] {
            std::fs::write(root.join(file), "base\n").unwrap();
        }
        f.git(&["add", "a", "b"]);
        f.git(&["commit", "-q", "-m", "base"]);
        f.git(&["update-ref", ORIGIN, "main"]);
        main_flow(&f.paths, Some(MainFlow::Stack)).unwrap();
        f.start();
        for (task, file, title) in [(Some(1), "a", "one"), (Some(2), "b", "two"), (Some(3), "a", "three"), (None, "d", "four")] {
            let sha = f.merged(task, file, title);
            f.made.push(sha);
        }
        f.hub().write(|s| s.add_task(9, "Title 9", "ann", None, None).and_then(|_| s.claim(9, "ann", &mut String::new()))).unwrap();
        f
    }

    fn start(&mut self) {
        let (hub, server) = start(&self.paths).unwrap();
        hub.set_roster(vec!["ann".into(), "bob".into()]);
        (self.hub, self.server) = (Some(hub), Some(server));
    }

    fn close(&mut self) {
        self.hub = None;
        if let Some(server) = self.server.take() {
            server.close().unwrap();
        }
    }

    fn hub(&self) -> &Arc<Hub> {
        self.hub.as_ref().unwrap()
    }

    fn git(&self, args: &[&str]) -> String {
        git(&self.paths.root, args).unwrap_or_else(|| panic!("git {args:?}"))
    }

    /// A commit on main that writes its title to `file`, as a merge of `task`
    /// brings it.
    fn merged(&self, task: Option<i64>, file: &str, title: &str) -> String {
        std::fs::write(self.paths.root.join(file), format!("{title}\n")).unwrap();
        self.git(&["add", file]);
        self.git(&["commit", "-q", "-m", title]);
        let sha = self.git(&["rev-parse", "HEAD"]);
        if let Some(id) = task {
            let notice = MergeNotice { id, task, sha: sha.clone(), body: String::new() };
            self.hub()
                .write(|s| {
                    if s.task(id)?.is_none() {
                        s.add_task(id, &format!("Title {id}"), "ann", None, None)?;
                    }
                    s.record_merge(&notice, &[&sha])
                })
                .unwrap();
        }
        sha
    }

    fn ask_with(&self, name: &str, ask: &Ask, limit: Duration, stop: &dyn Fn() -> bool) -> Result<String, String> {
        let (root, data) = (&self.paths.root, &self.paths.data);
        Caller { hub: self.hub(), root, data, name, member: name != "sam", limit, stop }.answer(ask)
    }

    fn ask(&self, ask: &Ask) -> Result<String, String> {
        self.ask_with("ann", ask, GIT_TIME, &|| false)
    }

    fn pr(&self, branch: &str, names: &[&str]) -> Result<String, String> {
        self.ask(&pr(branch, names))
    }

    fn adopt(&self, branch: &str, names: &[&str]) -> Result<String, String> {
        self.ask(&Ask::Adopt { branch: branch.into(), names: names.iter().map(|n| (*n).to_owned()).collect() })
    }

    /// Sends `ask` of ann's on the group's socket, as `collab stack` does.
    fn send(&self, ask: Ask) -> thread::JoinHandle<String> {
        let mut stream = ipc::connect(&self.paths.sock).unwrap();
        stream.write_all(HELLO.as_bytes()).unwrap();
        verify::write_line(&mut stream, &Request { name: "ann".into(), member: true, ask }).unwrap();
        thread::spawn(move || {
            let mut said = String::new();
            stream.read_to_string(&mut said).unwrap();
            said
        })
    }

    /// What `branch` carries: each stack commit's title and the title of the
    /// branch's commit for it.
    fn set(&self, branch: &str) -> Vec<(String, Option<String>)> {
        let sets = self.hub().read(|s| s.stack_sets()).unwrap();
        let title = |sha: &str| self.git(&["log", "-1", "--format=%s", sha]);
        sets.iter().filter(|c| c.branch == branch).map(|c| (title(&c.sha), c.picked.as_deref().map(title))).collect()
    }

    fn known(&self, branch: &str) -> Option<String> {
        self.hub().read(|s| s.stack_branch(branch)).unwrap().map(|b| b.head)
    }

    /// The titles on `branch` past origin/main, oldest first.
    fn titles(&self, branch: &str) -> Vec<String> {
        self.git(&["log", "--reverse", "--format=%s", &format!("{ORIGIN}..{branch}")]).lines().map(str::to_owned).collect()
    }

    fn list(&self) -> String {
        let mut out = String::new();
        list(self.hub(), &self.paths.root, &mut out).unwrap();
        out
    }

    /// Where the build of `branch` that did not end works.
    fn tree(&self, branch: &str) -> PathBuf {
        self.hub().read(|s| s.stack_builds()).unwrap().into_iter().find(|build| build.branch == branch).unwrap().dir.into()
    }

    /// The folders of builds in ann's scratch.
    fn folders(&self) -> usize {
        std::fs::read_dir(self.scratch().join("stack")).map_or(0, Iterator::count)
    }

    fn scratch(&self) -> PathBuf {
        scratch::task_dir(&scratch::root(&self.paths.data).unwrap(), "ann", 9).unwrap()
    }

    /// Everything that a build which did not end must not leave.
    fn state(&self) -> (String, String, Vec<Vec<String>>) {
        let rows = |sql: &str| {
            let rows = self.server.as_ref().unwrap().db.query(sql, ()).unwrap();
            rows.map(|r| r.unwrap()).map(|r| format!("{:?} {:?}", r.get::<String>(0).unwrap(), r.get::<String>(1).unwrap())).collect::<Vec<_>>()
        };
        let tables =
            ["SELECT branch, sha FROM stack_carried ORDER BY id", "SELECT branch, head FROM stack_branches ORDER BY id", "SELECT branch, at FROM stack_builds"];
        (self.git(&["for-each-ref"]), self.git(&["worktree", "list"]), tables.into_iter().map(rows).collect())
    }

    /// Makes `script` the program that signs commits.
    fn signs(&self, script: &str) {
        let gpg = self.tmp.path().join("gpg.sh");
        std::fs::write(&gpg, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&gpg, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        for (key, value) in [("gpg.format", "openpgp"), ("gpg.program", gpg.to_str().unwrap()), ("commit.gpgSign", "true")] {
            self.git(&["config", key, value]);
        }
    }
}

/// A program that signs anything.
const SIGNS: &str = "cat >/dev/null; echo '-----BEGIN PGP SIGNATURE-----'; echo '[GNUPG:] SIG_CREATED ' >&2";

fn pr(branch: &str, names: &[&str]) -> Ask {
    Ask::Pr { branch: branch.into(), names: names.iter().map(|n| (*n).to_owned()).collect() }
}

fn go_on(branch: &str) -> Ask {
    Ask::Continue { branch: branch.into() }
}

fn abort(branch: &str) -> Ask {
    Ask::Abort { branch: branch.into() }
}

fn pairs(titles: &[&str]) -> Vec<(String, Option<String>)> {
    titles.iter().map(|t| ((*t).to_owned(), Some((*t).to_owned()))).collect()
}

#[test]
fn a_branch_is_made_from_origin_main_and_extended_at_its_head() {
    let f = Fixture::new();
    let (main, base) = (f.git(&["rev-parse", "main"]), f.git(&["rev-parse", ORIGIN]));
    // named by task and by commit, in another order than the stack's
    let said = f.pr("fix/a", &[&f.made[1][..8], "1"]).unwrap();
    let head = f.git(&["rev-parse", "fix/a"]);
    assert_eq!(said, format!("fix/a is at {}: 2 commits picked on origin/main ({}). Nothing is pushed.\n", short(&head), short(&base)));
    assert_eq!(f.titles("fix/a"), ["one", "two"]);
    assert_eq!(f.git(&["rev-parse", "fix/a~2"]), base);
    assert_eq!(f.set("fix/a"), pairs(&["one", "two"]));
    assert_eq!(f.known("fix/a").as_deref(), Some(&*head));
    // each pair is of the commit that is on the branch
    let picked: Vec<_> = f.hub().read(|s| s.stack_sets()).unwrap().into_iter().map(|c| c.picked.unwrap()).collect();
    assert_eq!(picked, [f.git(&["rev-parse", "fix/a~1"]), head.clone()]);

    // a range, which has one that the branch carries
    let said = f.pr("fix/a", &[&format!("{}..{}", &f.made[0][..9], f.made[2])]).unwrap();
    assert!(said.contains(&format!(": 1 commit picked on {}. Nothing", short(&head))), "{said}");
    assert!(said.ends_with(&format!("It carried these before: {}\n", short(&f.made[1]))), "{said}");
    assert_eq!(f.git(&["rev-parse", "fix/a~1"]), head);
    // the fix of a review: the same task again adds only the new commit
    f.merged(Some(1), "e", "fix of one");
    f.pr("fix/a", &["1"]).unwrap();
    assert_eq!(f.titles("fix/a"), ["one", "two", "three", "fix of one"]);
    assert_eq!(f.set("fix/a"), pairs(&["one", "two", "three", "fix of one"]));
    let now = f.state();
    assert!(f.pr("fix/a", &["1"]).unwrap().starts_with("fix/a has nothing to add.\nIt carried these before: "));
    assert_eq!(f.state(), now);

    // a commit in the sets of two branches
    f.pr("other", &["1"]).unwrap();
    assert_eq!(f.set("other"), pairs(&["one", "fix of one"]));
    assert_eq!(f.set("fix/a").len(), 4);
    f.pr("third", &[&f.made[3], &f.made[0]]).unwrap();
    let list = f.list();
    assert!(list.contains("\ntask 1: 2 commits, in fix/a, in other, 1 in third · Title 1\ntask 2: 1 commit, in fix/a · Title 2\n"), "{list}");
    assert!(list.ends_with(&format!("\nno task: {} four · in third\n", short(&f.made[3]))), "{list}");

    // the main checkout is where it was, and no worktree or remote is there
    assert_eq!(f.git(&["rev-parse", "main~1"]), main);
    assert_eq!(f.git(&["symbolic-ref", "HEAD"]), "refs/heads/main");
    assert_eq!(f.git(&["status", "--porcelain", "--untracked-files=no"]), "");
    assert_eq!(f.git(&["worktree", "list"]).lines().count(), 1);
    assert_eq!((f.git(&["remote"]), f.git(&["rev-parse", ORIGIN])), (String::new(), base));
}

#[test]
fn a_known_branch_that_is_gone_from_git_keeps_its_record() {
    let f = Fixture::new();
    f.pr("b", &["1", "2"]).unwrap();
    let (before, head) = (f.state(), f.git(&["rev-parse", "b"]));
    f.git(&["branch", "-qD", "b"]);
    let gone = f.state();
    assert_eq!(gone.2, before.2);
    // 3 would conflict on a new branch, 4 would not
    for name in ["3", &f.made[3]] {
        let why = f.pr("b", &[name]).unwrap_err();
        assert!(why.starts_with("There is no local branch b,") && why.contains(&format!("`git branch b {head}`")), "{why}");
        assert_eq!(f.state(), gone);
    }
    assert_eq!((f.known("b"), f.set("b")), (Some(head.clone()), pairs(&["one", "two"])));
    // restored as the refusal says, it goes on
    f.git(&["branch", "b", &head]);
    assert_eq!(f.state(), before);
    f.pr("b", &["3"]).unwrap();
    assert_eq!(f.set("b"), pairs(&["one", "two", "three"]));
}

#[test]
fn a_released_branch_is_extended_only_after_it_is_adopted_again() {
    let f = Fixture::new();
    f.pr("b", &["1"]).unwrap();
    let known = f.hub().read(|s| s.stack_branch("b")).unwrap().unwrap();
    f.hub().release_stack_branch(&known, "PR #7 closed", &|| false).unwrap();
    assert_eq!(f.set("b"), []);
    let before = f.state();
    let why = f.pr("b", &["2"]).unwrap_err();
    assert!(why.starts_with("The pull request of b closed without a merge") && why.contains("`collab stack adopt b`"), "{why}");
    assert_eq!(f.state(), before);
    f.adopt("b", &[]).unwrap();
    assert_eq!(f.set("b"), pairs(&["one"]));
    f.pr("b", &["2"]).unwrap();
    assert_eq!(f.set("b"), pairs(&["one", "two"]));
}

#[test]
fn a_build_takes_no_folder_that_was_there() {
    let f = Fixture::new();
    let own = f.scratch().join("stack").join("1");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(own.join("notes"), "mine").unwrap();
    f.pr("fix/a", &["3"]).unwrap_err();
    std::fs::write(f.tree("fix/a").join("a"), "resolved\n").unwrap();
    git(&f.tree("fix/a"), &["add", "a"]).unwrap();
    // git cannot have both, so the second is refused before it picks
    let waits = f.state();
    for (branch, why) in [("fix", "Git cannot have fix beside the branch fix/a."), ("fix/a/b", "Git cannot have fix/a/b beside the branch fix/a.")] {
        let said = f.pr(branch, &["1"]).unwrap_err();
        assert!(said.starts_with(why), "{said}");
    }
    assert_eq!(f.state(), waits);
    // other builds, one that ends and one that waits too
    f.pr("fix-a", &["1"]).unwrap();
    f.pr("fix-b", &["3"]).unwrap_err();
    assert_ne!(f.tree("fix-b"), f.tree("fix/a"));
    f.ask(&abort("fix-b")).unwrap();
    f.ask(&go_on("fix/a")).unwrap();
    assert_eq!(f.git(&["show", "fix/a:a"]), "resolved");
    assert!(f.pr("fix", &["1"]).unwrap_err().starts_with("Git cannot have fix beside the branch fix/a."));

    // the folder of a build stays its own while it is gone, and files that
    // someone put there stay
    f.pr("c", &["3"]).unwrap_err();
    let tree = f.tree("c");
    std::fs::remove_dir_all(&tree).unwrap();
    f.pr("d", &["3"]).unwrap_err();
    assert_ne!(f.tree("d"), tree);
    std::fs::create_dir(&tree).unwrap();
    std::fs::write(tree.join("notes"), "mine too").unwrap();
    f.ask(&abort("c")).unwrap();
    f.ask(&abort("d")).unwrap();
    for (dir, text) in [(own, "mine"), (tree, "mine too")] {
        assert_eq!(std::fs::read_to_string(dir.join("notes")).unwrap(), text);
    }
    assert_eq!(f.folders(), 2);
}

#[test]
fn a_conflict_names_what_it_can_depend_on_and_goes_on_after_a_restart() {
    let mut f = Fixture::new();
    f.pr("other", &["1"]).unwrap();
    let before = f.state();
    let why = f.pr("b", &["3", &f.made[3]]).unwrap_err();
    let (one, three, tree) = (short(&f.made[0]).to_owned(), short(&f.made[2]).to_owned(), f.tree("b"));
    assert!(why.starts_with(&format!("{three} three conflicts. b is not changed.\nFiles: a\nResolve them in {} and run `git add`", tree.display())), "{why}");
    assert!(why.contains(&format!("the branch does not carry them:\n- {one} one · task 1 · in other\nIf {three} needs")), "{why}");
    assert!(!why.contains(" two"), "{why}");
    // the commits of a build that did not end are in no set
    assert_eq!((f.set("b"), f.known("b")), (vec![], None));
    assert_eq!(f.state().0, before.0, "no branch");
    let list = f.list();
    assert!(list.contains("\ntask 3: 1 commit, no PR branch · Title 3\n"), "{list}");
    assert!(list.ends_with(&format!("\nPR branch b: the build of @ann has a conflict to resolve in {}\n", tree.display())), "{list}");

    // nothing else starts on it, and only with the conflict resolved it goes on
    assert!(f.pr("b", &["2"]).unwrap_err().starts_with("A build of b by @ann did not end. Run `collab stack pr --continue b`"));
    assert!(f.adopt("b", &["2"]).unwrap_err().starts_with("A build of b by @ann did not end."));
    let bob = f.ask_with("bob", &abort("b"), GIT_TIME, &|| false).unwrap_err();
    assert!(bob.starts_with("The build of b is @ann's"), "{bob}");
    std::fs::write(tree.join("a"), "resolved\n").unwrap();
    let why = f.ask(&go_on("b")).unwrap_err();
    assert!(why.contains("changes that are not staged: a."), "{why}");
    git(&tree, &["add", "a"]).unwrap();
    f.close();
    f.start();
    let said = f.ask(&go_on("b")).unwrap();
    assert!(said.contains(": 2 commits picked on origin/main ("), "{said}");
    assert_eq!(f.set("b"), pairs(&["three", "four"]));
    assert_eq!(f.known("b"), Some(f.git(&["rev-parse", "b"])));
    assert_eq!(f.git(&["show", "b:a"]), "resolved");
    // the message is the commit's, with no list of the conflicts
    assert_eq!(f.git(&["log", "-1", "--format=%B", "b~1"]), "three");
    assert!(!tree.exists());
    assert_eq!(f.state().1, before.1, "no worktree");
}

#[test]
fn a_member_can_end_the_pick_with_git_or_resolve_it_to_nothing() {
    let f = Fixture::new();
    f.pr("b", &["3"]).unwrap_err();
    let tree = f.tree("b");
    std::fs::write(tree.join("a"), "by hand\n").unwrap();
    git(&tree, &["add", "a"]).unwrap();
    git(&tree, &["-c", "core.editor=true", "cherry-pick", "--continue"]).unwrap();
    f.ask(&go_on("b")).unwrap();
    assert_eq!(f.set("b"), pairs(&["three"]));
    assert_eq!(f.git(&["show", "b:a"]), "by hand");

    f.pr("c", &["3", "2"]).unwrap_err();
    std::fs::write(f.tree("c").join("a"), "base\n").unwrap();
    git(&f.tree("c"), &["add", "a"]).unwrap();
    let said = f.ask(&go_on("c")).unwrap();
    assert!(said.contains(&format!("\nNo new commit for {} three: ", short(&f.made[2]))), "{said}");
    assert_eq!(f.set("c"), [("two".to_owned(), Some("two".to_owned())), ("three".to_owned(), None)]);

    // one that took the pick back
    f.pr("d", &["3"]).unwrap_err();
    git(&f.tree("d"), &["cherry-pick", "--abort"]).unwrap();
    assert!(f.ask(&go_on("d")).unwrap_err().contains("does not have the pick of"));
    f.ask(&abort("d")).unwrap();
}

#[test]
fn an_abort_leaves_nothing() {
    let f = Fixture::new();
    let clean = f.state();
    f.pr("b", &["3"]).unwrap_err();
    assert_ne!(f.state(), clean);
    assert_eq!(f.ask(&abort("b")).unwrap(), "The build is removed. The branch b was not made.\n");
    assert_eq!((f.state(), f.folders()), (clean, 0));
    assert_eq!(f.ask(&abort("b")).unwrap_err(), "b has no build that did not end.");
    // of a branch that was there: its commits and its set stay
    f.pr("b", &["2"]).unwrap();
    let clean = f.state();
    f.pr("b", &["3"]).unwrap_err();
    // the user can remove a member's build
    let said = f.ask_with("sam", &abort("b"), GIT_TIME, &|| false).unwrap();
    assert_eq!(said, "The build is removed. The branch b is not changed.\n");
    assert_eq!(f.state(), clean);
}

#[test]
fn a_build_whose_worktree_was_cleaned_says_how_to_start_again() {
    let f = Fixture::new();
    let clean = f.state();
    f.pr("b", &["3", "2"]).unwrap_err();
    // as `collab scratch --clean` deletes it
    scratch::remove(&scratch::root(&f.paths.data).unwrap(), &f.scratch()).unwrap();
    let why = f.ask(&go_on("b")).unwrap_err();
    let start = format!("Run `collab stack pr --abort b`, then `collab stack pr b {} {}` to start again.", short(&f.made[1]), short(&f.made[2]));
    assert!(why.contains(" is gone, and the resolution of ") && why.ends_with(&start), "{why}");
    f.ask(&abort("b")).unwrap();
    assert_eq!(f.state(), clean);
}

#[test]
fn content_that_the_branch_has_already_is_carried_and_named() {
    let f = Fixture::new();
    // origin/main has "one" in a squashed commit, and the stack did not move
    let tree = f.git(&["rev-parse", &format!("{}^{{tree}}", f.made[0])]);
    let squashed = f.git(&["commit-tree", "-p", ORIGIN, "-m", "squashed", &tree]);
    f.git(&["update-ref", ORIGIN, &squashed]);
    let said = f.pr("b", &["1", "2"]).unwrap();
    assert!(said.contains(": 1 commit picked on origin/main"), "{said}");
    assert!(said.contains(&format!("\nNo new commit for {} one: the branch has its content already.", short(&f.made[0]))), "{said}");
    assert_eq!(f.set("b"), [("one".to_owned(), None), ("two".to_owned(), Some("two".to_owned()))]);
}

#[test]
fn an_adopted_branch_is_known_with_its_pairs() {
    let f = Fixture::new();
    // made by hand: "two" as it is, "three" with another patch
    f.git(&["checkout", "-q", "-b", "b", ORIGIN]);
    f.git(&["cherry-pick", &f.made[1]]);
    std::fs::write(f.paths.root.join("a"), "adapted\n").unwrap();
    f.git(&["commit", "-qam", "adapted"]);
    f.git(&["checkout", "-q", "main"]);
    let why = f.pr("b", &["1"]).unwrap_err();
    assert!(why.contains("Run `collab stack adopt b TASK|SHA...`"), "{why}");
    assert!(f.adopt("b", &[]).unwrap_err().starts_with("Collab does not know b."));
    assert_eq!(f.adopt("none", &["2"]).unwrap_err(), "There is no local branch none.");
    let said = f.adopt("b", &["2", "3"]).unwrap();
    assert!(said.starts_with(&format!("b is known at {}. It carries 2 commits of the stack.\n", short(&f.git(&["rev-parse", "b"])))), "{said}");
    assert!(said.contains(&format!("has the patch of {} three.", short(&f.made[2]))), "{said}");
    assert_eq!(f.set("b"), [("two".to_owned(), Some("two".to_owned())), ("three".to_owned(), None)]);
    f.pr("b", &[&f.made[3]]).unwrap();

    // a pair of a conflict that was resolved stays when only the head moved
    f.pr("c", &["3"]).unwrap_err();
    std::fs::write(f.tree("c").join("a"), "resolved\n").unwrap();
    git(&f.tree("c"), &["add", "a"]).unwrap();
    f.ask(&go_on("c")).unwrap();
    let tree = f.git(&["rev-parse", "c^{tree}"]);
    let moved = f.git(&["commit-tree", "-p", "c", "-m", "by GitHub", &tree]);
    f.git(&["update-ref", "refs/heads/c", &moved]);
    let why = f.pr("c", &["2"]).unwrap_err();
    assert!(why.contains("another program moved it. Run `collab stack adopt c` if"), "{why}");
    f.adopt("c", &[]).unwrap();
    assert_eq!((f.known("c"), f.set("c")), (Some(moved), pairs(&["three"])));
    // with names, those are the set
    f.adopt("c", &["2"]).unwrap();
    assert_eq!(f.set("c"), [("two".to_owned(), None)]);
}

#[test]
fn a_stop_before_the_work_or_while_it_runs_leaves_nothing() {
    let f = Fixture::new();
    let clean = f.state();
    // before: the call waits for its turn
    let turn = f.hub().stack_build.lock().unwrap();
    let asked = f.send(pr("b", &["1"]));
    wait_until("the call is open", || {
        f.hub().stop_checks(&["ann".into()]);
        asked.is_finished()
    });
    assert_eq!(asked.join().unwrap(), "error: It was stopped before it started. Nothing changed.");
    drop(turn);
    assert_eq!(f.state(), clean);

    // while it runs: the program that signs waits
    let started = f.tmp.path().join("started");
    f.signs(&format!("touch '{}'; exec sleep 60", started.display()));
    let asked = f.send(pr("b", &["1", "2"]));
    wait_until("git signs", || started.exists());
    f.hub().stop_checks(&["bob".into()]);
    assert!(!asked.is_finished());
    f.hub().stop_checks(&["ann".into()]);
    let said = asked.join().unwrap();
    assert!(said.contains(" one. Nothing is left of the build, and b is not changed."), "{said}");
    assert_eq!((f.state(), f.folders()), (clean, 0));

    // a stop of --continue keeps the resolution, then the picks that ended
    f.pr("b", &["3", &f.made[3]]).unwrap_err();
    std::fs::write(f.tree("b").join("a"), "resolved\n").unwrap();
    git(&f.tree("b"), &["add", "a"]).unwrap();
    let stop_at = |file: PathBuf| move || file.exists();
    std::fs::remove_file(&started).unwrap();
    let why = f.ask_with("ann", &go_on("b"), GIT_TIME, &stop_at(started.clone())).unwrap_err();
    assert!(why.contains("The resolution is still in "), "{why}");
    // now the first signature is made and the second waits
    std::fs::remove_file(&started).unwrap();
    let (once, started_at) = (f.tmp.path().join("once"), started.display());
    f.signs(&format!("if [ -e '{0}' ]; then touch '{started_at}'; exec sleep 60; fi; touch '{0}'; {SIGNS}", once.display()));
    let why = f.ask_with("ann", &go_on("b"), GIT_TIME, &stop_at(started.clone())).unwrap_err();
    assert!(why.contains("The build keeps 1 of 2 commits. Run `collab stack pr --continue b`"), "{why}");
    f.signs(SIGNS);
    f.ask(&go_on("b")).unwrap();
    assert_eq!(f.set("b"), pairs(&["three", "four"]));
    assert_eq!(f.git(&["show", "b:a"]), "resolved");
}

fn wait_until(what: &str, ready: impl Fn() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < Duration::from_secs(15), "{what}");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_signing_program_that_fails_or_waits_does_not_lose_the_build() {
    let f = Fixture::new();
    f.signs("echo 'no secret key' >&2; exit 1");
    let why = f.pr("b", &["1", "2"]).unwrap_err();
    assert!(why.starts_with(&format!("Git could not pick {} one:\n", short(&f.made[0]))) && why.contains("sign"), "{why}");
    assert!(why.contains("b is not changed. The build keeps 0 of 2 commits. Run `collab stack pr --continue b`"), "{why}");
    f.signs("exec sleep 60");
    let start = Instant::now();
    let why = f.ask_with("ann", &go_on("b"), Duration::from_secs(1), &|| false).unwrap_err();
    assert!(why.starts_with("Git did not end in 1 s at ") && why.contains("can wait for a password"), "{why}");
    assert!(start.elapsed() < Duration::from_secs(20));
    f.signs(SIGNS);
    f.ask(&go_on("b")).unwrap();
    assert_eq!(f.set("b"), pairs(&["one", "two"]));
    for at in ["b", "b~1"] {
        assert!(f.git(&["cat-file", "commit", at]).contains("\ngpgsig "), "{at} is signed");
    }
}

#[test]
fn a_build_cut_after_the_branch_moved_is_stored_by_continue() {
    let f = Fixture::new();
    f.pr("model", &["1"]).unwrap();
    let head = f.git(&["rev-parse", "model"]);
    let dir = f.scratch().join("stack").join("1").to_string_lossy().into_owned();
    let build = StackBuild { branch: "b".into(), member: "ann".into(), dir, old: None, at: f.git(&["rev-parse", ORIGIN]), conflict: false };
    f.hub().write(|s| s.start_stack_build(&build, &[&f.made[0]]).and_then(|()| s.stack_picked("b", &f.made[0], Some(&head), &head))).unwrap();
    f.git(&["branch", "b", &head]);
    assert!(f.ask(&abort("b")).unwrap_err().contains("Run `collab stack pr --continue b` to store"));
    f.ask(&go_on("b")).unwrap();
    assert_eq!((f.known("b"), f.set("b")), (Some(head), pairs(&["one"])));
}

#[test]
fn a_name_or_a_branch_that_does_not_fit_is_refused() {
    let f = Fixture::new();
    let clean = f.state();
    let base = f.git(&["rev-parse", ORIGIN]);
    for (branch, name, why) in [
        ("main", "1", "main is the stack itself."),
        ("a..b", "1", "\"a..b\" is not a branch name."),
        ("collab/bob", "1", "collab/bob is a member's own branch."),
        ("b", "9", "Task 9 has no commit in the stack."),
        ("b", "77", "77 is not a task, or a commit of the stack."),
        ("b", "HEAD", "HEAD is not a task, or a commit of the stack."),
        ("b", &base, &format!("{base} is not a task, or a commit of the stack.")),
        ("b", &format!("{}..main", f.made[0]), "main is not a task, or a commit of the stack."),
        ("b", &format!("dead..{}", f.made[0]), "Git does not know the range dead.."),
        ("b", &format!("{0}..{0}", f.made[0]), "The range "),
    ] {
        let said = f.pr(branch, &[name]).unwrap_err();
        assert!(said.starts_with(why), "{branch} {name}: {said}");
    }
    assert_eq!(f.state(), clean);
    // a worktree that has the branch
    f.pr("b", &["1"]).unwrap();
    let other = f.tmp.path().join("other");
    f.git(&["worktree", "add", "-q", other.to_str().unwrap(), "b"]);
    assert!(f.pr("b", &["2"]).unwrap_err().starts_with("b is checked out in "));
    // one that is not a member
    let mut stream = ipc::connect(&f.paths.sock).unwrap();
    stream.write_all(HELLO.as_bytes()).unwrap();
    verify::write_line(&mut stream, &Request { name: "eve".into(), member: true, ask: pr("c", &["1"]) }).unwrap();
    let mut said = String::new();
    stream.read_to_string(&mut said).unwrap();
    assert_eq!(said, "error: \"eve\" is not a member of this group.");
}

#[test]
fn another_flow_has_no_stack() {
    let mut f = Fixture::new();
    f.close();
    main_flow(&f.paths, Some(MainFlow::Local)).unwrap();
    f.start();
    assert!(f.pr("b", &["1"]).unwrap_err().starts_with("This project does not use the stack flow."));
}
