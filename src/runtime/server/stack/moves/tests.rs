use super::super::build::{Ask, GIT_TIME, HELLO, Request};
use super::super::prs::StackPr;
use super::*;
use crate::store::{MergeNotice, TaskWait};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// A group in the stack flow, with a remote. No worker runs: `round` is one
/// round of it. Each file starts with the one line "base".
struct Fixture {
    tmp: tempfile::TempDir,
    origin: PathBuf,
    paths: Paths,
    db: Database,
    hub: Arc<Hub>,
    /// The pull requests as GitHub has them, by branch.
    prs: BTreeMap<String, Vec<Value>>,
}

const FILES: [&str; 5] = ["a", "b", "c", "d", "e"];

fn go(root: &Path, args: &[&str]) -> String {
    git(root, args).unwrap_or_else(|| panic!("git {args:?} in {}", root.display()))
}

fn set_up(root: &Path) {
    for (key, value) in [("user.name", "t"), ("user.email", "t@t"), ("commit.gpgSign", "false")] {
        go(root, &["config", key, value]);
    }
}

fn hub_on(db: &Database) -> Arc<Hub> {
    hub_in(db, MainFlow::Stack)
}

fn hub_in(db: &Database, flow: MainFlow) -> Arc<Hub> {
    let hub = Hub::with_main_flow(Session::new(db.clone()).unwrap(), flow).unwrap();
    hub.set_roster(vec!["ann".into(), "bob".into()]);
    hub.set_person("sam");
    Arc::new(hub)
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let at = crate::platform::paths::canonical(tmp.path()).unwrap();
        let (origin, root) = (at.join("origin"), at.join("repo"));
        std::fs::create_dir(&origin).unwrap();
        go(&origin, &["init", "-q", "-b", "main"]);
        set_up(&origin);
        for file in FILES {
            std::fs::write(origin.join(file), "base\n").unwrap();
        }
        go(&origin, &["add", "."]);
        go(&origin, &["commit", "-qm", "base"]);
        go(&at, &["clone", "-q", origin.to_str().unwrap(), root.to_str().unwrap()]);
        set_up(&root);
        std::fs::write(root.join(".git/info/exclude"), ".collab/\n").unwrap();
        let paths = Paths::new(root.clone(), root.join("sock"));
        paths.make_data().unwrap();
        // the one that a member of `Local::join` opens
        let db = Database::open(&paths.dsn).unwrap();
        store::init_schema(&db).unwrap();
        let hub = hub_on(&db);
        Self { tmp, origin, paths, db, hub, prs: BTreeMap::new() }
    }

    fn git(&self, args: &[&str]) -> String {
        go(&self.paths.root, args)
    }

    /// Ends collab without a word and starts it again.
    fn restart(&mut self) {
        CUT.set(None);
        self.hub = hub_on(&self.db);
        finish_moves(&self.hub, &self.paths.root).unwrap();
    }

    /// A commit on main that writes `text` to `file`, as a merge of `task`
    /// brings it.
    fn commit(&self, task: Option<i64>, file: &str, text: &str, title: &str) -> String {
        std::fs::write(self.paths.root.join(file), text).unwrap();
        self.git(&["add", file]);
        self.git(&["commit", "-qm", title]);
        let sha = self.git(&["rev-parse", "HEAD"]);
        if let Some(id) = task {
            let notice = MergeNotice { id, task, sha: sha.clone(), body: String::new() };
            self.hub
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

    /// The stack one (task 1, a), two (task 2, b), three (task 3, a again)
    /// and four (of no task, d).
    fn four(&self) -> [String; 4] {
        [
            self.commit(Some(1), "a", "base\none\n", "one"),
            self.commit(Some(2), "b", "base\ntwo\n", "two"),
            self.commit(Some(3), "a", "base\none\nthree\n", "three"),
            self.commit(None, "d", "base\nfour\n", "four"),
        ]
    }

    fn caller<T>(&self, name: &str, stop: &dyn Fn() -> bool, f: impl FnOnce(Caller<'_>) -> T) -> T {
        f(Caller { hub: &self.hub, root: &self.paths.root, data: &self.paths.data, name, member: name != "sam", limit: GIT_TIME, stop })
    }

    fn ask(&self, ask: &Ask) -> Result<String, String> {
        self.caller("ann", &|| false, |c| c.answer(ask))
    }

    fn pr(&self, branch: &str, names: &[&str]) -> Result<String, String> {
        self.ask(&Ask::Pr { branch: branch.into(), names: names.iter().map(|n| (*n).to_owned()).collect() })
    }

    /// Resolves the conflict of `branch`'s build with `text` in `file`.
    fn resolve(&self, branch: &str, file: &str, text: &str) {
        let builds = self.hub.read(|s| s.stack_builds()).unwrap();
        let dir = PathBuf::from(&builds.iter().find(|b| b.branch == branch).unwrap().dir);
        std::fs::write(dir.join(file), text).unwrap();
        go(&dir, &["add", file]);
        self.ask(&Ask::Continue { branch: branch.into() }).unwrap();
    }

    /// GitHub has pull request `number` of `branch`, at `head`.
    fn shows(&mut self, branch: &str, number: i64, head: &str, merge: Option<&str>) {
        let node = json!({
            "number": number, "state": if merge.is_some() { "MERGED" } else { "OPEN" }, "isDraft": false, "isCrossRepository": false,
            "closedAt": merge.map(|_| "2999-01-01T00:00:00Z"), "headRefOid": head, "mergeCommit": merge.map(|oid| json!({"oid": oid})),
            "statusCheckRollup": {"state": "SUCCESS"},
        });
        self.prs.insert(branch.into(), vec![node]);
    }

    /// Pushes `branch` and merges it on the remote with `how`. The merge.
    fn lands(&mut self, branch: &str, number: i64, how: &[&str]) -> String {
        let root = self.paths.root.to_str().unwrap().to_owned();
        go(&self.origin, &["fetch", "-q", &root, &format!("+{branch}:refs/pull/{number}")]);
        self.lands_pushed(branch, number, how)
    }

    /// `lands`, of what the remote has of the pull request.
    fn lands_pushed(&mut self, branch: &str, number: i64, how: &[&str]) -> String {
        let of = format!("refs/pull/{number}");
        go(&self.origin, &[&["merge", "-q"], how, &[&of]].concat());
        if how.contains(&"--squash") {
            go(&self.origin, &["commit", "-qm", &format!("PR (#{number})")]);
        }
        let (merge, head) = (go(&self.origin, &["rev-parse", "main"]), go(&self.origin, &["rev-parse", &of]));
        self.shows(branch, number, &head, Some(&merge));
        merge
    }

    fn squash(&mut self, branch: &str, number: i64) -> String {
        self.lands(branch, number, &["--squash"])
    }

    /// A commit on the remote that no one here knows.
    fn foreign(&self, file: &str, text: &str, title: &str) -> String {
        std::fs::write(self.origin.join(file), text).unwrap();
        go(&self.origin, &["add", file]);
        go(&self.origin, &["commit", "-qm", title]);
        go(&self.origin, &["rev-parse", "main"])
    }

    fn read_prs(&self) -> impl FnOnce(&[StackBranch]) -> prs::Found {
        let prs = self.prs.clone();
        move |_| {
            Ok(prs.into_iter().map(|(branch, nodes)| (branch, nodes.into_iter().map(|n| serde_json::from_value::<StackPr>(n).unwrap()).collect())).collect())
        }
    }

    /// The worker reads the remote and GitHub.
    fn fetch(&self) {
        self.git(&["fetch", "-q", "origin"]);
        let branches = self.hub.read(|s| s.stack_branches()).unwrap();
        prs::take(&self.hub, &branches, self.read_prs(), &|| false).unwrap().unwrap();
    }

    fn round(&self) -> bool {
        self.fetch();
        round(&self.hub, &self.paths, &|| false).unwrap()
    }

    fn sync(&self, name: &str) -> Result<String, String> {
        self.caller(name, &|| false, |c| c.sync(self.read_prs()))
    }

    /// The titles on main past origin/main, oldest first.
    fn stack(&self) -> Vec<String> {
        self.git(&["log", "--reverse", "--format=%s", &format!("{ORIGIN}..main")]).lines().map(str::to_owned).collect()
    }

    fn main(&self) -> String {
        self.git(&["rev-parse", "main"])
    }

    fn tree(&self, of: &str) -> String {
        self.git(&["rev-parse", &format!("{of}^{{tree}}")])
    }

    fn wait(&self) -> Option<StackWait> {
        self.hub.read(|s| s.stack_wait()).unwrap()
    }

    /// The titles of the stack commits that `branch` carries.
    fn set(&self, branch: &str) -> Vec<String> {
        let sets = self.hub.read(|s| s.stack_sets()).unwrap();
        sets.iter().filter(|c| c.branch == branch).map(|c| self.git(&["log", "-1", "--format=%s", &c.sha])).collect()
    }

    fn list(&self) -> String {
        let mut out = String::new();
        super::super::list(&self.hub, &self.paths.root, &mut out).unwrap();
        out
    }

    fn board(&self) -> String {
        let mut out = String::new();
        self.hub.board(&mut out).unwrap();
        out
    }

    fn notices(&self, of: &str) -> Vec<String> {
        let rows = self.db.query("SELECT body FROM messages WHERE author = 'collab' ORDER BY id", ()).unwrap();
        rows.map(|r| r.unwrap().get::<String>(0).unwrap()).filter(|body| body.contains(of)).collect()
    }

    /// All that a move must leave as it was when it does not happen.
    fn state(&self) -> (String, String, String, Vec<String>) {
        let rows = |sql: &str| {
            let rows = self.db.query(sql, ()).unwrap().map(|r| r.unwrap());
            rows.map(|r| format!("{:?} {:?}", r.get::<String>(0).unwrap(), r.get::<Option<String>>(1).unwrap())).collect::<Vec<_>>()
        };
        let tables = [
            "SELECT sha, sha FROM stack_commits ORDER BY id",
            "SELECT branch, sha FROM stack_carried ORDER BY id",
            "SELECT branch, head FROM stack_branches ORDER BY id",
            "SELECT old, state FROM stack_moves ORDER BY id",
            "SELECT sha, new FROM stack_moved ORDER BY id",
        ];
        (self.git(&["for-each-ref"]), self.git(&["worktree", "list"]), self.git(&["status", "--porcelain"]), tables.into_iter().flat_map(rows).collect())
    }

    /// The main checkout is as after a checkout of main: no file differs,
    /// and nothing of the move is left.
    fn is_clean(&self) {
        assert_eq!(self.git(&["symbolic-ref", "HEAD"]), MAIN);
        assert_eq!(self.git(&["status", "--porcelain"]), "");
        assert!(!self.git(&["worktree", "list"]).contains("/stack/"));
        for left in ["index.lock", "index.collab"] {
            assert!(!self.paths.root.join(".git").join(left).exists(), "{left}");
        }
    }

    /// `who`'s worktree, made at main, with a commit of `file`.
    fn member(&self, who: &str, file: &str, text: &str) -> (PathBuf, String) {
        let dir = self.paths.data.join("worktrees").join(who);
        if !dir.exists() {
            self.git(&["worktree", "add", "-q", "-b", &worktree::branch(who).to_string(), dir.to_str().unwrap(), "main"]);
        }
        std::fs::write(dir.join(file), text).unwrap();
        go(&dir, &["add", file]);
        go(&dir, &["commit", "-qm", &format!("{who}'s {file}")]);
        let sha = go(&dir, &["rev-parse", "HEAD"]);
        (dir, sha)
    }

    /// Task `id` is `who`'s, done at `sha` and approved.
    fn approved(&self, id: i64, who: &str, sha: &str) {
        self.done(id, who, sha, None);
        self.hub.set_approved(who, sha).unwrap();
    }

    fn done(&self, id: i64, who: &str, sha: &str, reviewer: Option<&str>) {
        self.hub
            .write(|s| {
                let mut title = String::new();
                s.add_task(id, &format!("Title {id}"), who, None, None)?;
                s.claim(id, who, &mut title)?;
                s.done_as(id, who, None, reviewer, false, Some(sha), &mut title).map(drop)
            })
            .unwrap();
        self.hub.kept_done_at(id, sha);
    }

    fn on_main(&self, sha: &str, asked: Asked) -> bool {
        on_main(&self.hub, &self.paths.root, sha, asked, GIT_TIME, &|| false) == Some(true)
    }

    fn merge(&self, who: &str) -> Merged {
        merge(&self.hub, &self.paths, who, None)
    }
}

/// How often collab said each of the two things.
fn told(f: &Fixture) -> (usize, usize) {
    (f.notices("The stack waits to move").len(), f.notices("The stack moved to").len())
}

#[test]
fn a_squash_merged_pull_request_leaves_the_stack_and_main_keeps_its_files() {
    let mut f = Fixture::new();
    let made = f.four();
    f.pr("fix", &["1", "2"]).unwrap();
    f.pr("open", &["3", &made[0]]).unwrap();
    let (old, tree) = (f.main(), f.tree("main"));
    // an open one moves nothing, and nothing is built for it
    f.shows("fix", 7, &f.git(&["rev-parse", "fix"]), None);
    let before = f.state();
    assert!(!f.round());
    assert_eq!((f.state(), f.wait()), (before, None));

    let merge = f.squash("fix", 7);
    // GitHub says that it merged before a fetch brings the merge
    let branches = f.hub.read(|s| s.stack_branches()).unwrap();
    prs::take(&f.hub, &branches, f.read_prs(), &|| false).unwrap().unwrap();
    assert!(!round(&f.hub, &f.paths, &|| false).unwrap());
    assert_eq!((f.main(), f.wait()), (old.clone(), None));

    assert!(!f.round());
    assert_eq!((f.stack(), f.tree("main")), (vec!["three".to_owned(), "four".to_owned()], tree));
    assert_eq!((f.git(&["rev-parse", "main~2"]), f.git(&["rev-parse", "refs/collab/main-before/1"])), (merge.clone(), old));
    f.is_clean();
    // the tasks and the sets follow, and the merged branch's records end
    assert_eq!((f.set("fix"), f.set("open")), (vec![], vec!["three".to_owned()]));
    assert!(f.hub.read(|s| s.stack_branch("fix")).unwrap().is_none());
    let list = f.list();
    assert!(list.contains("\ntask 3: 1 commit, in open · Title 3\nno task: "), "{list}");
    assert!(!list.contains("waits") && !list.contains("task 1:"), "{list}");
    assert_eq!(go(&f.paths.data.join("main"), &["rev-parse", "HEAD"]), f.main());
    let notices = f.notices("The stack moved to");
    let shown = format!(
        "The stack moved to the new origin/main ({}). main is at {}, with the same files. PR #7 merged: origin/main has 2 commits of the old stack, \
         and 2 commits stay in the stack. The old main is refs/collab/main-before/1.",
        short(&merge),
        short(&f.main())
    );
    assert_eq!(notices, [shown]);
    // each old commit is still known to be on main
    for sha in &made {
        assert!(f.on_main(sha, Asked::Itself) && f.on_main(sha, Asked::Change), "{sha}");
    }

    // nothing is left to do
    let after = f.state();
    assert!(!f.round());
    assert_eq!((f.state(), told(&f)), (after, (0, 1)));
}

#[test]
fn a_pull_request_that_merged_with_a_merge_commit_moves_the_stack_too() {
    let mut f = Fixture::new();
    f.four();
    f.pr("fix", &["1", "2"]).unwrap();
    let tree = f.tree("main");
    let merge = f.lands("fix", 7, &["--no-ff", "-m", "Merge #7"]);
    f.round();
    assert_eq!((f.stack(), f.tree("main")), (vec!["three".to_owned(), "four".to_owned()], tree));
    assert_eq!(f.git(&["rev-parse", "main~2"]), merge);
    f.is_clean();
    // all of the rest: main is origin/main then
    f.pr("rest", &["3", &f.main()]).unwrap();
    f.lands("rest", 8, &["--no-ff", "-m", "Merge #8"]);
    f.round();
    assert_eq!((f.main(), f.stack()), (f.git(&["rev-parse", ORIGIN]), vec![]));
    assert!(f.list().starts_with("Stack: empty."), "{}", f.list());
    f.is_clean();
}

#[test]
fn a_second_move_drops_the_commits_of_its_own_pull_request() {
    let mut f = Fixture::new();
    let made = f.four();
    f.pr("one", &["1"]).unwrap();
    f.pr("two", &["2"]).unwrap();
    let tree = f.tree("main");
    let task = |sha: &str| f.hub.read(|s| s.stack_tasks(&[sha])).unwrap().remove(sha).map(|(id, _)| id);
    assert_eq!(task(&made[2]), Some(3));
    f.squash("one", 7);
    f.round();
    assert_eq!((f.stack(), f.set("two")), (vec!["two".to_owned(), "three".to_owned(), "four".to_owned()], vec!["two".to_owned()]));
    // its author adds a commit that the first move gave a new id
    f.pr("two", &[&f.main()]).unwrap();
    assert_eq!(f.set("two"), ["two", "four"]);
    f.squash("two", 8);
    f.round();
    assert_eq!((f.stack(), f.tree("main")), (vec!["three".to_owned()], tree));
    f.is_clean();
    // a commit is followed over both moves: kept twice, and dropped second
    for sha in &made {
        assert!(f.on_main(sha, Asked::Itself), "{sha}");
    }
    assert_eq!(f.git(&["for-each-ref", "--format=%(refname)", BEFORE]).lines().count(), 2);
    let moves = f.hub.read(|s| s.stack_moved(2)).unwrap();
    assert_eq!(moves.iter().map(|m| m.pr).collect::<Vec<_>>(), [Some(8), None, Some(8)]);
}

/// The stack A, B, C, each a line of file a. Branch ac took A and C, with a
/// conflict that its author resolved, and merged as PR 7: B conflicts on it.
fn out_of_order() -> (Fixture, [String; 3]) {
    let mut f = Fixture::new();
    let made = [f.commit(Some(1), "a", "base\nA\n", "A"), f.commit(Some(2), "a", "base\nA\nB\n", "B"), f.commit(Some(3), "a", "base\nA\nB\nC\n", "C")];
    f.pr("ac", &["1", "3"]).unwrap_err();
    f.resolve("ac", "a", "base\nA\nC\n");
    f.squash("ac", 7);
    (f, made)
}

#[test]
fn a_conflict_of_the_order_leaves_the_stack_and_clears_at_the_next_merge() {
    let (mut f, made) = out_of_order();
    let before = f.state();
    f.round();
    let why = format!("{} B conflicts in a.", short(&made[1]));
    assert_eq!(f.wait(), Some(StackWait { kind: WaitKind::Conflict, prs: "7".into(), why: why.clone(), shown: None }));
    let line = format!(
        "The stack waits to move to the new origin/main: {why} Collab tries again when the next pull request of the stack merges, and at `collab stack sync`."
    );
    assert_eq!(f.notices("conflicts"), [format!("PR #7 merged. {line}")]);
    // not the user's: they can accept nothing here
    assert!(!f.notices("conflicts")[0].contains("@sam"));
    assert!(f.list().contains(&format!("\n{line}\n")), "{}", f.list());
    assert!(f.board().contains(&format!("{line}\n")), "{}", f.board());
    f.is_clean();
    // only the remote's ref differs, which the fetch moved
    let after = f.state();
    assert_eq!((&before.1, &before.2, &before.3), (&after.1, &after.2, &after.3));
    // no second try until another one merges
    let marked = StackWait { why: "not tried".into(), ..f.wait().unwrap() };
    f.hub.write(|s| s.keep_stack_wait(&marked, None)).unwrap();
    assert!(!f.round());
    assert_eq!(f.wait().unwrap().why, "not tried");
    // a restart shows it, and tries nothing before the first read of GitHub
    f.restart();
    assert!(f.list().contains("not tried"));
    round(&f.hub, &f.paths, &|| false).unwrap();
    assert_eq!(f.wait().unwrap(), marked);
    f.round();
    assert_eq!(f.wait().unwrap(), marked);
    // a member can ask for a try
    assert!(f.sync("ann").unwrap().contains(&why));

    // B's own pull request, made on the new origin/main
    f.pr("b", &["2"]).unwrap_err();
    f.resolve("b", "a", "base\nA\nB\nC\n");
    f.hub.write(|s| s.adopt_stack_branch("b", &f.git(&["rev-parse", "b"]), &[(made[1].clone(), None)])).unwrap();
    f.squash("b", 8);
    let tree = f.tree("main");
    f.round();
    assert_eq!((f.stack(), f.tree("main"), f.wait()), (vec![], tree, None));
    assert!(!f.board().contains("waits"), "{}", f.board());
    assert_eq!(f.notices("The stack moved to").len(), 1);
}

#[test]
fn a_commit_that_conflicts_moves_as_the_branch_commit_that_has_its_change() {
    let (f, made) = out_of_order();
    f.round();
    assert_eq!(f.wait().unwrap().kind, WaitKind::Conflict);
    let tree = f.tree("main");
    // b resolves B on the new origin/main, and is open
    f.pr("b", &["2"]).unwrap_err();
    f.resolve("b", "a", "base\nA\nB\nC\n");
    let said = f.sync("ann").unwrap();
    assert!(said.starts_with("main moved from "), "{said}");
    assert_eq!((f.stack(), f.tree("main"), f.wait()), (vec!["B".to_owned()], tree, None));
    f.is_clean();
    // its set and its pair follow
    let sets = f.hub.read(|s| s.stack_sets()).unwrap();
    assert_eq!(sets.iter().map(|c| (&*c.branch, &*c.sha, c.picked.clone())).collect::<Vec<_>>(), [("b", &*f.main(), Some(f.git(&["rev-parse", "b"])))]);
    assert!(f.on_main(&made[1], Asked::Itself));
}

#[test]
fn a_stored_commit_with_other_content_does_not_move_main() {
    let (f, _) = out_of_order();
    f.round();
    f.pr("b", &["2"]).unwrap_err();
    f.resolve("b", "a", "base\nA\nB and more\nC\n");
    let main = f.main();
    assert!(f.sync("ann").unwrap().contains("the files of main would differ in a."));
    assert_eq!((f.main(), f.wait().unwrap().kind), (main, WaitKind::Differs));
}

#[test]
fn a_pull_request_branch_is_made_and_extended_after_a_move() {
    let mut f = Fixture::new();
    let made = f.four();
    f.pr("one", &["1"]).unwrap();
    f.pr("open", &["2"]).unwrap();
    f.squash("one", 7);
    f.round();
    let new = f.git(&["rev-parse", "main~1"]);
    assert_eq!(f.pr("open", &["3"]).unwrap_err().lines().next().unwrap(), format!("{} three conflicts. open is not changed.", short(&new)));
    f.ask(&Ask::Abort { branch: "open".into() }).unwrap();
    assert!(f.pr("open", &["2", &f.main()]).unwrap().contains(": 1 commit picked on "));
    assert_eq!(f.set("open"), ["two", "four"]);
    // the old id of a commit is of no stack now
    let why = f.pr("new", &[&made[2]]).unwrap_err();
    assert!(why.contains("is not a task, or a commit of the stack"), "{why}");
    f.pr("new", &["3"]).unwrap();
    assert_eq!((f.git(&["rev-parse", "new~1"]), f.set("new")), (f.git(&["rev-parse", ORIGIN]), vec!["three".to_owned()]));
}

#[test]
fn a_build_that_was_open_over_two_moves_joins_as_what_its_commits_are_now() {
    let mut f = Fixture::new();
    f.four();
    f.commit(Some(5), "c", "base\nfive\n", "five");
    f.pr("one", &["1"]).unwrap();
    f.pr("two", &["2"]).unwrap();
    // two and five are picked, and three waits for its resolution
    f.pr("late", &["2", "3", "5"]).unwrap_err();
    for (branch, number) in [("one", 7), ("two", 8)] {
        f.squash(branch, number);
        f.round();
    }
    assert_eq!((f.stack(), f.wait()), (vec!["three".to_owned(), "four".to_owned(), "five".to_owned()], None));
    let builds = f.hub.read(|s| s.stack_builds()).unwrap();
    let dir = PathBuf::from(&builds[0].dir);
    std::fs::write(dir.join("a"), "base\nthree\n").unwrap();
    go(&dir, &["add", "a"]);
    let said = f.ask(&Ask::Continue { branch: "late".into() }).unwrap();
    assert!(said.contains(" two left the stack during the build: PR #8 merged with it. late does not count as its carrier.\n"), "{said}");
    assert_eq!(f.set("late"), ["three", "five"]);
    let sets = f.hub.read(|s| s.stack_sets()).unwrap();
    assert_eq!(sets[1].sha, f.main());
    assert!(f.list().contains("task 5: 1 commit, in late · Title 5\n"), "{}", f.list());
}

#[test]
fn a_task_that_merged_before_a_move_is_merged_after_it() {
    let mut f = Fixture::new();
    // of task 1, a commit goes and a commit stays. ann merged task 4 after
    // she rebased it by hand, so main never had the commit of its done
    let first = f.commit(Some(1), "a", "base\none\n", "one");
    let last = f.commit(Some(1), "b", "base\ntwo\n", "two");
    let (_, approved) = f.member("ann", "c", "base\nann\n");
    f.commit(None, "d", "base\nfour\n", "four");
    let rebased = {
        f.git(&["cherry-pick", &approved]);
        f.main()
    };
    let (_, open) = f.member("bob", "e", "base\nbob\n");
    f.done(11, "ann", &last, None);
    f.done(12, "ann", &first, None);
    f.done(14, "ann", &approved, None);
    f.done(15, "bob", &open, None);
    f.pr("one", &[&first]).unwrap();
    let merged = |f: &Fixture| [11, 12, 14, 15].map(|id| task_waits::wait_is_merged(&f.hub, &f.paths.root, Some(TaskWait::Task(id)), &|| false).unwrap());
    assert_eq!(merged(&f), [Some(11), Some(12), Some(14), None]);
    let states = |f: &Fixture| store::task_states(&f.db, &[11, 12, 14, 15]).unwrap().into_iter().map(|t| t.done_at.unwrap()).collect::<Vec<_>>();
    assert_eq!(states(&f), [&*last, &first, &approved, &open]);
    let origin = f.squash("one", 7);
    f.round();
    assert_eq!(f.stack().len(), 3);
    assert_eq!(merged(&f), [Some(11), Some(12), Some(14), None]);
    // what `collab scratch` asks git about
    assert_eq!(states(&f), [f.git(&["rev-parse", "main~2"]), origin, approved.clone(), open.clone()]);
    // the commit itself was never on main; its rebase was
    assert!(!f.on_main(&approved, Asked::Itself) && f.on_main(&rebased, Asked::Itself));
    assert!(!f.on_main(&open, Asked::Itself));
    // a commit that the user takes out by hand is not on main
    f.git(&["reset", "-q", "--hard", ORIGIN]);
    assert_eq!(merged(&f), [None, Some(12), None, None]);
    assert!(!f.on_main(&rebased, Asked::Itself) && f.on_main(&first, Asked::Itself));
}

#[test]
fn an_approved_branch_goes_on_the_new_main_and_others_get_their_command() {
    let mut f = Fixture::new();
    f.four();
    f.pr("fix", &["1", "2"]).unwrap();
    let (ann, approved) = f.member("ann", "c", "base\nann\n");
    f.approved(11, "ann", &approved);
    // both began two merges before the move
    let (bob, _) = f.member("bob", "e", "base\nbob\n");
    f.commit(Some(5), "d", "base\nfour\nfive\n", "five");
    f.commit(Some(6), "a", "base\none\nthree\nsix\n", "six");
    let (_, reviewed) = f.member("bob", "b", "base\ntwo\nbob\n");
    f.done(12, "bob", &reviewed, Some("ann"));
    let fork = f.git(&["rev-parse", "main~2"]);
    f.squash("fix", 7);
    // a branch in review holds nothing up
    f.round();
    let main = f.main();
    assert_eq!((f.stack(), f.wait()), (["three", "four", "five", "six"].map(str::to_owned).to_vec(), None));

    // ann's one commit is on the new main, ready, and merges as it is
    let rebased = go(&ann, &["rev-parse", "HEAD"]);
    assert_eq!((f.git(&["rev-parse", "collab/ann~1"]), f.hub.ready_at("ann")), (main.clone(), Some(rebased.clone())));
    assert_eq!(go(&ann, &["status", "--porcelain"]), "");
    // bob's command is in the notice, and it moves only his commits
    let command = format!("git rebase --onto main {} collab/bob", &fork[..12]);
    let notices = f.notices("The stack moved to");
    assert!(notices[0].contains(&format!("\nCollab rebased the approved collab/ann to {}, with its own lines as approved. It merges now.\n", short(&rebased))));
    assert!(notices[0].ends_with(&format!("Run its command in its worktree:\n@bob: `{command}`")), "{notices:?}");
    assert!(!notices[0].contains("@ann"), "{notices:?}");
    // a refusal of ready names it too
    let mut out = String::new();
    f.hub.set_approved("bob", &reviewed).unwrap();
    assert!(!Conn::ready_for(&f.hub, &f.paths.root, "bob", &mut out, &mut String::new()).unwrap());
    assert!(out.contains(&format!("the stack moved, so run `{command}`, resolve")), "{out}");
    let own = |sha: &str| (own_lines(&f.paths.root, sha, MainFlow::Stack), patch_id(&f.paths.root, sha, MainFlow::Stack));
    let before = own(&reviewed);
    let words: Vec<&str> = command.split(' ').skip(1).collect();
    go(&bob, &words);
    let now = go(&bob, &["rev-parse", "HEAD"]);
    assert_eq!(go(&bob, &["log", "--format=%s", "main..HEAD"]), "bob's b\nbob's e");
    // the approval holds: the same lines and the same patch
    assert_eq!(own(&now), before);
    assert_eq!(range_base(&f.paths.root, "HEAD", &now, MainFlow::Stack), "HEAD");
    assert!(matches!(f.merge("ann"), Merged::Done { task: Some(11), .. }));
    assert_eq!(f.main(), rebased);
}

fn call(member: &mut Local, name: &str, args: Value) -> String {
    let (text, failed) = member.call(name, Some(&RawValue::from_string(args.to_string()).unwrap()), "1", &AtomicBool::new(false));
    assert!(!failed, "{name}: {text}");
    text
}

/// The arguments of the one git command `of` that a reviewer is told to run.
fn told_to_run(wake: &str, of: &str) -> Vec<String> {
    let command = wake.split('`').find(|part| part.starts_with(of)).unwrap_or_else(|| panic!("no {of} in {wake}"));
    command.split(' ').skip(1).map(str::to_owned).collect()
}

#[test]
fn a_review_after_a_move_shows_only_what_the_branch_changed() {
    let mut f = Fixture::new();
    f.four();
    f.pr("fix", &["1", "2"]).unwrap();
    let (dir, _) = f.member("bob", "e", "base\nbob\n");
    f.squash("fix", 7);
    let old = f.main();
    f.round();
    // the group's next task is 4 then
    f.restart();
    let id = 4;
    let mut ann = Local::join(f.hub.clone(), &f.paths, "ann").unwrap();
    let mut bob = Local::join(f.hub.clone(), &f.paths, "bob").unwrap();
    call(&mut bob, "task", json!({"title": "Change e", "claim": true}));
    call(&mut bob, "done", json!({"id": id, "note": "Changed e."}));
    let shows = |args: &[String]| f.git(&args.iter().map(String::as_str).collect::<Vec<_>>());
    let args = told_to_run(&call(&mut ann, "read", json!({})), "git diff ");
    assert!(args[1].starts_with(&old[..12]), "{args:?}");
    assert_eq!(shows(&args), go(&dir, &["show", "--format=", "HEAD"]));
    // he puts it on the new main and changes it: the range has both bases
    ann.kept(true);
    call(&mut ann, "review", json!({"id": id, "approve": false, "note": "Say more.", "findings": ["e:2: say more"]}));
    go(&dir, &["rebase", "-q", "--onto", "main", &old, "collab/bob"]);
    f.member("bob", "e", "base\nbob, and more\n");
    call(&mut bob, "done", json!({"id": id, "note": "Changed e more."}));
    let args = told_to_run(&call(&mut ann, "read", json!({})), "git range-diff ");
    let ranges: Vec<usize> = args[1..].iter().map(|range| f.git(&["rev-list", "--count", range]).parse().unwrap()).collect();
    assert_eq!(ranges, [1, 2], "{args:?}");
}

#[test]
fn a_member_who_works_on_another_branch_gets_the_command_for_it() {
    let mut f = Fixture::new();
    f.four();
    f.pr("fix", &["1", "2"]).unwrap();
    let (dir, _) = f.member("bob", "e", "base\nbob\n");
    let fork = f.main();
    go(&dir, &["switch", "-q", "-c", "fix-e"]);
    // of the new origin/main already: its plain rebase is right
    let (dir, _) = f.member("ann", "c", "base\nann\n");
    go(&dir, &["switch", "-q", "-C", "new", ORIGIN]);
    f.squash("fix", 7);
    f.round();
    let notices = f.notices("The stack moved to");
    assert!(notices[0].ends_with(&format!(" in its worktree:\n@bob: `git rebase --onto main {} fix-e`", &fork[..12])), "{notices:?}");
}

/// After `moves` moves, 1 or 2: the worktree of ann, whose branch has no
/// commit of its own, and that of bob, with one of file e. Both began on main
/// as it was before move `from`.
fn left_on_an_old_main(moves: usize, from: usize) -> (Fixture, PathBuf, PathBuf) {
    let mut f = Fixture::new();
    f.four();
    let mut dirs = None;
    for (at, (branch, task)) in [("one", "1"), ("two", "2")].into_iter().take(moves).enumerate() {
        if at + 1 == from {
            let ann = f.paths.data.join("worktrees/ann");
            f.git(&["worktree", "add", "-q", "-b", "collab/ann", ann.to_str().unwrap(), "main"]);
            dirs = Some((ann, f.member("bob", "e", "base\nbob\n").0));
        }
        f.pr(branch, &[task]).unwrap();
        f.squash(branch, 7 + at as i64);
        f.round();
    }
    assert_eq!(f.git(&["for-each-ref", "--format=%(refname)", BEFORE]).lines().count(), moves);
    // the group's next task is 4 then
    f.restart();
    let (ann, bob) = dirs.unwrap();
    (f, ann, bob)
}

#[test]
fn a_claim_and_a_done_after_moves_see_only_the_branch_s_own_commits() {
    for (moves, from) in [(1, 1), (2, 1), (2, 2)] {
        let (f, dir, bobs) = left_on_an_old_main(moves, from);
        let own = go(&bobs, &["rev-parse", "HEAD"]);
        assert_ne!(f.git(&["rev-list", "--count", "HEAD..collab/ann"]), "0");
        let mut ann = Local::join(f.hub.clone(), &f.paths, "ann").unwrap();
        let mut bob = Local::join(f.hub.clone(), &f.paths, "bob").unwrap();
        // no own commit: the branch and its files go to main. Of bob's, only
        // the file of his own commit
        let said = call(&mut ann, "task", json!({"title": "Measure", "claim": true}));
        assert_eq!(go(&dir, &["rev-parse", "HEAD", "collab/ann"]), format!("{0}\n{0}", f.main()), "{said}");
        assert_eq!(go(&dir, &["status", "--porcelain"]), "");
        assert!(!f.paths.data.join("rebase/ann.moving").exists());
        assert!(!said.contains("did not complete"), "{said}");
        let line = said.lines().find(|l| l.starts_with("- @bob:"));
        assert_eq!(line, Some("- @bob: e"), "{said}");
        // one own commit: the branch stays, and the notice counts that one
        let said = call(&mut bob, "task", json!({"title": "Measure too", "claim": true}));
        assert_eq!(go(&bobs, &["rev-parse", "HEAD", "collab/bob"]), format!("{own}\n{own}"));
        assert!(!said.contains("did not complete") && !said.contains("- @ann"), "{said}");
        call(&mut bob, "done", json!({"id": 5, "note": "3 ms", "no_commit": true}));
        let said = call(&mut ann, "read", json!({}));
        assert!(said.contains(&format!("collab/bob has 1 commit(s) not merged: {}. Its owner", go(&bobs, &["rev-parse", "--short", "HEAD"]))), "{said}");
        // merging the new main brings no commit of the old stack back
        go(&bobs, &["merge", "-q", "-m", "merge main", "main"]);
        assert_eq!(own_commits(&|args: &[&str]| git(&f.paths.root, args), "collab/bob", MainFlow::Stack).unwrap().lines().count(), 2);
    }
}

#[test]
fn a_group_that_leaves_the_stack_flow_after_moves_compares_with_main_as_it_is() {
    for flow in [MainFlow::Local, MainFlow::Pr] {
        for (moves, from) in [(1, 1), (2, 1), (2, 2)] {
            let (mut f, dir, _) = left_on_an_old_main(moves, from);
            // the refs of the moves are still there
            f.hub = hub_in(&f.db, flow);
            let tips = f.git(&["rev-parse", "collab/ann", "collab/bob"]);
            let mut ann = Local::join(f.hub.clone(), &f.paths, "ann").unwrap();
            let mut bob = Local::join(f.hub.clone(), &f.paths, "bob").unwrap();
            // no fast-forward: the branch stays, with no warning
            let said = call(&mut ann, "task", json!({"title": "Measure", "claim": true}));
            assert_eq!(go(&dir, &["rev-parse", "HEAD"]), f.git(&["rev-parse", "collab/ann"]));
            assert!(!said.contains("did not complete"), "{said}");
            // the files of the old stack's commits, which both branches have
            let shared = f.git(&["diff", "--name-only", "HEAD...collab/ann"]).lines().collect::<Vec<_>>().join(", ");
            assert!(!shared.is_empty());
            let line = said.lines().find(|l| l.starts_with("- @bob:"));
            assert_eq!(line, Some(&*format!("- @bob: {shared}")), "{said}");
            call(&mut bob, "task", json!({"title": "Measure too", "claim": true}));
            call(&mut bob, "done", json!({"id": 5, "note": "3 ms", "no_commit": true}));
            let said = call(&mut ann, "read", json!({}));
            let count = f.git(&["rev-list", "--count", "HEAD..collab/bob"]);
            assert_ne!(count, "1");
            assert!(said.contains(&format!("collab/bob has {count} commit(s) not merged: ")), "{said}");
            assert_eq!(f.git(&["rev-parse", "collab/ann", "collab/bob"]), tips);
        }
    }
}

/// Deletes the refs that keep each main before a move.
fn forget_old_mains(f: &Fixture) {
    for name in f.git(&["for-each-ref", "--format=%(refname)", BEFORE]).lines() {
        f.git(&["update-ref", "-d", name]);
    }
}

#[test]
fn a_review_after_the_stack_flow_shows_all_that_main_does_not_have() {
    for (moves, from) in [(1, 1), (2, 1), (2, 2)] {
        let (mut f, _, dir) = left_on_an_old_main(moves, from);
        let root = f.paths.root.clone();
        let of = |sha: &str, flow| {
            (range_base(&root, "HEAD", sha, flow), own_lines(&root, sha, flow), patch_id(&root, sha, flow), rebase_how(&root, "main", "collab/bob", flow))
        };
        let head = go(&dir, &["rev-parse", "HEAD"]);
        let stack = of(&head, MainFlow::Stack);
        f.hub = hub_in(&f.db, MainFlow::Local);
        let mut ann = Local::join(f.hub.clone(), &f.paths, "ann").unwrap();
        let mut bob = Local::join(f.hub.clone(), &f.paths, "bob").unwrap();
        call(&mut bob, "task", json!({"title": "Change e", "claim": true}));
        call(&mut bob, "done", json!({"id": 4, "note": "Changed e."}));
        let args = told_to_run(&call(&mut ann, "read", json!({})), "git diff ");
        let shown = f.git(&args.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(shown, f.git(&["diff", "main...collab/bob"]), "{args:?}");
        assert_ne!(shown, go(&dir, &["show", "--format=", "HEAD"]));
        // the same answers as with no ref of a move
        let kept = [MainFlow::Local, MainFlow::Pr].map(|flow| of(&head, flow));
        forget_old_mains(&f);
        assert_eq!(kept, [MainFlow::Local, MainFlow::Pr].map(|flow| of(&head, flow)));
        assert_eq!((&*kept[0].0, &*kept[0].3), ("HEAD", "rebase it on main"));
        assert!(stack.0 != kept[0].0 && stack.1 != kept[0].1 && stack.2 != kept[0].2 && stack.3 != kept[0].3);
    }
}

#[test]
fn an_approved_rebase_after_the_stack_flow_keeps_each_commit_that_main_does_not_have() {
    let rebased = |refs: bool| {
        let (mut f, _, dir) = left_on_an_old_main(1, 1);
        // the user takes the stack out of main and goes on without it
        let base = f.git(&["merge-base", ORIGIN, "collab/bob"]);
        f.git(&["reset", "-q", "--hard", &base]);
        f.commit(None, "c", "base\nmain\n", "main's");
        let approved = f.git(&["rev-parse", "collab/bob"]);
        f.hub = hub_in(&f.db, MainFlow::Local);
        f.approved(4, "bob", &approved);
        if !refs {
            forget_old_mains(&f);
        }
        let now = rebase_approved(&f.hub, &f.paths.root, &f.paths.data, "bob", &|| false).unwrap();
        assert_eq!((go(&dir, &["rev-parse", "HEAD"]), go(&dir, &["status", "--porcelain"])), (now, String::new()));
        assert_eq!(f.git(&["for-each-ref", BEFORE]).is_empty(), !refs);
        (f.git(&["log", "--reverse", "--format=%s", "main..collab/bob"]), f.tree("collab/bob"))
    };
    let kept = rebased(true);
    assert_eq!(kept.0, "one\ntwo\nthree\nfour\nbob's e");
    assert_eq!(kept, rebased(false));
}

#[test]
fn a_pull_request_s_review_starts_at_its_own_base_after_a_move_in_each_flow() {
    use crate::runtime::server::pr_flow::fake_delivery_pr;
    for flow in [MainFlow::Local, MainFlow::Pr, MainFlow::Stack] {
        let (mut f, _, dir) = left_on_an_old_main(1, 1);
        f.hub = hub_in(&f.db, flow);
        let base = f.git(&["rev-parse", ORIGIN]);
        let push = || {
            f.git(&["push", "-q", "-f", "origin", "collab/bob:refs/pull/9/head"]);
            fake_delivery_pr("main", &base, &f.git(&["rev-parse", "collab/bob"]));
        };
        let mut ann = Local::join(f.hub.clone(), &f.paths, "ann").unwrap();
        let mut bob = Local::join(f.hub.clone(), &f.paths, "bob").unwrap();
        call(&mut bob, "task", json!({"title": "Change e", "claim": true}));
        push();
        let first = f.git(&["rev-parse", "collab/bob"]);
        call(&mut bob, "done", json!({"id": 4, "note": "Changed e.", "pr": 9}));
        let args = told_to_run(&call(&mut ann, "read", json!({})), "git diff ");
        assert_eq!(args[1..], [format!("{base}...{first}")]);
        ann.kept(true);
        call(&mut ann, "review", json!({"id": 4, "approve": false, "note": "Say more.", "findings": ["e:2: say more"]}));
        // put on that base and changed: the whole change again
        go(&dir, &["rebase", "-q", &base]);
        let (_, more) = f.member("bob", "c", "base\nmore\n");
        push();
        call(&mut bob, "done", json!({"id": 4, "note": "Said more."}));
        let args = told_to_run(&call(&mut ann, "read", json!({})), "git diff ");
        assert_eq!(args[1..], [format!("{base}...{more}")]);
    }
}

#[test]
fn a_branch_on_an_old_main_goes_to_main_only_when_nothing_is_in_the_way() {
    for moves in [1, 2] {
        for case in ["clean", "tracked", "untracked", "ignored", "folder", "other branch", "other worktree", "stopped"] {
            let (f, dir, _) = left_on_an_old_main(moves, 1);
            std::fs::write(f.paths.root.join(".git/info/exclude"), ".collab/\nignored\n").unwrap();
            for file in ["loose", "ignored", "dir/file"] {
                std::fs::create_dir_all(f.paths.root.join("dir")).unwrap();
                std::fs::write(f.paths.root.join(file), "main\n").unwrap();
            }
            f.git(&["add", "-f", "loose", "ignored", "dir/file"]);
            f.git(&["commit", "-qm", "more files"]);
            let mine = match case {
                "tracked" => Some("c"),
                "untracked" => Some("loose"),
                "ignored" => Some("ignored"),
                "folder" => Some("dir"),
                _ => None,
            };
            if let Some(file) = mine {
                std::fs::write(dir.join(file), "mine\n").unwrap();
            }
            if case.starts_with("other") {
                go(&dir, &["switch", "-qc", "other"]);
            }
            if case == "other worktree" {
                f.git(&["worktree", "add", "-q", f.paths.data.join("foreign").to_str().unwrap(), "collab/ann"]);
            }
            let old = f.git(&["rev-parse", "collab/ann"]);
            let ended = worktree::advance_member_branch(&f.paths.root, &dir, "ann", MainFlow::Stack, &|| case == "stopped");
            let at = (f.git(&["rev-parse", "collab/ann"]), go(&dir, &["rev-parse", "HEAD"]));
            match case {
                "clean" => {
                    assert_eq!((ended, at), (Ok(Some((old, f.main()))), (f.main(), f.main())));
                    assert_eq!(go(&dir, &["status", "--porcelain"]), "");
                }
                "other branch" => assert_eq!((ended, at), (Ok(None), (f.main(), old))),
                _ => {
                    assert!(ended.is_err(), "{case}");
                    assert_eq!(at, (old.clone(), old), "{case}");
                }
            }
            if let Some(file) = mine {
                assert_eq!(std::fs::read_to_string(dir.join(file)).unwrap(), "mine\n", "{case}");
            }
        }
    }
}

#[test]
fn a_branch_that_is_marked_ready_merges_before_the_move() {
    let mut f = Fixture::new();
    f.four();
    f.pr("fix", &["1", "2"]).unwrap();
    let (_, sha) = f.member("ann", "c", "base\nann\n");
    f.approved(11, "ann", &sha);
    f.hub.set_ready("ann", &sha);
    f.squash("fix", 7);
    let main = f.main();
    assert!(f.round());
    assert_eq!((f.main(), f.wait().unwrap().kind), (main, WaitKind::Ready));
    assert!(f.list().contains("collab/ann is marked ready and merges first."), "{}", f.list());
    assert!(matches!(f.merge("ann"), Merged::Done { task: Some(11), .. }));
    assert_eq!(f.main(), sha);
    assert!(!f.round());
    assert_eq!((f.stack(), f.wait()), (vec!["three".to_owned(), "four".to_owned(), "ann's c".to_owned()], None));
    // the merge ends soon, so the wait for it is no notice
    assert_eq!(told(&f), (0, 1));
    // the merge that came just before the move has its task
    assert!(f.list().contains("task 11: 1 commit, no PR branch · Title 11\n"), "{}", f.list());
}

#[test]
fn a_foreign_commit_on_the_remote_waits_for_the_user() {
    let mut f = Fixture::new();
    f.four();
    f.pr("fix", &["1", "2"]).unwrap();
    let foreign = f.foreign("e", "base\ntheirs\n", "theirs");
    f.squash("fix", 7);
    let (main, origin) = (f.main(), go(&f.origin, &["rev-parse", "main"]));
    assert!(!f.round());
    assert_eq!(f.main(), main);
    let shown = f.wait().unwrap().shown.unwrap();
    assert_eq!((&shown.origin, &shown.old), (&origin, &main));
    let notice = format!(
        "@sam PR #7 merged. The stack waits to move to the new origin/main: On {} the files of main would differ in e. origin/main has commits that no \
         pull request of the stack brought: {} theirs. See `git diff {} {}`. Main does not move until the user accepts this with `collab stack sync`.",
        short(&origin),
        short(&foreign),
        short(&main),
        short(&shown.tree)
    );
    assert_eq!(f.notices("The stack waits"), [notice]);
    assert!(f.git(&["diff", short(&main), short(&shown.tree)]).contains("+theirs"));
    // the worker asks once, and a member cannot accept it
    f.round();
    let said = f.sync("ann").unwrap();
    assert!(said.ends_with("Only the user can accept it.\n"), "{said}");
    assert_eq!((f.main(), told(&f)), (main.clone(), (1, 0)));
    // the user accepts what they saw, not what came since
    f.foreign("b", "base\ntwo\nmore\n", "more");
    let said = f.sync("sam").unwrap();
    assert!(said.contains("differ in b, e.") && said.ends_with("To accept it, run `collab stack sync` again.\n"), "{said}");
    assert_eq!((f.main(), told(&f)), (main, (2, 0)));
    let said = f.sync("sam").unwrap();
    assert!(said.starts_with("main moved from "), "{said}");
    assert_eq!((f.stack(), f.git(&["show", "main:e"])), (vec!["three".to_owned(), "four".to_owned()], "base\ntheirs".to_owned()));
    f.is_clean();
    f.round();
    assert!(f.notices("The stack moved to")[0].contains(", with the changes that the user accepted. PR #7 merged: "));
}

#[test]
fn a_changed_head_waits_only_when_it_changed_the_files() {
    let mut f = Fixture::new();
    f.four();
    f.pr("fix", &["1", "2"]).unwrap();
    let known = f.git(&["rev-parse", "fix"]);
    // the reviewer pushed a commit to the pull request
    let push = |f: &Fixture, file: &str, text: &str| {
        go(&f.origin, &["fetch", "-q", f.paths.root.to_str().unwrap(), "+fix:refs/pull/7"]);
        go(&f.origin, &["checkout", "-q", "--detach", "refs/pull/7"]);
        let head = f.foreign(file, text, "pushed");
        assert_ne!(head, known);
        go(&f.origin, &["update-ref", "refs/pull/7", "HEAD"]);
        go(&f.origin, &["checkout", "-q", "main"]);
        go(&f.origin, &["rev-parse", "refs/pull/7"])
    };
    let head = push(&f, "b", "base\ntwo, fixed\n");
    f.lands_pushed("fix", 7, &["--squash"]);
    let main = f.main();
    f.round();
    assert_eq!((f.main(), f.wait().unwrap().kind), (main, WaitKind::Differs));
    let why = f.wait().unwrap().why;
    assert!(why.contains(&format!(" differ in b. PR #7 merged at head {}, and collab knew {}. See ", short(&head), short(&known))), "{why}");

    // the same with a commit that changes nothing in the end
    let mut f = Fixture::new();
    f.four();
    f.pr("fix", &["1", "2"]).unwrap();
    let (known, tree) = (f.git(&["rev-parse", "fix"]), f.tree("main"));
    go(&f.origin, &["fetch", "-q", f.paths.root.to_str().unwrap(), "+fix:refs/pull/7"]);
    let head = go(&f.origin, &["commit-tree", &format!("{known}^{{tree}}"), "-p", &known, "-m", "empty"]);
    go(&f.origin, &["update-ref", "refs/pull/7", &head]);
    f.lands_pushed("fix", 7, &["--squash"]);
    f.round();
    assert_eq!((f.stack().len(), f.tree("main"), f.wait()), (2, tree, None));
}

#[test]
fn a_main_checkout_that_is_not_clean_holds_the_move() {
    let mut f = Fixture::new();
    f.four();
    f.pr("fix", &["1", "2"]).unwrap();
    f.squash("fix", 7);
    let main = f.main();
    for staged in [false, true] {
        std::fs::write(f.paths.root.join("c"), format!("the user's {staged}\n")).unwrap();
        if staged {
            f.git(&["add", "c"]);
        }
        assert!(f.round());
        assert_eq!((f.main(), f.wait().unwrap().kind), (main.clone(), WaitKind::Checkout));
        assert_eq!(std::fs::read_to_string(f.paths.root.join("c")).unwrap(), format!("the user's {staged}\n"));
    }
    let line =
        "The stack waits to move to the new origin/main: The main checkout has uncommitted changes in c. Commit or restore them. The stack moves after that.";
    assert_eq!(f.notices("The stack waits"), [format!("PR #7 merged. {line}")]);
    assert!(f.list().contains(line) && f.board().contains(line), "{}", f.board());
    // more changed files are the same cause
    std::fs::write(f.paths.root.join("e"), "more\n").unwrap();
    f.round();
    assert!(f.wait().unwrap().why.contains("changes in c, e."));
    assert_eq!(told(&f), (1, 0));
    f.git(&["reset", "-q", "--hard"]);
    // another branch is checked out there, or none
    for to in [vec!["checkout", "-q", "-b", "other"], vec!["checkout", "-q", "--detach"]] {
        f.git(&to);
        assert!(f.round());
        assert_eq!((f.main(), f.wait().unwrap().why), (main.clone(), "The main checkout is not on main. Check out main there.".to_owned()));
    }
    f.git(&["checkout", "-q", "main"]);
    // an untracked file is not in the way of a move that changes no file
    std::fs::write(f.paths.root.join("notes"), "mine\n").unwrap();
    assert!(!f.round());
    assert_eq!((f.stack().len(), f.git(&["status", "--porcelain"])), (2, "?? notes".to_owned()));
}

#[test]
fn a_move_that_the_user_accepts_replaces_no_untracked_or_ignored_file() {
    let mut f = Fixture::new();
    f.four();
    f.pr("fix", &["1", "2"]).unwrap();
    for file in ["loose", "ignored", "dir/file", "new"] {
        std::fs::create_dir_all(f.origin.join("dir")).unwrap();
        f.foreign(file, "theirs\n", file);
    }
    f.squash("fix", 7);
    std::fs::write(f.paths.root.join(".git/info/exclude"), ".collab/\nignored\n").unwrap();
    for file in ["loose", "ignored", "dir"] {
        std::fs::write(f.paths.root.join(file), "mine\n").unwrap();
    }
    let main = f.main();
    f.round();
    assert_eq!(f.wait().unwrap().kind, WaitKind::Differs);
    let mut left = vec!["dir", "ignored", "loose"];
    while !left.is_empty() {
        // the first is the user's; the worker goes on from there
        if left.len() == 3 {
            f.sync("sam").unwrap();
        } else {
            f.round();
        }
        let wait = f.wait().unwrap();
        let why = format!("The new main adds files where the main checkout has untracked ones: {}. Move them away.", left.join(", "));
        assert_eq!((wait.kind, wait.why, f.main()), (WaitKind::Checkout, why, main.clone()));
        for file in &left {
            assert_eq!(std::fs::read_to_string(f.paths.root.join(file)).unwrap(), "mine\n");
        }
        std::fs::remove_file(f.paths.root.join(left.remove(0))).unwrap();
    }
    f.round();
    assert_eq!((f.wait(), f.git(&["show", "main:dir/file"])), (None, "theirs".to_owned()));
    f.is_clean();
}

/// A program that signs, once the file beside it says so.
fn signs(f: &Fixture, script: &str) {
    let gpg = f.tmp.path().join("gpg.sh");
    std::fs::write(&gpg, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&gpg, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    for (key, value) in [("gpg.format", "openpgp"), ("gpg.program", gpg.to_str().unwrap()), ("commit.gpgSign", "true")] {
        f.git(&["config", key, value]);
    }
}

#[test]
fn a_stop_before_a_move_or_while_it_builds_changes_nothing() {
    let mut f = Fixture::new();
    f.four();
    f.pr("fix", &["1", "2"]).unwrap();
    f.squash("fix", 7);
    f.fetch();
    let before = f.state();
    let _ = round(&f.hub, &f.paths, &|| true);
    assert_eq!((f.state(), f.wait()), (before.clone(), None));
    // while a commit of the new stack is signed
    let running = f.tmp.path().join("running");
    signs(&f, &format!("touch '{}'; exec sleep 60", running.display()));
    let began = Instant::now();
    round(&f.hub, &f.paths, &|| running.exists()).unwrap();
    assert!(running.exists() && began.elapsed() < Duration::from_secs(20));
    assert_eq!((f.state(), f.wait(), told(&f)), (before.clone(), None, (0, 0)));
    // so does a sync, which says so
    std::fs::remove_file(&running).unwrap();
    let said = f.caller("sam", &|| running.exists(), |c| c.sync(f.read_prs()));
    assert_eq!(said, Err("It was stopped. Main did not move.".into()));
    // and while it waits for a merge that runs
    f.git(&["config", "commit.gpgSign", "false"]);
    let (guard, began) = (f.hub.lock_main(|| false).unwrap(), Instant::now());
    round(&f.hub, &f.paths, &|| began.elapsed() > Duration::from_secs(2)).unwrap();
    drop(guard);
    assert_eq!((f.state(), f.wait()), (before, None));
    f.is_clean();
    // it is not a failure: the next round moves it
    f.round();
    assert_eq!(f.stack(), ["three", "four"]);
}

#[test]
fn a_git_that_fails_waits_with_what_it_said() {
    let mut f = Fixture::new();
    f.four();
    f.pr("fix", &["1", "2"]).unwrap();
    f.squash("fix", 7);
    signs(&f, "echo 'no key' >&2; exit 1");
    assert!(!f.round());
    let wait = f.wait().unwrap();
    assert!(wait.kind == WaitKind::Failed && wait.why.starts_with("Git failed: ") && !wait.why.contains('\n'), "{wait:?}");
    f.is_clean();
    f.git(&["config", "commit.gpgSign", "false"]);
    f.sync("ann").unwrap();
    assert_eq!((f.stack().len(), f.wait()), (2, None));
}

#[test]
fn a_crash_at_each_step_leaves_a_move_that_the_next_start_ends() {
    for at in [Cut::Written, Cut::Kept, Cut::Moved] {
        let mut f = Fixture::new();
        f.four();
        f.pr("fix", &["1", "2"]).unwrap();
        f.pr("open", &["3", "1"]).unwrap();
        f.squash("fix", 7);
        f.fetch();
        let (before, main) = (f.state(), f.main());
        CUT.set(Some(at));
        assert_eq!(round(&f.hub, &f.paths, &|| false), Err("cut".into()));
        assert_ne!(f.state(), before, "{at:?}");
        f.restart();
        f.is_clean();
        if at == Cut::Moved {
            assert_ne!(f.main(), main);
            assert_eq!((f.stack(), f.set("open")), (vec!["three".to_owned(), "four".to_owned()], vec!["three".to_owned()]), "{at:?}");
            assert_eq!(told(&f), (0, 0));
        } else {
            // the record is gone, and so is its ref
            assert_eq!((f.state(), f.main()), (before, main), "{at:?}");
        }
        // the worker goes on: it moves main, or tells of the move
        f.round();
        assert_eq!((f.stack(), told(&f), f.set("fix")), (vec!["three".to_owned(), "four".to_owned()], (0, 1), vec![]), "{at:?}");
        assert!(f.hub.read(|s| s.stack_branch("fix")).unwrap().is_none());
        assert_eq!(f.git(&["for-each-ref", "--format=%(objectname)", BEFORE]).lines().count(), 1);
    }
}

#[test]
fn a_cut_move_to_a_commit_that_the_old_main_has_is_not_taken_as_made() {
    // the user can commit on main before collab starts again
    for (at, commits) in [(Cut::Written, false), (Cut::Kept, false), (Cut::Kept, true), (Cut::Moved, false), (Cut::Moved, true)] {
        let mut f = Fixture::new();
        f.commit(Some(1), "a", "base\none\n", "one");
        f.commit(Some(2), "b", "base\ntwo\n", "two");
        f.pr("fix", &["1", "2"]).unwrap();
        f.squash("fix", 7);
        f.fetch();
        // the whole stack is in the pull request, so the new main is
        // origin/main itself
        f.git(&["merge", "-q", "--no-edit", ORIGIN]);
        let (before, old, origin) = (f.state(), f.main(), f.git(&["rev-parse", ORIGIN]));
        assert_eq!(f.git(&["merge-base", &old, &origin]), origin);
        CUT.set(Some(at));
        assert_eq!(round(&f.hub, &f.paths, &|| false), Err("cut".into()));
        let tip = if commits { f.commit(None, "e", "base\nmine\n", "mine") } else { f.main() };
        f.restart();
        let kept = f.git(&["for-each-ref", "--format=%(objectname)", BEFORE]);
        assert_eq!(f.main(), tip, "{at:?}");
        if at == Cut::Moved {
            assert_eq!((f.set("fix"), kept), (vec![], old), "{at:?}");
        } else {
            assert_eq!((f.set("fix"), kept), (vec!["one".to_owned(), "two".to_owned()], String::new()), "{at:?}");
            assert_eq!(f.state().3, before.3, "{at:?}");
        }
        f.is_clean();
        f.round();
        let mine: &[&str] = if commits { &["mine"] } else { &[] };
        assert_eq!((f.stack(), told(&f), f.set("fix")), (mine.iter().map(|&t| t.to_owned()).collect(), (0, 1), vec![]), "{at:?}");
        f.is_clean();
    }
}

#[test]
fn a_crash_while_the_files_follow_ends_at_the_next_start() {
    // before main moves, with the index locked; and after it, with the index
    // not in place yet
    for moved in [false, true] {
        let mut f = Fixture::new();
        f.four();
        f.pr("fix", &["1", "2"]).unwrap();
        f.foreign("new", "theirs\n", "theirs");
        f.squash("fix", 7);
        f.round();
        let (root, old) = (f.paths.root.clone(), f.main());
        super::super::super::checks::MOVING.with(|h| {
            *h.borrow_mut() = Some(Box::new(move || {
                if moved {
                    let kept = |of: &str| git(&root, &["for-each-ref", "--format=%(objectname)", of]).unwrap();
                    assert_eq!(kept(BEFORE), old);
                    let db = std::fs::read_to_string(root.join(".git/index.lock")).unwrap();
                    let new = db.trim().rsplit_once(' ').unwrap().1.to_owned();
                    go(&root, &["update-ref", MAIN, &new, &old]);
                }
                panic!("cut");
            }))
        });
        let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f.sync("sam")));
        super::super::super::checks::MOVING.with(|h| h.borrow_mut().take());
        assert!(cut.is_err());
        assert!(f.paths.root.join(".git/index.lock").exists());
        f.restart();
        // the lock is collab's, so nothing ran since: the move goes on
        assert_eq!(f.stack(), ["three", "four"], "{moved}");
        assert_eq!(std::fs::read_to_string(f.paths.root.join("new")).unwrap(), "theirs\n");
        f.is_clean();
        f.round();
        assert_eq!(told(&f).1, 1);
    }
}

#[test]
fn a_commit_of_the_user_on_top_of_a_cut_move_stays() {
    let mut f = Fixture::new();
    f.four();
    f.pr("fix", &["1", "2"]).unwrap();
    f.squash("fix", 7);
    f.fetch();
    CUT.set(Some(Cut::Moved));
    round(&f.hub, &f.paths, &|| false).unwrap_err();
    let mine = f.commit(None, "e", "base\nmine\n", "mine");
    f.restart();
    assert_eq!((f.main(), f.stack()), (mine, vec!["three".to_owned(), "four".to_owned(), "mine".to_owned()]));
    f.is_clean();
}

#[test]
fn a_commit_of_the_user_during_the_build_is_not_lost() {
    let mut f = Fixture::new();
    f.four();
    f.pr("fix", &["1", "2"]).unwrap();
    f.squash("fix", 7);
    // the user commits while the first commit of the new stack is signed
    let once = f.tmp.path().join("once");
    let root = f.paths.root.display().to_string();
    let user = format!("cd '{root}' && echo mine > e && env -u GIT_DIR -u GIT_INDEX_FILE -u GIT_WORK_TREE git -c commit.gpgSign=false commit -qm mine e");
    let sign = "cat >/dev/null; echo '-----BEGIN PGP SIGNATURE-----'; echo '[GNUPG:] SIG_CREATED ' >&2";
    signs(&f, &format!("if [ ! -e '{0}' ]; then touch '{0}'; ({user}) >/dev/null 2>&1; fi; {sign}", once.display()));
    f.round();
    assert_eq!((f.stack(), f.wait()), (vec!["three".to_owned(), "four".to_owned(), "mine".to_owned()], None));
    f.is_clean();
}

#[test]
fn a_fetch_while_an_accepted_move_waits_for_a_merge_asks_the_user_again() {
    let mut f = Fixture::new();
    f.four();
    f.pr("fix", &["1", "2"]).unwrap();
    f.foreign("e", "base\ntheirs\n", "theirs");
    f.squash("fix", 7);
    f.round();
    let (main, first) = (f.main(), f.wait().unwrap().shown.unwrap());
    // the user accepts it, and a merge runs until the new stack is built and
    // the worker fetched one more commit
    let side = f.paths.data.join("stack/move");
    let (merge, built) = (std::cell::RefCell::new(f.hub.lock_main(|| false)), std::cell::Cell::new(false));
    let stop = || {
        if side.exists() {
            built.set(true);
        } else if built.get() && merge.borrow().is_some() {
            f.foreign("b", "base\ntwo\nmore\n", "more");
            f.git(&["fetch", "-q", "origin"]);
            merge.take();
        }
        false
    };
    let said = f.caller("sam", &stop, |c| c.sync(f.read_prs())).unwrap();
    assert!(merge.borrow().is_none());
    assert!(said.contains("differ in b, e.") && said.ends_with("To accept it, run `collab stack sync` again.\n"), "{said}");
    let second = f.wait().unwrap().shown.unwrap();
    assert_eq!((f.main(), &second.origin, &second.old), (main.clone(), &f.git(&["rev-parse", ORIGIN]), &main));
    assert!(second.origin != first.origin && second.tree != first.tree);
    assert_eq!((told(&f), f.git(&["for-each-ref", BEFORE])), ((2, 0), String::new()));
    f.is_clean();
    f.sync("sam").unwrap();
    assert_eq!((f.stack(), f.git(&["show", "main:b"])), (vec!["three".to_owned(), "four".to_owned()], "base\ntwo\nmore".to_owned()));
}

#[test]
fn a_number_of_an_earlier_move_is_not_used_again() {
    let mut f = Fixture::new();
    f.four();
    f.pr("one", &["1"]).unwrap();
    // a ref from before the store was made anew
    let base = f.git(&["rev-parse", ORIGIN]);
    f.git(&["update-ref", &format!("{BEFORE}4"), &base]);
    let old = f.main();
    f.squash("one", 7);
    f.round();
    let kept = f.git(&["for-each-ref", "--format=%(refname) %(objectname)", BEFORE]);
    assert_eq!(kept, format!("{BEFORE}4 {base}\n{BEFORE}5 {old}"));
}

/// The commits and pull requests of finding #54910, each at its place: the
/// order of the stack is not the order of the merges. f is
/// mvcc/transaction.rs there, and g is mvcc/registry/mod.rs.
#[test]
fn the_rebuild_that_task_4143_made_by_hand_gives_the_same_tree() {
    let mut f = Fixture::new();
    let s = |f: &Fixture, task: i64, file: &str, text: &str, title: &str| f.commit(Some(task), file, text, title);
    let made = [
        s(&f, 1, "a", "base\nwrites\n", "Keep the writes"),            // #1530
        s(&f, 2, "f", "history\n", "Commit the history"),              // #1532
        s(&f, 3, "f", "history\ncolumn\n", "Add a column"),            // #1535, 1a3a4631
        s(&f, 4, "g", "as of\n", "Read AS OF"),                        // #1538, cb613788
        s(&f, 5, "f", "history\ncolumn\nordinary\n", "Keep ordinary"), // #1532, 1f98205c
        s(&f, 6, "g", "as of\nmarks\n", "Mark the hidden rows"),       // #1542 and #1544
        s(&f, 7, "b", "base\nversion\n", "Read one version"),          // #1543
        s(&f, 8, "g", "as of\nmarks\nlookup\n", "Look a key up"),      // #1545
        f.commit(None, "c", "base\nloose\n", "Of no pull request"),
    ];
    let (old, tree) = (f.main(), f.tree("main"));
    f.pr("1530", &["1"]).unwrap();
    f.squash("1530", 1530);
    f.round();
    assert_eq!((f.stack().len(), f.wait()), (8, None));
    // #1532 takes a later commit before an earlier one, adapted by hand
    f.pr("1532", &["2", "5"]).unwrap_err();
    f.resolve("1532", "f", "history\nordinary\n");
    f.squash("1532", 1532);
    f.round();
    assert!(f.wait().unwrap().why.ends_with(" Add a column conflicts in f."), "{:?}", f.wait());
    // the merges that follow clear it, and one of them carries a commit that
    // a closed pull request carried too
    f.pr("1535", &["3"]).unwrap_err();
    f.resolve("1535", "f", "history\ncolumn\nordinary\n");
    f.squash("1535", 1535);
    f.round();
    assert_eq!(f.wait(), None);
    f.pr("1544", &["4", "6"]).unwrap();
    f.pr("1542", &["4", "6"]).unwrap();
    f.shows("1544", 1544, &f.git(&["rev-parse", "1544"]), None);
    f.squash("1542", 1542);
    f.round();

    // the hand's way: origin/main, and the commits that no merge brought
    let dir = f.tmp.path().join("hand");
    f.git(&["worktree", "add", "-q", "--detach", dir.to_str().unwrap(), ORIGIN]);
    for sha in &made[6..] {
        go(&dir, &["cherry-pick", "--allow-empty", sha]);
    }
    let by_hand = go(&dir, &["rev-parse", "HEAD^{tree}"]);
    assert_eq!((f.tree("main"), by_hand), (tree.clone(), tree));
    assert_eq!(f.stack(), ["Read one version", "Look a key up", "Of no pull request"]);
    assert_eq!(go(&dir, &["log", "--reverse", "--format=%s", &format!("{ORIGIN}..HEAD")]).lines().count(), 3);
    assert_eq!((f.set("1544"), f.git(&["rev-parse", &format!("{BEFORE}1")])), (vec![], old));
    // each of the nine is still tied to its task's merge
    assert!(made.iter().all(|sha| f.on_main(sha, Asked::Itself)));
}

/// `collab stack sync` on the socket of a group that runs.
#[test]
fn a_member_s_shell_that_says_it_is_the_user_accepts_nothing() {
    use crate::platform::proc::SayOrigin;
    let f = Fixture::new();
    f.four();
    f.foreign("new", "theirs\n", "theirs");
    main_flow(&f.paths, Some(MainFlow::Stack)).unwrap();
    let origin = Arc::new(Mutex::new(SayOrigin::OwnGroup));
    let fake = origin.clone();
    let mut door = Door::new(&f.paths, ProjectOwner::acquire(&f.paths).unwrap()).unwrap();
    door.test_say_origin(move || Some(*fake.lock().unwrap()));
    let (hub, server) = start_behind(&f.paths, door, None).unwrap();
    let sync = || {
        let mut stream = ipc::connect(&f.paths.sock).unwrap();
        stream.write_all(HELLO.as_bytes()).unwrap();
        verify::write_line(&mut stream, &Request { name: "sam".into(), member: false, ask: Ask::Sync }).unwrap();
        let mut said = String::new();
        stream.read_to_string(&mut said).unwrap();
        said
    };
    let main = f.main();
    for _ in 0..2 {
        assert!(sync().ends_with("Only the user can accept it.\n"));
    }
    assert_eq!(f.main(), main);
    *origin.lock().unwrap() = SayOrigin::Person;
    assert!(sync().starts_with("main moved from "));
    // the worker tells the group, with no pull request branch to wake it
    let began = Instant::now();
    while hub.read(|s| s.untold_stack_moves()).unwrap().len() == 1 {
        assert!(began.elapsed() < Duration::from_secs(20), "no notice of the move");
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(sync(), "There is nothing to move: main has every commit of origin/main.\n");
    server.close().unwrap();
    assert_eq!(f.stack().len(), 4);
}

/// What one `on_main` costs after `moves` moves: `Change` of a commit that is
/// on no main, or `Itself` of a commit of the stack that each move `carried`
/// to a new id.
fn on_main_cost(moves: i64, carried: bool) {
    let f = Fixture::new();
    let stays = f.commit(None, "a", "base\nstays\n", "stays");
    let (_, open) = f.member("bob", "e", "base\nbob\n");
    move_by_hand(&f, moves);
    let (sha, asked) = if carried { (&stays, Asked::Itself) } else { (&open, Asked::Change) };
    cost(|| {
        std::hint::black_box(f.on_main(sha, asked));
    });
}

/// `moves` moves of a main with one commit past origin/main.
fn move_by_hand(f: &Fixture, moves: i64) {
    let (origin, tree) = (f.git(&["rev-parse", ORIGIN]), f.tree("main"));
    for id in 1..=moves {
        let old = f.main();
        let new = f.git(&["commit-tree", &tree, "-p", &origin, "-m", &format!("stays {id}")]);
        f.git(&["update-ref", &format!("{BEFORE}{id}"), &old]);
        f.git(&["update-ref", MAIN, &new, &old]);
        let patch = patch_ids(&f.paths.root, &[&old], GIT_TIME, &|| false).unwrap().remove(&old);
        let step = StackMove { id, old: old.clone(), new: new.clone(), origin: origin.clone() };
        f.hub.write(|s| s.write_stack_move(&step, &[Moved { sha: old, patch, new: Some(new), pr: None }]).and_then(|()| s.apply_stack_move(id))).unwrap();
    }
}

fn cost(mut call: impl FnMut()) {
    use std::sync::atomic::Ordering::Relaxed;
    let n: usize = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let at = Instant::now();
    for _ in 0..n {
        call();
    }
    let took = at.elapsed().as_nanos();
    println!("COLLAB_BENCH {} {} {took}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
}

/// What the commits of a branch, the overlap of two members and the claim
/// step of a branch with a commit of its own cost after `moves` moves.
fn own_work_cost(moves: i64, of: &str) {
    let f = Fixture::new();
    f.commit(None, "a", "base\nstays\n", "stays");
    f.member("ann", "c", "base\nann\n");
    let (dir, _) = f.member("bob", "e", "base\nbob\n");
    move_by_hand(&f, moves);
    let (root, data) = (&*f.paths.root, &*f.paths.data);
    let members = ["ann".to_owned(), "bob".to_owned()];
    cost(|| match of {
        "commits" => assert!(own_commits(&|args: &[&str]| git(root, args), "collab/bob", MainFlow::Stack).is_some()),
        "overlap" => overlap(root, data, "ann", MainFlow::Stack, &members, &[], &|| false, &mut String::new()),
        _ => assert_eq!(worktree::advance_member_branch(root, &dir, "bob", MainFlow::Stack, &|| false), Ok(None)),
    });
}

#[test]
#[ignore = "measure on a quiet core"]
fn own_commits_cost_with_no_move() {
    own_work_cost(0, "commits");
}

#[test]
#[ignore = "measure on a quiet core"]
fn own_commits_cost_after_20_moves() {
    own_work_cost(20, "commits");
}

#[test]
#[ignore = "measure on a quiet core"]
fn overlap_cost_with_no_move() {
    own_work_cost(0, "overlap");
}

#[test]
#[ignore = "measure on a quiet core"]
fn overlap_cost_after_20_moves() {
    own_work_cost(20, "overlap");
}

#[test]
#[ignore = "measure on a quiet core"]
fn claim_step_cost_with_no_move() {
    own_work_cost(0, "claim");
}

#[test]
#[ignore = "measure on a quiet core"]
fn claim_step_cost_after_20_moves() {
    own_work_cost(20, "claim");
}

#[test]
#[ignore = "measure on a quiet core"]
fn on_main_cost_of_an_open_branch_with_no_move() {
    on_main_cost(0, false);
}

#[test]
#[ignore = "measure on a quiet core"]
fn on_main_cost_of_an_open_branch_after_1_move() {
    on_main_cost(1, false);
}

#[test]
#[ignore = "measure on a quiet core"]
fn on_main_cost_of_an_open_branch_after_20_moves() {
    on_main_cost(20, false);
}

#[test]
#[ignore = "measure on a quiet core"]
fn on_main_cost_of_a_commit_that_20_moves_carried() {
    on_main_cost(20, true);
}
