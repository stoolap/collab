use super::*;
use crate::store::MergeNotice;
use serde_json::{Value, json};

/// A group in `flow` whose stack has one (task 1), two (task 2) and three
/// (task 1) past origin/main. Branch a carries one, and b carries two.
struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    db: Database,
    hub: Hub,
    made: Vec<String>,
    schedule: Schedule,
    tip: Option<String>,
    start: Instant,
    /// How often gh ran.
    calls: usize,
}

const OLD: &str = "2020-01-01T00:00:00Z";
const LATER: &str = "2999-01-01T00:00:00Z";

fn git_in(root: &Path, args: &[&str]) -> String {
    git(root, args).unwrap_or_else(|| panic!("git {args:?}"))
}

/// A pull request as GitHub answers with it.
fn node(number: i64, state: &str, head: &str, ended: Option<&str>) -> Value {
    json!({
        "number": number, "state": state, "isDraft": false, "isCrossRepository": false, "closedAt": ended, "headRefOid": head,
        "mergeCommit": (state == "MERGED").then(|| json!({"oid": "c".repeat(40)})), "statusCheckRollup": {"state": "SUCCESS"},
    })
}

impl Fixture {
    fn new(flow: MainFlow) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let (origin, root) = (tmp.path().join("origin"), tmp.path().join("repo"));
        std::fs::create_dir(&origin).unwrap();
        git_in(&origin, &["init", "-q", "-b", "main"]);
        git_in(&origin, &["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgSign=false", "commit", "-qm", "base", "--allow-empty"]);
        git_in(tmp.path(), &["clone", "-q", origin.to_str().unwrap(), root.to_str().unwrap()]);
        for (key, value) in [("user.name", "t"), ("user.email", "t@t"), ("commit.gpgSign", "false")] {
            git_in(&root, &["config", key, value]);
        }
        let db = Database::open_in_memory().unwrap();
        store::init_schema(&db).unwrap();
        let hub = Hub::with_main_flow(Session::new(db.clone()).unwrap(), flow).unwrap();
        let mut f = Self { _tmp: tmp, root, db, hub, made: Vec::new(), schedule: Schedule::default(), tip: None, start: Instant::now(), calls: 0 };
        for id in [1, 2] {
            f.hub.write(|s| s.add_task(id, &format!("Title {id}"), "ann", None, None)).unwrap();
        }
        for (task, title) in [(1, "one"), (2, "two"), (1, "three")] {
            f.commit(task, title);
        }
        f.adopt("a", 0);
        f.adopt("b", 1);
        f
    }

    fn commit(&mut self, task: i64, title: &str) {
        git_in(&self.root, &["commit", "-qm", title, "--allow-empty"]);
        let sha = git_in(&self.root, &["rev-parse", "HEAD"]);
        let notice = MergeNotice { id: 1, task: Some(task), sha: sha.clone(), body: String::new() };
        self.hub.write(|s| s.record_merge(&notice, &[&sha])).unwrap();
        self.made.push(sha);
    }

    /// `branch` carries commit `n` of the stack, which is its head too.
    fn adopt(&self, branch: &str, n: usize) {
        let sha = &self.made[n];
        self.hub.write(|s| s.adopt_stack_branch(branch, sha, &[(sha.clone(), None)])).unwrap();
    }

    fn branches(&self) -> Vec<StackBranch> {
        self.hub.read(Session::stack_branches).unwrap()
    }

    /// A round of the worker `at` seconds after the start. gh answers with
    /// `prs`, a list for each branch.
    fn round(&mut self, at: u64, prs: &[(&str, Vec<Value>)]) {
        let repository: serde_json::Map<String, Value> = self
            .branches()
            .iter()
            .map(|b| (format!("b{}", b.id), json!({"nodes": prs.iter().find(|(name, _)| *name == b.branch).map_or(&[][..], |(_, prs)| prs)})))
            .collect();
        self.answer(at, &format!("printf '%s\\n' '{}'", json!({"data": {"repository": repository}})), &|| false);
    }

    fn answer(&mut self, at: u64, gh: &str, stop: &dyn Fn() -> bool) {
        let (calls, now) = (&mut self.calls, self.start + Duration::from_secs(at));
        update(&self.hub, &self.root, now, false, &mut self.schedule, &mut self.tip, stop, |branches| {
            *calls += 1;
            request(Command::new("sh").args(["-c", gh, "gh"]), "fixture", "project", branches, stop)
        })
        .unwrap();
    }

    fn board(&self) -> String {
        let mut out = String::new();
        self.hub.board(&mut out).unwrap();
        out.split_inclusive('\n').filter(|l| !l.starts_with("task ")).collect()
    }

    fn list(&self) -> String {
        let mut out = String::new();
        list(&self.hub, &self.root, &mut out).unwrap();
        out
    }

    fn carried(&self) -> Vec<String> {
        self.hub.read(|s| s.stack_sets()).unwrap().into_iter().map(|c| c.branch).collect()
    }

    fn notices(&self) -> Vec<String> {
        let rows = self.db.query("SELECT body FROM messages WHERE body LIKE '%closed without a merge%' ORDER BY id", ()).unwrap();
        rows.map(|r| r.unwrap().get(0).unwrap()).collect()
    }
}

