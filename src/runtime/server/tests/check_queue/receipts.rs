//! What a delivery's receipt says of each thing that ran, was cut, did not
//! run or was given, and that no row stays open for a check that is over.

use super::*;
use crate::store::{Receipt, ReceiptKind, ReceiptResult};

pub(super) fn call(member: &mut Local, name: &str, args: serde_json::Value) -> String {
    let (text, failed) = member.call(name, Some(&RawValue::from_string(args.to_string()).unwrap()), "1", &AtomicBool::new(false));
    assert!(!failed, "{name}: {text}");
    text
}

/// ann holds task 1 with these criteria, a commit on her branch.
fn ann(f: &Fixture, accept: &[&str]) -> (Local, String) {
    let head = f.commit();
    git(&f.paths.root, &["branch", "-f", "collab/ann", &head]).unwrap();
    let mut ann = Local::join(f.hub.clone(), &f.paths, "ann").unwrap();
    call(&mut ann, "task", serde_json::json!({"title": "lexer", "claim": true, "accept": accept}));
    (ann, head)
}

fn done(member: &mut Local) {
    call(member, "done", serde_json::json!({"id": 1, "note": "ready"}));
}

/// The newest receipt of task 1, a line for each row, without its times.
pub(super) fn lines(hub: &Hub) -> Vec<String> {
    let line = |row| {
        let line = Receipt { ms: None, ..row }.line();
        format!("{}: {}", line.head, line.what)
    };
    hub.read(|s| s.receipt(1)).unwrap().into_iter().map(line).collect()
}

/// What a member's `query` answers.
pub(super) fn table(hub: &Hub, sql: &str) -> String {
    let mut out = String::new();
    hub.read(|s| s.query(sql, 4096, &mut out)).unwrap();
    out
}

fn count(hub: &Hub) -> String {
    table(hub, "SELECT COUNT(*) AS n FROM receipts")
}

#[test]
fn each_end_of_a_command_has_its_own_result() {
    for (accept, check, limit, want) in [
        (
            &["$ exit 3", "$ echo later"][..],
            Some("true"),
            None,
            &["pass: project check: true", "fail: $ exit 3 (exit status: 3)", "not run: $ echo later (an earlier command did not pass)"][..],
        ),
        (
            &["$ sleep 30", "$ echo later"],
            None,
            Some("1"),
            &["not run: no project check (none is set)", "timed out: $ sleep 30 (check limit: 1 s)", "not run: $ echo later (an earlier command did not pass)"],
        ),
        // it is not collab's fault, nor a failure that the work must answer
        (&["$ kill -9 $$"], None, None, &["not run: no project check (none is set)", "killed: $ kill -9 $$ (signal 9)"]),
    ] {
        let f = Fixture::new();
        if let Some(check) = check {
            std::fs::write(f.paths.data.join("check"), check).unwrap();
        }
        if let Some(limit) = limit {
            std::fs::write(f.paths.data.join("check-timeout"), limit).unwrap();
        }
        let (mut ann, head) = ann(&f, accept);
        done(&mut ann);
        while f.result().about.step.as_deref() == Some("check.retry") {}
        assert_eq!(lines(&f.hub), want);
        let out = table(&f.hub, "SELECT DISTINCT sha, tree, delivery, runner FROM receipts");
        let tree = git(&f.paths.root, &["rev-parse", &format!("{head}^{{tree}}")]).unwrap();
        assert_eq!(out, format!("sha | tree | delivery | runner\n{head} | {tree} | 1 | collab"));
    }
}

#[test]
fn a_check_that_collab_cannot_start_is_its_own_error_not_a_failure() {
    let f = Fixture::new();
    let (mut ann, _) = ann(&f, &["$ true", "$ echo later"]);
    // no folder can be made where the check's worktree goes
    std::fs::write(f.paths.data.join("checks"), "a file").unwrap();
    done(&mut ann);
    let post = f.result();
    assert!(post.body.contains("which is collab's, not the change's"), "{}", post.body);
    let rows = f.hub.read(|s| s.receipt(1)).unwrap();
    assert_eq!(rows.iter().map(|r| r.result).collect::<Vec<_>>(), [ReceiptResult::NotRun, ReceiptResult::CollabError, ReceiptResult::CollabError]);
    assert!(rows[1].reason.as_deref().unwrap().starts_with("git worktree add failed"), "{rows:?}");
}

