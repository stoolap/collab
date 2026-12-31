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
use serde_json::{Value, json};

fn git(root: &Path, args: &[&str]) -> String {
    super::super::git(root, args).unwrap_or_else(|| panic!("git {args:?}"))
}

fn repository(root: &Path) {
    std::fs::create_dir(root).unwrap();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.name", "Fixture"]);
    git(root, &["config", "user.email", "fixture@example.invalid"]);
    git(root, &["commit", "-qm", "base", "--allow-empty"]);
}

#[test]
fn pr_delivery_uses_the_remote_target_even_after_local_history_was_squashed() {
    let tmp = tempfile::tempdir().unwrap();
    let local = tmp.path().join("local");
    let remote = tmp.path().join("remote");
    repository(&local);
    let commit = |root: &Path, file: &str| {
        std::fs::write(root.join(file), format!("{file}\n")).unwrap();
        git(root, &["add", file]);
        git(root, &["commit", "-qm", file]);
        git(root, &["rev-parse", "HEAD"])
    };
    git(tmp.path(), &["clone", local.to_str().unwrap(), remote.to_str().unwrap()]);
    git(&remote, &["config", "user.name", "Squash Fixture"]);
    git(&remote, &["config", "user.email", "fixture@example.invalid"]);
    commit(&local, "earlier");
    commit(&local, "local");
    let base = commit(&remote, "earlier");
    assert_ne!(base, git(&local, &["rev-parse", "HEAD^"]));
    git(&remote, &["switch", "-qc", "proposal"]);
    let head = commit(&remote, "delivered");
    git(&remote, &["update-ref", "refs/pull/7/head", &head]);
    git(&remote, &["switch", "-q", "main"]);
    let base = commit(&remote, "target-only");
    commit(&remote, "new-base-tip");
    git(&local, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&local, &["config", "protocol.version", "0"]);
    fake_delivery_pr("main", &base, &head);
    let target = delivery_target(&local, 7, &|| false).unwrap();
    assert_eq!(git(&local, &["rev-parse", "refs/collab/pr-target/7"]), git(&remote, &["rev-parse", "main"]));
    let diff = git(&local, &["diff", "--name-only", &target.range()]);
    assert_eq!(diff, "delivered");
    assert_eq!(git(&local, &["diff", "--name-only", &format!("main...{head}")]), "delivered\nearlier");
    assert_eq!(target.stat, "1 file changed, 1 insertion(+), 0 deletions(-)");
    std::fs::write(tmp.path().join("evidence"), "earlier: shot\ndelivered: $ check-delivered\n").unwrap();
    let (needs, bad) = super::super::evidence::needs(&local, tmp.path(), &target.base, &target.head, false, &|| false);
    assert!(bad.is_empty());
    assert_eq!(needs.iter().map(|n| n.rule()).collect::<Vec<_>>(), ["delivered: $ check-delivered"]);
}

#[test]
fn pr_delivery_refuses_an_unavailable_target_and_a_changed_head() {
    let tmp = tempfile::tempdir().unwrap();
    let local = tmp.path().join("local");
    repository(&local);
    let head = git(&local, &["rev-parse", "HEAD"]);
    let missing = "f".repeat(40);
    git(&local, &["remote", "add", "origin", local.to_str().unwrap()]);
    git(&local, &["update-ref", "refs/pull/7/head", &head]);
    fake_delivery_pr("main", &missing, &head);
    let why = delivery_target(&local, 7, &|| false).unwrap_err();
    assert!(why.starts_with("Cannot verify the target of PR #7: the fetched branch does not contain the target commit."), "{why}");
    fake_delivery_pr("main", &head, &missing);
    let why = delivery_target(&local, 7, &|| false).unwrap_err();
    assert!(why.starts_with("PR #7 head changed while collab read it"), "{why}");
}