#[test]
fn each_open_pull_request_is_a_line_of_the_board_and_of_the_list() {
    let mut f = Fixture::new(MainFlow::Stack);
    assert!(f.list().contains("\nPR branch a: its pull request is not read yet\n"));
    f.adopt("c", 2);
    f.adopt("d", 1);
    let (one, moved) = (f.made[0].clone(), "f".repeat(40));
    let mut draft = node(8, "OPEN", &moved, None);
    (draft["isDraft"], draft["statusCheckRollup"]) = (json!(true), Value::Null);
    let mut fork = node(9, "OPEN", &one, None);
    fork["isCrossRepository"] = json!(true);
    let prs = [("a", vec![node(7, "OPEN", &one, None), node(3, "CLOSED", &one, Some(LATER))]), ("b", vec![draft]), ("c", vec![fork])];
    f.round(0, &prs);
    let short = |sha: &str| sha[..7].to_owned();
    // a does not have three, the second commit of its task
    let lines = format!(
        "PR #7 (open, CI passed) a at {} · 1 commit of its tasks not on it\nPR #8 (draft, no CI) b at fffffff · collab knows head {}\n",
        short(&one),
        short(&f.made[1])
    );
    assert_eq!(f.board(), lines);
    assert!(f.list().contains(&format!("\n{lines}PR branch c: no pull request\nPR branch d: no pull request\ntask 1: ")), "{}", f.list());

    // CI in each state, and a merge of the stack that counts with no gh call
    for (n, (state, ci)) in [("FAILURE", "CI failed"), ("ERROR", "CI failed"), ("PENDING", "CI running"), ("EXPECTED", "CI running")].iter().enumerate() {
        let mut pr = node(7, "OPEN", &one, None);
        pr["statusCheckRollup"]["state"] = json!(state);
        f.round(300 * (n as u64 + 1), &[("a", vec![pr])]);
        assert!(f.board().starts_with(&format!("PR #7 (open, {ci}) a at ")), "{}", f.board());
    }
    assert_eq!(f.calls, 5);
    f.commit(1, "four");
    f.round(1201, &[]);
    assert!(f.board().contains(" · 2 commits of its tasks not on it"), "{}", f.board());
    // a merged one is only in the list
    f.round(1500, &[("a", vec![node(7, "MERGED", &one, Some(LATER))])]);
    assert_eq!((f.calls, f.board()), (6, String::new()));
    assert!(f.list().contains("\nPR #7 (merged as ccccccc) a at "), "{}", f.list());
    assert_eq!(f.carried(), ["a", "b", "c", "d"]);
    assert_eq!(f.notices(), [""; 0]);
}