#[test]
fn a_stop_before_and_during_a_check_ends_each_row() {
    let f = Fixture::new();
    // task 9's check holds the queue
    let head = f.commit();
    f.prepare(9, "bob");
    f.queue(9, "bob", &head, "touch started; sleep 60");
    f.started(9, &head);
    let (mut ann, head) = ann(&f, &["$ touch started; sleep 60", "$ echo later"]);
    done(&mut ann);
    let open = ["not run: no project check (none is set)", "waiting: $ touch started; sleep 60", "waiting: $ echo later"];
    assert_eq!(lines(&f.hub), open);
    f.hub.stop_checks(&["ann".into()]);
    assert!(f.result().body.contains("stopped"));
    assert_eq!(lines(&f.hub), [open[0], "not run: $ touch started; sleep 60 (/stop)", "not run: $ echo later (/stop)"]);

    f.hub.stop_checks(&["bob".into()]);
    assert!(f.result().body.contains("task 9"));
    done(&mut ann);
    f.started(1, &head);
    assert_eq!(lines(&f.hub), [open[0], "running: $ touch started; sleep 60", "waiting: $ echo later"]);
    f.hub.stop_checks(&["ann".into()]);
    assert!(f.result().body.contains("stopped"));
    assert_eq!(lines(&f.hub), [open[0], "stopped: $ touch started; sleep 60 (/stop)", "not run: $ echo later (/stop)"]);
}

#[test]
fn a_newer_delivery_ends_the_rows_of_the_one_it_replaces() {
    let f = Fixture::new();
    let (mut ann, head) = ann(&f, &["$ test -f next || { touch started; sleep 60; }", "$ echo later"]);
    done(&mut ann);
    f.started(1, &head);
    std::fs::write(f.paths.root.join("next"), "").unwrap();
    git(&f.paths.root, &["add", "next"]).unwrap();
    let head = f.commit();
    git(&f.paths.root, &["branch", "-f", "collab/ann", &head]).unwrap();
    done(&mut ann);
    assert_eq!(f.result().about.step.as_deref(), Some("check.pass"));
    let out = table(&f.hub, "SELECT delivery, result, reason FROM receipts WHERE kind = 'command' ORDER BY id");
    let why = "a newer delivery replaced this one";
    assert_eq!(out, format!("delivery | result | reason\n1 | stopped | {why}\n1 | not run | {why}\n2 | pass | NULL\n2 | pass | NULL"));
}

#[test]
fn a_check_that_runs_again_after_a_restart_writes_each_row_once() {
    let f = Fixture::new();
    let (mut ann, head) = ann(&f, &["$ echo first", "$ test -e go || { touch started; sleep 60; }"]);
    done(&mut ann);
    f.started(1, &head);
    drop(ann);
    // collab's own stop: its rows stay as they were, and the next start
    // puts them back before it runs them
    f.hub.stop_work();
    f.hub.drain_work();
    let none = "not run: no project check (none is set)";
    assert_eq!(lines(&f.hub), [none, "pass: $ echo first", "running: $ test -e go || { touch started; sleep 60; }"]);
    // a check that no start runs again: its task was dropped meanwhile
    let lost = "INSERT INTO receipts (task, delivery, kind, what, result, runner, place) VALUES (7, 1, 'command', 'x', $1, 'collab', 'commit')";
    let db = Database::open(&f.paths.dsn).unwrap();
    db.execute(lost, ("running",)).unwrap();
    db.execute(lost, ("waiting",)).unwrap();
    db.execute("UPDATE tasks SET check_commands = REPLACE(check_commands, 'sleep 60', 'true') WHERE id = 1", ()).unwrap();
    let before = count(&f.hub);

    let (hub, posts) = restart_checks(&f);
    let post = posts.recv_timeout(Duration::from_secs(8)).unwrap();
    assert!(post.body.contains("2 commands passed in ") && post.body.contains("s; no project check"), "{}", post.body);
    assert_eq!(lines(&hub), [none, "pass: $ echo first", "pass: $ test -e go || { touch started; sleep 60; }"]);
    assert_eq!(count(&hub), before);
    let open = "SELECT result, reason FROM receipts WHERE task = 7 OR result IN ('waiting', 'running') ORDER BY id";
    assert_eq!(table(&hub, open), "result | reason\nstopped | collab restarted\nnot run | collab restarted");
}