#[test]
fn a_task_done_as_a_pull_request_is_reviewed_at_its_head() {
    struct Client(Local);
    impl Client {
        fn call(&mut self, tool: &str, args: Value) -> (String, bool) {
            self.0.call(tool, Some(&serde_json::value::to_raw_value(&args).unwrap()), "1", &AtomicBool::new(false))
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("local");
    repository(&root);
    let git = |args: &[&str]| git(&root, args);
    let base = git(&["rev-parse", "HEAD"]);
    // PR 7's head: a commit on its own branch, as GitHub keeps it in
    // refs/pull/7/head of origin (here the repository itself)
    let push = |text: &str| {
        git(&["checkout", "-q", "feature"]);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/pr.rs"), text).unwrap();
        git(&["add", "src/pr.rs"]);
        git(&["commit", "-q", "-m", "x"]);
        git(&["checkout", "-q", "main"]);
        git(&["update-ref", "refs/pull/7/head", "feature"]);
        fake_delivery_pr("main", &base, &git(&["rev-parse", "feature"]));
    };
    git(&["branch", "feature"]);
    git(&["remote", "add", "origin", root.to_str().unwrap()]);
    let paths = Paths::new(root.clone(), tmp.path().join("sock"));
    paths.make_data().unwrap();
    let db = Database::open(&paths.dsn).unwrap();
    store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    let mut a = Client(Local::join(hub.clone(), &paths, "alice").unwrap());
    let mut b = Client(Local::join(hub.clone(), &paths, "bob").unwrap());
    push("fn pr() {}\n");
    a.call("task", json!({"title": "pr"}));
    a.call("claim", json!({"id": 1}));
    // one origin does not have is refused
    let (t, _) = a.call("done", json!({"id": 1, "note": "x", "pr": 9}));
    assert_eq!(t, "PR #9: could not fetch its head: git fetch failed. Call done again.");
    let (t, err) = a.call("done", json!({"id": 1, "note": "x", "pr": 7}));
    assert!(!err && t.contains("@bob reviews it"), "{t}");
    let (t, _) = b.call("read", json!({}));
    assert!(t.contains("@alice finished task 1 at ") && t.contains(" as PR #7 (x)"), "{t}");
    // a member in collab's process gets the command that shows the change
    let change = |t: &str| {
        let command = t.split("The change of task 1 to review: run `git ").nth(1).and_then(|t| t.split('`').next()).expect(t);
        git(&command.split(' ').collect::<Vec<_>>())
    };
    assert!(change(&t).contains("+fn pr() {}"), "{t}");
    assert!(t.contains("task 1 (@alice, in review by @bob) [PR #7] pr"), "{t}");
    let (t, _) = b.call("query", json!({"sql": "SELECT pr FROM tasks WHERE id = 1"}));
    assert_eq!(t, "pr\n7");
    // a fix pushed to the PR, done again without naming it: the PR's whole
    // change from its target, at the new head
    push("fn pr() { fixed() }\n");
    a.call("read", json!({}));
    let (t, err) = a.call("done", json!({"id": 1, "note": "fixed"}));
    assert!(!err && t.contains("@bob reviews it"), "{t}");
    let (t, _) = b.call("read", json!({}));
    let diff = change(&t);
    assert!(t.contains(" as PR #7 (fixed)") && diff.contains("+fn pr() { fixed() }") && !diff.contains("fn pr() {}"), "{t}\n{diff}");
    // approved, it merges on GitHub: alice's branch has no approval to merge
    b.call("review", json!({"id": 1, "approve": true, "note": "ok"}));
    let (t, _) = a.call("read", json!({}));
    assert!(t.contains("It is done; PR #7 merges on GitHub, not with ready."), "{t}");
    // and no other way to merge is named
    assert!(t.contains("approved task "), "{t}");
    for other in ["its owner marks the branch ready", "collab merges it now", "merges it once that passes", "it made no commit"] {
        assert!(!t.contains(other), "{other}: {t}");
    }
    assert_eq!(hub.approved_at("alice"), None);
    git(&["branch", "collab/alice"]);
    let (t, err) = a.call("ready", json!({}));
    assert!(err && t == "nothing on collab/alice is approved: task 1 is PR #7, which merges on GitHub, not with ready", "{t}");
    // a change to the approved PR is seen at the PR's head, not alice's branch
    let (t, _) = a.call("done", json!({"id": 1, "note": "same"}));
    assert_eq!(t, "task 1 is done and refs/collab/pr/7 has not changed since its approval: PR #7 merges on GitHub");
    push("fn pr() { again() }\n");
    let (t, err) = a.call("done", json!({"id": 1, "note": "again"}));
    assert!(!err && t.contains("@bob reviews it"), "{t}");
    let (t, _) = b.call("read", json!({}));
    let diff = change(&t);
    assert!(t.contains(" as PR #7 (again)") && diff.contains("+fn pr() { again() }") && !diff.contains("fixed()"), "{t}\n{diff}");
    // a number without a sha is kept at the PR's head, not alice's branch
    let head = git(&["rev-parse", "--short=7", "refs/pull/7/head"]);
    assert!(!a.call("metric", json!({"task": 1, "name": "q6", "value": 1})).1);
    let (t, _) = b.call("query", json!({"sql": "SELECT sha FROM metrics WHERE task = 1"}));
    assert_eq!(t, format!("sha\n{head}"));
}

#[test]
fn pr_poll_schedule_has_no_idle_calls_and_checks_a_still_open_pr_hourly() {
    let now = Instant::now();
    let empty = BTreeSet::new();
    let numbers = [7].into_iter().collect();
    let mut schedule = Schedule::default();
    for second in 0..=3600 {
        let at = now + Duration::from_secs(second);
        assert!(!schedule.fetch(at, false, false));
        assert!(!schedule.status(at, &empty, None));
    }
    let (mut git, mut gh) = (0, 0);
    for second in 0..=24 * 3600 {
        let at = now + Duration::from_secs(second);
        if schedule.fetch(at, false, true) {
            git += 1;
            schedule.fetch_at = Some(at);
        }
        if schedule.status(at, &numbers, Some("a")) {
            gh += 1;
            schedule.status_at = Some(at);
            schedule.tip = Some("a".into());
            schedule.numbers = numbers.clone();
        }
    }
    assert_eq!((git, gh), (289, 25));
    let end = now + Duration::from_secs(24 * 3600 + 1);
    assert!(schedule.status(end, &numbers, Some("b")));
    assert!(!schedule.status(end, &numbers, Some("a")));
}

#[test]
fn following_origin_never_discards_local_commits_or_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let origin = tmp.path().join("origin");
    let remote = tmp.path().join("remote");
    let local = tmp.path().join("local");
    repository(&remote);
    git(tmp.path(), &["clone", "--bare", remote.to_str().unwrap(), origin.to_str().unwrap()]);
    git(tmp.path(), &["clone", origin.to_str().unwrap(), local.to_str().unwrap()]);
    git(&local, &["config", "user.name", "Fixture"]);
    git(&local, &["config", "user.email", "fixture@example.invalid"]);
    git(&remote, &["remote", "add", "origin", origin.to_str().unwrap()]);
    let advance_origin = || {
        git(&remote, &["commit", "-qm", "upstream", "--allow-empty"]);
        git(&remote, &["push", "origin", "main"]);
        git(&remote, &["rev-parse", "HEAD"])
    };
    let mut paths = Paths::new(local.clone(), tmp.path().join("sock"));
    paths.data = tmp.path().join("data");
    std::fs::create_dir(&paths.data).unwrap();
    let head = || git(&local, &["rev-parse", "HEAD"]);
    let start = head();
    let upstream = advance_origin();
    assert!(follow_main(&paths, &|| true).is_err());
    assert_eq!(head(), start);
    std::fs::write(local.join("draft"), "keep it").unwrap();
    assert!(follow_main(&paths, &|| false).unwrap_err().contains("local changes"));
    assert_eq!(head(), start);
    std::fs::remove_file(local.join("draft")).unwrap();
    assert_eq!(follow_main(&paths, &|| false).unwrap(), upstream);
    assert_eq!(head(), upstream);
    assert_eq!(git(&paths.data.join("main"), &["rev-parse", "HEAD"]), upstream);
    git(&local, &["commit", "-qm", "local", "--allow-empty"]);
    let own = head();
    assert!(follow_main(&paths, &|| false).unwrap_err().contains("1 local commit"));
    advance_origin();
    assert!(follow_main(&paths, &|| false).unwrap_err().contains("1 local commit"));
    assert_eq!(head(), own);
    assert_eq!(git(&paths.data.join("main"), &["rev-parse", "HEAD"]), upstream);
}

#[cfg(unix)]
#[test]
fn delivery_to_merge_uses_one_initial_and_one_changed_tip_github_request() {
    let tmp = tempfile::tempdir().unwrap();
    let origin = tmp.path().join("origin");
    let local = tmp.path().join("local");
    repository(&origin);
    git(tmp.path(), &["clone", origin.to_str().unwrap(), local.to_str().unwrap()]);
    let mut paths = Paths::new(local, tmp.path().join("sock"));
    paths.data = tmp.path().join("data");
    std::fs::create_dir(&paths.data).unwrap();

    let db = Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    let hub = Hub::with_main_flow(Session::new(db).unwrap(), MainFlow::Pr).unwrap();
    let approved = "a".repeat(40);
    let wait = store::TaskWait::Task(1);
    hub.write(|s| {
        s.add_task(1, "PR delivery", "ann", None, None)?;
        s.claim(1, "ann", &mut String::new())?;
        s.done_delivery(1, "ann", None, None, false, Some(&approved), None, Some(7), None, false, false, &mut String::new())?;
        s.add_task(2, "Dependent task", "bob", None, None)?;
        s.set_task_wait(2, wait)
    })
    .unwrap();
    let mut schedule = Schedule::default();
    let (mut tip, mut why) = (None, None);
    let calls = std::cell::Cell::new(0);
    let start = Instant::now();
    let mut poll = |elapsed, state, merge: serde_json::Value| {
        let reply = serde_json::json!({"data":{"repository":{"p7":{
            "state": state, "baseRefName":"main", "headRefOid":approved, "mergeCommit":merge
        }}}});
        update(&hub, &paths, start + Duration::from_secs(elapsed), false, &mut schedule, &mut tip, &mut why, &|| false, |numbers| {
            calls.set(calls.get() + 1);
            let mut fake = Command::new("sh");
            fake.args(["-c", "printf '%s\\n' \"$1\"", "gh", &reply.to_string()]);
            request_prs(&mut fake, "fixture", "project", numbers, &|| false)
        })
        .unwrap();
        schedule.fetch_at
    };
    poll(0, "OPEN", serde_json::Value::Null);
    poll(300, "OPEN", serde_json::Value::Null);
    assert_eq!(hub.read(|s| s.task_wait(2)).unwrap(), Some(wait));
    git(&origin, &["commit", "-qm", "merge", "--allow-empty"]);
    poll(600, "MERGED", serde_json::json!({"oid":git(&origin, &["rev-parse", "HEAD"])}));
    assert_eq!(hub.read(|s| s.task_wait(2)).unwrap(), None);
    poll(601, "MERGED", serde_json::Value::Null);
    assert_eq!(calls.get(), 2);

    let merged = git(&origin, &["rev-parse", "HEAD"]);
    git(&paths.root, &["reset", "--hard", "HEAD^"]);
    hub.write(|s| {
        s.add_task(3, "Another dependent task", "bob", None, None)?;
        s.set_task_wait(3, wait)
    })
    .unwrap();
    // The answer arrives before the next fetch. The saved tip no longer matches main.
    let fetched_at = poll(602, "MERGED", serde_json::json!({"oid":merged}));
    assert_eq!(fetched_at, Some(start + Duration::from_secs(600)));
    assert_eq!(calls.get(), 3);
    assert_eq!(hub.read(|s| s.task_wait(3)).unwrap(), Some(wait));
    // The next fetch restores main at the same tip and makes the PR eligible again.
    poll(900, "MERGED", serde_json::json!({"oid":merged}));
    assert_eq!(calls.get(), 4);
    assert_eq!(hub.read(|s| s.task_wait(3)).unwrap(), None);
    assert_eq!(schedule.fetch_at, Some(start + Duration::from_secs(900)));
}

#[test]
fn pr_wait_depends_on_the_approved_head_and_published_merge() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    repository(&root);
    let base = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["commit", "-qm", "merge result", "--allow-empty"]);
    let merged = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["update-ref", ORIGIN_MAIN, &merged]);
    let db = Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    let hub = Hub::with_main_flow(Session::new(db).unwrap(), MainFlow::Pr).unwrap();
    let approved = "a".repeat(40);
    let different = "b".repeat(40);
    let wait = store::TaskWait::Task(1);
    hub.set_roles(vec![("ann".into(), Role::Advisor)]);
    hub.write(|s| {
        s.add_task(1, "PR", "ann", None, None)?;
        s.claim(1, "ann", &mut String::new())?;
        s.done_delivery(1, "ann", None, None, false, Some(&approved), None, Some(7), None, false, false, &mut String::new())?;
        s.add_task(2, "Later", "bob", None, None)?;
        s.set_task_wait(2, wait)
    })
    .unwrap();
    let targets = hub.read(Session::waited_tasks).unwrap();
    let rejection = hub.change_task_wait(2, "ann", None, i64::MAX, None, || false).unwrap();
    assert!(rejection.unwrap_err().contains("only @bob or the user"));
    let check = |state: &str, branch: &str, sha: &str, tip: &str, stop: bool| {
        let pr = Pr {
            state: state.into(),
            base_ref_name: branch.into(),
            base_ref_oid: None,
            head_ref_oid: sha.into(),
            merge_commit: Some(PrCommit { oid: merged.clone() }),
        };
        update_waits(&hub, &root, &targets, &[("p7".into(), Some(pr))].into_iter().collect(), &mut Some(tip.into()), &|| stop).unwrap();
        hub.read(|s| s.task_wait(2)).unwrap()
    };
    for _ in 0..2 {
        assert_eq!(check("CLOSED", "main", &approved, &merged, false), Some(wait));
    }
    let notices = hub.read(Session::question_deliveries).unwrap();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].member, "bob");
    assert!(notices[0].body.contains("closed without a merge"));
    assert_eq!(check("OPEN", "main", &approved, &merged, false), Some(wait));
    assert_eq!(check("MERGED", "other", &approved, &merged, false), Some(wait));
    assert_eq!(check("MERGED", "main", &different, &merged, false), Some(wait));
    let notices = hub.read(Session::question_deliveries).unwrap();
    assert_eq!(notices.len(), 3);
    assert!(notices.iter().any(|n| n.body.contains(&approved) && n.body.contains(&different)));
    assert_eq!(check("MERGED", "main", &approved, &base, false), Some(wait));
    assert_eq!(check("MERGED", "main", &approved, &merged, true), Some(wait));
    assert_eq!(check("MERGED", "main", &approved, &merged, false), None);
}