#[test]
fn a_pull_request_that_closes_without_a_merge_releases_its_set() {
    let mut f = Fixture::new(MainFlow::Stack);
    f.adopt("c", 0);
    let one = f.made[0].clone();
    let closed = || [("a", vec![node(7, "CLOSED", &one, Some(LATER))])];
    f.round(0, &[("a", vec![node(7, "OPEN", &one, None)])]);
    assert_eq!(f.notices(), [""; 0]);
    f.round(300, &closed());
    f.round(600, &closed());
    // its commit stays in the stack, and on the other branch that has it
    assert_eq!((f.carried(), f.board()), (vec!["b".to_owned(), "c".to_owned()], String::new()));
    let notices = f.notices();
    assert_eq!(notices.len(), 1);
    assert!(notices[0].starts_with("PR #7 closed without a merge. Its branch a does not carry its 1 commit of the stack now."), "{notices:?}");
    let list = f.list();
    assert!(list.contains("\nPR #7 (closed without a merge) a at ") && list.contains(" · its commits do not count as on this branch\n"), "{list}");
    assert!(list.contains("\ntask 1: 2 commits, 1 in c · Title 1\n"), "{list}");

    // opened again, it carries what it did, and a second close releases it
    f.round(900, &[("a", vec![node(7, "OPEN", &one, None)])]);
    assert_eq!(f.carried(), ["a", "b", "c"]);
    f.round(1200, &closed());
    assert_eq!((f.carried().len(), f.notices().len()), (2, 2));
    // adopted again, a pull request that closed before that is not of it
    f.adopt("a", 0);
    f.round(1500, &[("a", vec![node(7, "CLOSED", &one, Some(OLD))])]);
    assert_eq!((f.carried().len(), f.notices().len()), (3, 2));
    assert!(f.list().contains("\nPR branch a: no pull request\n"), "{}", f.list());
}

#[test]
fn a_closed_pull_request_that_merges_before_the_next_read_takes_its_set_back() {
    let mut f = Fixture::new(MainFlow::Stack);
    let one = f.made[0].clone();
    f.round(0, &[("a", vec![node(7, "CLOSED", &one, Some(LATER))])]);
    assert_eq!(f.carried(), ["b"]);
    f.round(300, &[("a", vec![node(7, "MERGED", &one, Some(LATER))])]);
    assert_eq!((f.carried(), f.notices().len()), (vec!["a".to_owned(), "b".to_owned()], 1));
    let list = f.list();
    assert!(list.contains("\nPR #7 (merged as ccccccc) a at ") && !list.contains("do not count"), "{list}");
}

#[test]
fn an_old_pull_request_with_the_name_counts_only_if_it_merged_the_known_head() {
    let mut f = Fixture::new(MainFlow::Stack);
    let (one, other) = (f.made[0].clone(), "f".repeat(40));
    f.round(0, &[("a", vec![node(5, "CLOSED", &one, Some(OLD)), node(4, "MERGED", &other, Some(OLD))])]);
    assert!(f.list().contains("\nPR branch a: no pull request\n"), "{}", f.list());
    f.round(300, &[("a", vec![node(5, "CLOSED", &one, Some(OLD)), node(4, "MERGED", &one, Some(OLD))])]);
    assert!(f.list().contains("\nPR #4 (merged as ccccccc) a at "), "{}", f.list());
    assert_eq!(f.carried(), ["a", "b"]);
}

#[test]
fn a_released_branch_is_read_hourly_and_no_branch_never() {
    let mut f = Fixture::new(MainFlow::Stack);
    let ended = [("a", vec![node(7, "CLOSED", &f.made[0], Some(LATER))]), ("b", vec![node(8, "CLOSED", &f.made[1], Some(LATER))])];
    for at in (0..=3600).step_by(300) {
        f.round(at, &ended);
    }
    assert_eq!(f.calls, 2);
    f.db.execute("DELETE FROM stack_branches", ()).unwrap();
    for at in (3900..=9000).step_by(300) {
        f.round(at, &[]);
    }
    assert_eq!((f.calls, f.board(), f.schedule.numbers.is_empty()), (2, String::new(), true));
}

#[test]
fn a_failed_read_keeps_the_lines_and_says_why() {
    let mut f = Fixture::new(MainFlow::Stack);
    let open = [("a", vec![node(7, "OPEN", &f.made[0], None)])];
    f.round(0, &open);
    let line = f.board();
    f.answer(300, "exit 1", &|| false);
    let why = "The PR lines are not current: Reading GitHub pull requests failed. Check `gh auth status`";
    assert!(f.board().starts_with(&format!("{line}{why}")), "{}", f.board());
    assert!(f.list().contains(&format!("\n{why}")), "{}", f.list());
    f.round(600, &open);
    assert_eq!(f.board(), line);
    // origin does not answer: the fetch fails, and gh is not asked
    let calls = f.calls;
    git_in(&f.root, &["remote", "set-url", "origin", "none"]);
    f.round(900, &open);
    assert_eq!((f.board(), f.calls), (format!("{line}The PR lines are not current: git fetch failed.\n"), calls));
}