/// A restart loses the diff that the reviewer's wake carries, not the
/// receipt: its first read has the last states, and only that read.
#[test]
fn a_reviewers_first_read_after_a_restart_has_the_receipt_once() {
    let f = Fixture::new();
    let read = |member: &mut Local| {
        let text = call(member, "read", serde_json::json!({}));
        member.kept(true);
        text
    };
    let mut bob = Local::join(f.hub.clone(), &f.paths, "bob").unwrap();
    read(&mut bob);
    let (mut ann, head) = ann(&f, &["$ test -e go || { touch started; sleep 60; }"]);
    done(&mut ann);
    f.started(1, &head);
    drop((ann, bob));
    f.hub.stop_work();
    f.hub.drain_work();
    let db = Database::open(&f.paths.dsn).unwrap();
    db.execute("UPDATE tasks SET check_commands = REPLACE(check_commands, 'sleep 60', 'true') WHERE id = 1", ()).unwrap();
    let receipt = |text: &str| text.split_once(&format!("\nReceipt of task 1 at {}:\n", &head[..7])).map(|(_, rows)| rows.to_owned());

    // the check that was cut runs again, then wakes the reviewer
    let (hub, posts) = restart_checks(&f);
    let post = posts.recv_timeout(Duration::from_secs(8)).unwrap();
    assert_eq!((post.about.step.as_deref(), post.about.whom.as_deref()), (Some("check.pass"), Some("bob")), "{}", post.body);

    // cut again before the reviewer reads: the check is over, its wake waits
    let (again, _posts) = restart_checks(&f);
    for hub in [hub, again] {
        let mut bob = Local::join(hub, &f.paths, "bob").unwrap();
        let rows = receipt(&call(&mut bob, "read", serde_json::json!({}))).expect("no receipt");
        assert!(rows.starts_with("- $ test -e go || { touch started; sleep 60; }\n  pass "), "{rows}");
        assert!(rows.contains("Other evidence:\n- not run: no project check (none is set)"), "{rows}");
        assert_eq!(rows.matches("test -e go").count(), 1, "{rows}");
        assert_eq!(receipt(&call(&mut bob, "read", serde_json::json!({}))), None);
    }
    // once the read is kept, no later start gives it again
    let (hub, _posts) = restart_checks(&f);
    let mut bob = Local::join(hub.clone(), &f.paths, "bob").unwrap();
    read(&mut bob);
    drop(bob);
    let (last, _posts) = restart_checks(&f);
    let mut bob = Local::join(last, &f.paths, "bob").unwrap();
    assert_eq!(receipt(&read(&mut bob)), None);
}