#[test]
fn a_saved_pr_observation_is_not_posted_again_after_restart_and_clears_with_the_wait() {
    let tmp = tempfile::tempdir().unwrap();
    let dsn = format!("file://{}", tmp.path().join("db").display());
    let approved = "a".repeat(40);
    let wait = store::TaskWait::Task(1);
    let db = Database::open(&dsn).unwrap();
    store::init_schema(&db).unwrap();
    let hub = Hub::with_main_flow(Session::new(db.clone()).unwrap(), MainFlow::Pr).unwrap();
    hub.write(|s| {
        s.add_task(1, "PR", "ann", None, None)?;
        s.claim(1, "ann", &mut String::new())?;
        s.done_delivery(1, "ann", None, None, false, Some(&approved), None, Some(7), None, false, false, &mut String::new())?;
        s.add_task(2, "Later", "bob", None, None)?;
        s.set_task_wait(2, wait)
    })
    .unwrap();
    let target = hub.read(|s| s.wait_target(1)).unwrap().unwrap();
    hub.observe_pr_wait(&target, PrObservation::Closed, &|| false).unwrap();
    hub.observe_pr_wait(&target, PrObservation::Error("Network unavailable."), &|| false).unwrap();
    let before = hub.read(Session::question_deliveries).unwrap();
    assert_eq!(before.len(), 2);
    db.close().unwrap();
    drop(hub);
    let db = Database::open(&dsn).unwrap();
    let hub = Hub::with_main_flow(Session::new(db.clone()).unwrap(), MainFlow::Pr).unwrap();
    hub.observe_pr_wait(&target, PrObservation::Error("Network unavailable."), &|| false).unwrap();
    hub.observe_pr_wait(&target, PrObservation::Closed, &|| false).unwrap();
    let after = hub.read(Session::question_deliveries).unwrap();
    assert_eq!(before.iter().map(|n| n.id).collect::<Vec<_>>(), after.iter().map(|n| n.id).collect::<Vec<_>>());
    assert_eq!(hub.read(|s| s.task_wait(2)).unwrap(), Some(wait));
    let state = |db: &Database| {
        db.query("SELECT state FROM pr_task_observations WHERE task = $1", (2,)).unwrap().next().transpose().unwrap().map(|row| row.get::<String>(0).unwrap())
    };
    assert_eq!(state(&db).as_deref(), Some("closed"));
    hub.release_task_wait(2, wait, "PR #7 merged.", None, Some(&target), true, &|| false).unwrap();
    assert_eq!(state(&db), None);
}