#[test]
fn a_stop_before_the_read_or_while_it_runs_changes_nothing() {
    let mut f = Fixture::new(MainFlow::Stack);
    let one = f.made[0].clone();
    f.round(0, &[("a", vec![node(7, "OPEN", &one, None)])]);
    let before = (f.board(), f.carried());
    f.answer(300, "exit 1", &|| true);
    assert_eq!((f.calls, (f.board(), f.carried())), (1, before.clone()));
    let running = f.root.join("running");
    let stop = running.clone();
    let began = Instant::now();
    f.answer(600, &format!("touch '{}'; exec sleep 60", running.display()), &move || stop.exists());
    assert!(running.exists() && began.elapsed() < Duration::from_secs(10));
    assert_eq!((f.calls, (f.board(), f.carried())), (2, before));
    assert_eq!(f.notices(), [""; 0]);
}

#[test]
fn stop_ends_the_worker_while_it_fetches_and_the_worker_never_moves_main() {
    let f = Fixture::new(MainFlow::Stack);
    let mut paths = Paths::new(f.root.clone(), f.root.join("sock"));
    paths.data = f.root.join("data");
    std::fs::create_dir(&paths.data).unwrap();
    main_flow(&paths, Some(MainFlow::Stack)).unwrap();
    let running = f.root.join("running");
    git_in(&f.root, &["config", "remote.origin.uploadpack", &format!("sh -c 'touch {}; exec sleep 60'", running.display())]);
    let main = git_in(&f.root, &["rev-parse", "main"]);
    let (hub, server) = super::super::super::start(&paths).unwrap();
    hub.write(|s| s.adopt_stack_branch("a", &f.made[0], &[(f.made[0].clone(), None)])).unwrap();
    hub.pr_poll.wake(true);
    let began = Instant::now();
    while !running.exists() {
        assert!(began.elapsed() < Duration::from_secs(15), "the fetch did not start");
        thread::sleep(Duration::from_millis(10));
    }
    let began = Instant::now();
    hub.stop_pr_poll();
    server.close().unwrap();
    assert!(began.elapsed() < Duration::from_secs(10));
    assert_eq!(git_in(&f.root, &["rev-parse", "main"]), main);
}

#[test]
fn the_other_flows_have_no_line_of_it() {
    for flow in [MainFlow::Local, MainFlow::Pr] {
        let f = Fixture::new(flow);
        let mut board = String::new();
        f.hub.board(&mut board).unwrap();
        assert_eq!(board, "task 1 (open) Title 1\ntask 2 (open) Title 2\n");
    }
}

#[test]
fn gh_gets_each_branch_name_as_a_variable() {
    let f = Fixture::new(MainFlow::Stack);
    f.adopt("fix/\"x", 0);
    let branches = f.branches();
    let id = branches[2].id;
    let script = format!(
        r#"
[ "$1 $2 $3 $4" = 'api graphql --hostname github.com' ] || exit 1
case "$6" in *'$b{id}:String!'*'b{id}:pullRequests(baseRefName:"main",headRefName:$b{id},first:10,orderBy:{{field:CREATED_AT,direction:DESC}}){{nodes{{{FIELDS}}}}}'*) ;; *) exit 1 ;; esac
[ "$8 ${{10}} ${{16}}" = 'owner=fixture repo=project b{id}=fix/"x' ] || exit 1
printf '%s\n' '{{"data":{{"repository":{{"b{id}":{{"nodes":[]}}}}}}}}'
"#
    );
    let got = request(Command::new("sh").args(["-c", &script, "gh"]), "fixture", "project", &branches, &|| false).unwrap();
    assert_eq!(got.into_iter().map(|(branch, prs)| (branch, prs.len())).collect::<Vec<_>>(), [("fix/\"x".to_owned(), 0)]);
}