#[test]
fn a_second_review_wake_has_only_changes_and_a_new_reviewer_gets_all_criteria() {
    let f = Fixture::new();
    assert!(f.hub.review_data.set(f.paths.data.clone()).is_ok());
    let (mut ann, first) = ann(
        &f,
        &[
            "Keep the item order shown in the source report and do not replace any of the item names.",
            "Show an empty report without removing its heading or changing the height of its preview.",
            "$ true",
            "shot: Preview",
        ],
    );
    let mut bob = Local::join(f.hub.clone(), &f.paths, "bob").unwrap();
    call(&mut bob, "read", serde_json::json!({}));
    bob.kept(true);
    let dir = f.paths.data.join("worktrees/ann");
    std::fs::create_dir_all(&dir).unwrap();
    let mut png = png::Encoder::new(std::fs::File::create(dir.join("card.png")).unwrap(), 1600, 2).write_header().unwrap();
    png.write_image_data(&vec![0; 3200]).unwrap();
    png.finish().unwrap();
    call(&mut ann, "done", serde_json::json!({"id": 1, "note": "Fix the preview.", "shot": "card.png"}));
    assert_eq!(f.result().about.step.as_deref(), Some("check.pass"));
    let baseline = |sha: &str| {
        f.hub
            .read(|s| {
                let mut text = s.done_notice(1)?.unwrap().0;
                let _ = write!(text, "\nReceipt of task 1 at {}:\n", &sha[..7]);
                for row in s.receipt(1)? {
                    let row = row.line();
                    let _ = writeln!(text, "- {}: {}", row.head, row.what);
                }
                stoolap::Result::Ok(text)
            })
            .unwrap()
    };
    let first_base = baseline(&first);
    let first_read = call(&mut bob, "read", serde_json::json!({}));
    bob.kept(true);
    assert!(first_read.contains("- $ true\n  pass"), "{first_read}");
    assert!(first_read.contains("Keep the item order") && first_read.contains("Show an empty report"), "{first_read}");
    let preview = first_read.lines().find_map(|l| l.strip_prefix("  Preview: ")).expect("no preview");
    assert!(Path::new(preview).is_file(), "{first_read}");
    assert!(Path::new(&preview.replace(".preview.png", ".png")).is_file());
    call(&mut bob, "review", serde_json::json!({"id": 1, "approve": false, "note": "Keep the heading.", "findings": ["report.txt:1: keep the heading"]}));
    assert_eq!(f.result().about.step.as_deref(), Some("review.back"));
    // Keep the same four criteria, then replace one of them on the board.
    let revised = f
        .hub
        .read(|s| s.accept(1))
        .unwrap()
        .replace("Keep the item order shown in the source report and do not replace any of the item names.", "Keep the report order.");
    call(&mut ann, "task_accept", serde_json::json!({"id": 1, "accept": revised.lines().collect::<Vec<_>>()}));
    let root = &f.paths.root;
    std::fs::write(root.join("report.txt"), "heading\n").unwrap();
    git(root, &["add", "report.txt"]).unwrap();
    let second = f.commit();
    git(root, &["branch", "-f", "collab/ann", &second]).unwrap();
    call(&mut ann, "done", serde_json::json!({"id": 1, "note": "Fix the preview."}));
    assert_eq!(f.result().about.step.as_deref(), Some("check.pass"));
    let second_base = baseline(&second);
    let second_read = call(&mut bob, "read", serde_json::json!({}));
    bob.kept(true);
    assert!(
        second_read.contains("File: report.txt") && second_read.contains("- Keep the report order.") && second_read.contains("- Removed: Keep the item order"),
        "{second_read}"
    );
    assert!(!second_read.contains("Show an empty report") && !second_read.contains("- $ true\n  pass") && !second_read.contains("```diff"), "{second_read}");
    assert!(second_read.contains("Unchanged evidence: 2"), "{second_read}");
    let review_text = |text: &str| {
        let notice = text.lines().find_map(|l| l.split_once(" collab [done] ").map(|(_, body)| body)).unwrap();
        let original = text.lines().find(|l| l.starts_with("shot: ")).map_or(String::new(), |line| format!("\n{line}"));
        let (_, evidence) = text.split_once("\nReceipt of task 1").unwrap();
        format!("{notice}{original}\nReceipt of task 1{}", evidence.split_once("\nTasks:").unwrap().0)
    };
    let first_read = review_text(&first_read);
    let second_read = review_text(&second_read);
    assert!(second_read.len() < first_read.len(), "{first_read}\n{second_read}");
    for (scene, text) in [("first-before", first_base), ("first-after", first_read), ("second-before", second_base), ("second-after", second_read)] {
        println!("WAKE {scene} {text:?}");
    }

    let mut moss = Local::join(f.hub.clone(), &f.paths, "moss").unwrap();
    super::super::super::review::hand_over_reviews(&f.hub, "bob").unwrap();
    assert_eq!(f.hub.read(Session::unread_reviews).unwrap(), [(1, "moss".to_owned())]);
    let moss_read = call(&mut moss, "read", serde_json::json!({}));
    assert!(moss_read.contains("Show an empty report") && moss_read.contains("- $ true\n  pass"), "{moss_read}");
}