#[cfg(unix)]
#[test]
fn stop_reaches_git_and_gh_before_spawn_and_while_the_child_runs() {
    let tmp = tempfile::tempdir().unwrap();
    for program in ["git", "gh"] {
        let marker = tmp.path().join(program);
        let command = || {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", "printf running > \"$1\"; exec sleep 30", program]).arg(&marker);
            cmd
        };
        assert!(output(&mut command(), program, LIMIT, &|| true).is_err());
        assert!(!marker.exists());
        let began = Instant::now();
        let result = output(&mut command(), program, LIMIT, &|| marker.exists());
        assert!(result.is_err_and(|why| why.contains("stopped")));
        assert!(marker.is_file());
        assert!(began.elapsed() < Duration::from_secs(5));
        assert!(output(&mut command(), program, Duration::from_millis(50), &|| false).is_err_and(|why| why.contains("timed out")));
    }
}

#[cfg(unix)]
#[test]
fn a_blocked_fetch_does_not_hold_the_claim_and_server_stop_kills_it() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    repository(&root);
    let marker = tmp.path().join("fetch-running");
    git(&root, &["remote", "add", "origin", root.to_str().unwrap()]);
    git(&root, &["config", "remote.origin.uploadpack", &format!("sh -c 'touch {}; exec sleep 30'", marker.display())]);
    let paths = Paths::new(root.clone(), tmp.path().join("sock"));
    main_flow(&paths, Some(MainFlow::Pr)).unwrap();
    let (hub, server) = super::super::start(&paths).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !marker.exists() {
        assert!(Instant::now() < deadline, "fetch did not start");
        thread::sleep(Duration::from_millis(10));
    }
    hub.write(|s| s.add_task(1, "Take this", "ann", None, None)).unwrap();
    let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap();
    let began = Instant::now();
    let args = RawValue::from_string(r#"{"id":1}"#.into()).unwrap();
    let (text, err) = ann.call("claim", Some(&args), "1", &AtomicBool::new(false));
    assert!(!err, "{text}");
    assert!(began.elapsed() < Duration::from_secs(3));
    hub.stop_pr_poll();
    drop(ann);
    server.close().unwrap();
    assert!(began.elapsed() < Duration::from_secs(5));
}