#[test]
fn a_rebased_review_points_to_range_diff_without_listing_mains_paths() {
    let f = Fixture::new();
    let root = &f.paths.root;
    let base = git(root, &["rev-parse", "HEAD"]).unwrap();
    std::fs::write(root.join("report.txt"), "draft\n").unwrap();
    git(root, &["add", "report.txt"]).unwrap();
    let (mut ann, first) = ann(&f, &["$ true"]);
    let mut bob = Local::join(f.hub.clone(), &f.paths, "bob").unwrap();
    done(&mut ann);
    assert_eq!(f.result().about.step.as_deref(), Some("check.pass"));
    call(&mut bob, "read", serde_json::json!({}));
    bob.kept(true);
    call(&mut bob, "review", serde_json::json!({"id": 1, "approve": false, "note": "Fix the report.", "findings": ["report.txt:1: replace the draft"]}));
    assert_eq!(f.result().about.step.as_deref(), Some("review.back"));

    git(root, &["reset", "--hard", &base]).unwrap();
    std::fs::write(root.join("aaa-unrelated.txt"), "main only\n").unwrap();
    git(root, &["add", "aaa-unrelated.txt"]).unwrap();
    let main = f.commit();
    git(root, &["switch", "--detach", &main]).unwrap();
    std::fs::write(root.join("report.txt"), "final\n").unwrap();
    git(root, &["add", "report.txt"]).unwrap();
    let second = f.commit();
    git(root, &["switch", "main"]).unwrap();
    git(root, &["branch", "-f", "collab/ann", &second]).unwrap();
    assert!(git(root, &["diff", "--name-only", &first, &second]).unwrap().contains("aaa-unrelated.txt"));
    done(&mut ann);
    assert_eq!(f.result().about.step.as_deref(), Some("check.pass"));
    let wake = call(&mut bob, "read", serde_json::json!({}));
    assert!(wake.contains("- Run `git range-diff ") && !wake.contains("aaa-unrelated.txt") && !wake.contains("```diff"), "{wake}");
}