#[test]
fn the_next_task_does_not_replay_a_merge_squash_or_rebase_delivery() {
    for style in ["merge", "squash", "rebase"] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("repo");
        repository(&root);
        git(&root, &["switch", "-qc", "collab/ann"]);
        let add = |file| {
            std::fs::write(root.join(file), file).unwrap();
            git(&root, &["add", file]);
            git(&root, &["commit", "-qm", file]);
            git(&root, &["rev-parse", "HEAD"])
        };
        let delivered = add("delivered");
        let later = add("later");
        git(&root, &["switch", "-q", "main"]);
        add("upstream");
        match style {
            "merge" => {
                git(&root, &["merge", "--no-ff", "-qm", "merge", &delivered]);
            }
            "squash" => {
                git(&root, &["merge", "--squash", &delivered]);
                git(&root, &["commit", "-qm", "squash"]);
            }
            _ => {
                git(&root, &["cherry-pick", &delivered]);
            }
        }
        git(&root, &["switch", "-q", "collab/ann"]);
        git(&root, &["merge-base", "--is-ancestor", &delivered, "HEAD"]);
        git(&root, &["branch", "collab-pr-backup/ann-7", "HEAD"]);
        git(&root, &["rebase", "--onto", "main", &delivered, "collab/ann"]);
        assert_eq!(git(&root, &["rev-parse", "collab-pr-backup/ann-7"]), later);
        assert_eq!(git(&root, &["log", "--format=%s", "main..HEAD"]), "later");
        assert_eq!(git(&root, &["diff", "--name-only", "main...HEAD"]), "later");
    }
}

#[cfg(unix)]
#[test]
fn gh_reads_the_requested_repository_and_all_waited_prs_in_one_call() {
    let mut command = Command::new("sh");
    command.args([
        "-c",
        r#"
set -eu
[ "$GIT_TERMINAL_PROMPT" = 0 ] && [ "$GH_PROMPT_DISABLED" = 1 ]
[ "$1 $2 $3 $4" = 'api graphql --hostname github.com' ]
case "$6" in *'p7:pullRequest(number:7)'*'baseRefName baseRefOid headRefOid'*'p9:pullRequest(number:9)'*) ;; *) exit 1 ;; esac
[ "$8 ${10}" = 'owner=fixture repo=example' ]
printf '%s\n' '{"data":{"repository":{"p7":{"state":"OPEN","baseRefName":"main","baseRefOid":"def","headRefOid":"abc","mergeCommit":null},"p9":null}}}'
"#,
        "gh",
    ]);
    let result = request_prs(&mut command, "fixture", "example", &[7, 9].into_iter().collect(), &|| false).unwrap();
    let pr = result.get("p7").unwrap().as_ref().unwrap();
    assert_eq!(pr.state, "OPEN");
    assert_eq!(pr.base_ref_oid.as_deref(), Some("def"));
    assert!(result.get("p9").unwrap().is_none());
    assert_eq!(github_repo("git@github.com:fixture/example.git"), Some(("fixture", "example")));
    assert_eq!(github_repo("https://github.com.evil/fixture/example.git"), None);
}