/// The effect and the rows are written, the notice is not: collab was cut
/// there. The check runs again at the next start, on the same rows.
#[test]
fn a_cut_between_the_rows_and_the_notice_adds_no_row() {
    let f = Fixture::new();
    let (mut ann, _) = ann(&f, &["$ false", "$ echo later"]);
    super::super::super::tools::CUT_AFTER_DONE_WRITE.with(|cut| cut.set(true));
    let args = RawValue::from_string(r#"{"id":1,"note":"ready"}"#.into()).unwrap();
    assert!(ann.call("done", Some(&args), "1", &AtomicBool::new(false)).1);
    drop(ann);
    let rows = f.hub.read(|s| s.check_rows(1, 1)).unwrap();
    f.hub.read(|s| s.set_receipt(rows[0], ReceiptResult::Fail, Some("exit status: 1"), Some(5))).unwrap();
    f.hub.read(|s| s.close_receipt(1, 1, ReceiptResult::Stopped, ReceiptResult::NotRun, "an earlier command did not pass")).unwrap();
    let before = (count(&f.hub), lines(&f.hub));

    let (hub, posts) = restart_checks(&f);
    let post = posts.recv_timeout(Duration::from_secs(8)).unwrap();
    assert!(post.body.contains("its check failed"), "{}", post.body);
    assert_eq!((count(&hub), lines(&hub)), before);
}

#[test]
fn a_receipt_names_the_shot_and_the_measurements_of_its_commit() {
    let f = Fixture::new();
    let (mut ann, head) = ann(&f, &["shot: the done card, light and dark", "metric: q6 before and after"]);
    let tree = f.paths.data.join("worktrees/ann/shots");
    std::fs::create_dir_all(&tree).unwrap();
    std::fs::write(tree.join("card.png"), "png").unwrap();
    let metric = |ann: &mut Local, value: f64, name: &str, sha: Option<&str>| {
        call(ann, "metric", serde_json::json!({"task": 1, "name": name, "value": value, "unit": "ms", "sha": sha}));
    };
    let base = git(&f.paths.root, &["rev-parse", "HEAD~1"]).unwrap();
    metric(&mut ann, 12.5, "q6", Some(&base));
    metric(&mut ann, 9.0, "q6", None);
    metric(&mut ann, 7.25, "q6", None);
    metric(&mut ann, 40.0, "q9 cold", None);
    // another member's run of the same name
    f.hub.add_metric(1, "bob", "q6", 8.5, Some("ms"), Some(&head[..7]), None).unwrap();
    f.hub.add_metric(1, SYSTEM, "cost", 1.0, Some("$"), Some(&head[..7]), None).unwrap();
    call(&mut ann, "done", serde_json::json!({"id": 1, "note": "ready", "shot": "shots/card.png"}));
    let none = "not run: no project check (none is set)";
    // each run, not the last of its name
    let runs = ["given: metric q6 9 ms", "given: metric q6 7.25 ms", "given: metric q9 cold 40 ms", "given: metric q6 8.5 ms"];
    assert_eq!(lines(&f.hub), [&[none, "given: shot card.png"][..], &runs].concat());
    let rows = f.hub.read(|s| s.receipt(1)).unwrap();
    assert_eq!(rows[2..].iter().map(|r| r.runner.as_str()).collect::<Vec<_>>(), ["ann", "ann", "ann", "bob"]);
    assert_eq!(rows[1].runner, "ann");
    assert_eq!(rows[1].criterion.as_deref(), Some("shot: the done card, light and dark"));
    assert_eq!((rows[2].kind, rows[2].criterion.as_deref()), (ReceiptKind::Metric, Some("metric: q6 before and after")));

    // done again at a new commit with no new evidence: the rows say so
    let mut out = String::new();
    assert!(review(&f.hub, &f.paths.root, &f.paths.data, "person", 1, false, "again", &["lexer.rs:1"], &[], &[], None, &mut out).unwrap(), "{out}");
    let head = f.commit();
    git(&f.paths.root, &["branch", "-f", "collab/ann", &head]).unwrap();
    done(&mut ann);
    assert_eq!(lines(&f.hub), [none, "given: shot card.png (from an earlier done)", "given: metric (measured before this delivery)"]);
}

/// A task that is reopened starts its deliveries again, its receipts do
/// not: the numbers go on, so its newest receipt is the newest one.
#[test]
fn a_reopened_task_goes_on_with_its_receipts_numbers() {
    let f = Fixture::new();
    let (mut ann, _) = ann(&f, &[]);
    done(&mut ann);
    f.hub.read(|s| s.post_task_close_or_reopen(true, "again", 90, "reopened", &About::of("person", Some(1), Some("drop.reopen")))).unwrap();
    call(&mut ann, "claim", serde_json::json!({"id": 1}));
    call(&mut ann, "done", serde_json::json!({"id": 1, "note": "looked", "no_commit": true}));
    assert_eq!(lines(&f.hub), ["not run: no project check (the task made no commit)"]);
    let out = table(&f.hub, "SELECT delivery, reason FROM receipts ORDER BY id");
    assert_eq!(out, "delivery | reason\n1 | none is set\n2 | the task made no commit");
}

/// Collab's rebase of an approved change is a delivery with no `done`: its
/// own check rows, and what was given with the approved one.
#[test]
fn a_rebase_keeps_what_was_given_and_checks_again() {
    let f = Fixture::new();
    let (ann, head) = ann(&f, &["$ true"]);
    drop(ann);
    f.hub
        .write(|s| {
            let given = Receipt::given(ReceiptKind::Shot, "card.png".into(), None, "ann", None);
            let check = Receipt::waiting(ReceiptKind::Command, "true", Some("$ true".into()));
            let (sha, tree) = (Some(head.as_str()), None);
            s.arm_check(1, &head, "[]", false, &store::ReceiptRows { sha, tree, rows: &[check.clone(), given] })?;
            s.arm_check(1, &head, "[]", true, &store::ReceiptRows { sha, tree, rows: &[check] })
        })
        .unwrap();
    assert_eq!(lines(&f.hub), ["waiting: $ true", "given: shot card.png (given before the rebase)"]);
}
