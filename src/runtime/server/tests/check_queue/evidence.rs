//! What `done` asks for by the person's file `evidence` and the paths that
//! the delivery changes, and what its receipt says of it.

use super::receipts::{call, lines, table};
use super::verify::{Bed, STOP_TIME};
use super::*;

const NONE: &str = "not run: no project check (none is set)";
const HEAD: &str = "task 1 changes paths that need evidence by the person's rules:";

/// ann's task 1 with these rules and a commit that adds each of `files`.
fn bed(rules: &str, accept: &[&str], files: &[&str]) -> Bed {
    let bed = Bed::new(accept);
    std::fs::write(bed.f.paths.data.join("evidence"), rules).unwrap();
    for file in files {
        std::fs::create_dir_all(bed.tree.join(file).parent().unwrap()).unwrap();
        bed.commit(file);
    }
    bed
}

fn done(bed: &mut Bed, note: &str) -> String {
    let args = RawValue::from_string(serde_json::json!({"id": 1, "note": note}).to_string()).unwrap();
    bed.ann.call("done", Some(&args), "1", &AtomicBool::new(false)).0
}

/// `done` is accepted: its receipt without the project check's row.
fn accepted(bed: &mut Bed, note: &str) -> Vec<String> {
    let text = done(bed, note);
    assert!(text.starts_with("finished task 1"), "{text}");
    let rows = lines(&bed.f.hub);
    assert_eq!(rows[0], NONE);
    rows[1..].to_vec()
}

fn status(bed: &Bed) -> String {
    bed.f.status(1)
}

#[test]
fn a_changed_path_without_its_shot_sends_done_back_at_once() {
    let mut bed = bed("web/**: shot\n", &["$ true"], &["web/page/list.css"]);
    std::fs::write(bed.tree.join("card.png"), "png").unwrap();
    let text = done(&mut bed, "ready");
    assert!(text.starts_with(&format!("{HEAD}\n- web/**: shot. Call done again with shot, a png in your worktree.\nIf one is not needed, ")), "{text}");
    // no review round, no check and no copy
    assert_eq!(status(&bed), "claimed");
    assert_eq!(table(&bed.f.hub, "SELECT COUNT(*) AS n FROM receipts"), "n\n0");
    assert_eq!(table(&bed.f.hub, "SELECT step FROM messages WHERE kind = 'refused'"), "step\ndone.refused");

    let args = serde_json::json!({"id": 1, "note": "ready", "shot": "card.png"});
    call(&mut bed.ann, "done", args);
    assert_eq!(status(&bed), "review");
    let rows = bed.f.hub.read(|s| s.receipt(1)).unwrap();
    let shot = rows.iter().find(|r| r.kind == store::ReceiptKind::Shot).unwrap();
    assert_eq!((shot.what.as_str(), shot.criterion.as_deref()), ("card.png", Some("web/**: shot")));
    assert_eq!(bed.check().as_deref(), Some("check.pass"));
}

#[test]
fn done_is_as_before_with_no_rule_or_no_path_of_one() {
    for (rules, files) in [(None, &["web/a.css"][..]), (Some("\n# web/**: shot\n"), &["web/a.css"]), (Some("web/**: shot\n*.md: metric\n"), &["docs/web/a.md"])]
    {
        let mut bed = bed(rules.unwrap_or_default(), &[], files);
        if rules.is_none() {
            std::fs::remove_file(bed.f.paths.data.join("evidence")).unwrap();
        }
        assert_eq!(accepted(&mut bed, "ready"), [""; 0], "{rules:?}");
        assert_eq!(status(&bed), "review");
    }
}

#[test]
fn a_file_that_leaves_the_glob_is_a_change_in_it() {
    let mut bed = bed("web/**: metric\n", &[], &["web/a.css"]);
    // a on main, moved out on the branch
    git(&bed.f.paths.root, &["merge", "-q", "--ff-only", "collab/ann"]).unwrap();
    git(&bed.tree, &["mv", "web/a.css", "a.css"]).unwrap();
    bed.commit("b.css");
    assert!(done(&mut bed, "ready").contains("- web/**: metric. Record it with metric on task 1."));
    call(&mut bed.ann, "metric", serde_json::json!({"task": 1, "name": "size", "value": 3.0}));
    assert_eq!(accepted(&mut bed, "ready"), ["given: metric size 3"]);
}

#[test]
fn a_rule_command_needs_a_pass_each_time_at_the_delivered_commit() {
    let mut bed = bed("web/**: $ sh  web/check.sh\n", &[], &["web/a.css"]);
    let missing = "- web/**: $ sh  web/check.sh. Run `collab verify -- sh  web/check.sh` at this commit.";
    assert!(done(&mut bed, "ready").contains(missing));
    // the member's words are the rule's, whatever the spaces
    let run = |bed: &Bed, exit| {
        let mut run = bed.ask_with(serde_json::json!({"member": "ann", "task": null, "argv": ["sh", "web/check.sh"], "dir": bed.tree}));
        run.allowed();
        run.end(exit)
    };
    run(&bed, 1);
    run(&bed, 0);
    assert!(done(&mut bed, "ready").contains(missing), "a pass after a failure can be chance");
    bed.commit("web/b.css");
    run(&bed, 0);
    bed.commit("web/c.css");
    assert!(done(&mut bed, "ready").contains(missing), "a pass of an old commit");
    run(&bed, 0);
    assert_eq!(accepted(&mut bed, "ready"), ["pass: $ sh  web/check.sh (member's worktree)"]);
    let rows = bed.f.hub.read(|s| s.receipt(1)).unwrap();
    assert_eq!(rows[1].criterion.as_deref(), Some("web/**: $ sh  web/check.sh"));
}

#[test]
fn a_rule_command_that_is_an_accept_line_runs_in_the_check() {
    let mut bed = bed("web/**: $ true\n", &["$ true"], &["web/a.css"]);
    assert!(done(&mut bed, "ready").starts_with("finished task 1"));
    assert_eq!(bed.check().as_deref(), Some("check.pass"));
    assert_eq!(lines(&bed.f.hub), [NONE, "pass: $ true"]);
}

#[test]
fn one_run_meets_each_line_that_writes_the_same_command() {
    // the run is stored as the first line has it, or as the member wrote it
    let two = "web/**: $ sh  web/check.sh\nweb/*.css: $ sh 'web/check.sh'\n";
    for (rules, accept) in [("web/**: $ sh  web/check.sh\n", &["$ sh web/check.sh"][..]), (two, &[]), (two, &["$ sh -c 'sh web/check.sh'"])] {
        let mut bed = bed(rules, accept, &["web/a.css"]);
        bed.ran("sh web/check.sh", 0);
        let rows = accepted(&mut bed, "ready");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(rows[0].starts_with("pass: $ ") && rows[0].ends_with("(member's worktree)"), "{rows:?}");
        assert!(!bed.f.hub.checking(1), "the check has no line left: {accept:?}");
    }
}

#[test]
fn a_failed_run_counts_for_each_way_to_write_its_command() {
    let mut bed = bed("web/**: $ sh  web/check.sh\n", &[], &["web/a.css"]);
    // stored as the member wrote it, before the rule was there
    let rules = bed.f.paths.data.join("evidence");
    std::fs::remove_file(&rules).unwrap();
    bed.ran("sh web/check.sh", 1);
    std::fs::write(&rules, "web/**: $ sh  web/check.sh\nweb/*.css: $ sh 'web/check.sh'\n").unwrap();
    bed.ran("sh web/check.sh", 0);
    let text = done(&mut bed, "ready");
    assert!(text.starts_with(HEAD), "{text}");
    assert_eq!(
        text.lines().filter(|l| l.starts_with("- ")).collect::<Vec<_>>(),
        ["- web/**, web/*.css: $ sh  web/check.sh. Run `collab verify -- sh  web/check.sh` at this commit."]
    );
    // with an accept line for it, the check runs it, not the old passes
    let db = Database::open(&bed.f.paths.dsn).unwrap();
    db.execute("UPDATE tasks SET accept = '$ sh web/check.sh' WHERE id = 1", ()).unwrap();
    assert!(done(&mut bed, "ready").starts_with("finished task 1"));
    assert_eq!(bed.check().as_deref(), Some("review.back"));
}

#[test]
fn a_run_that_starts_while_done_reads_the_rules_sends_it_back() {
    let mut bed = bed("web/**: $ true\n", &[], &["web/a.css"]);
    bed.ran("true", 0);
    let sha = git(&bed.tree, &["rev-parse", "HEAD"]).unwrap();
    let hub = bed.f.hub.clone();
    let start = move || {
        let run = store::Receipt::started("true".into(), "ann", None);
        hub.write(|s| s.start_run(1, &sha, None, &run)).unwrap();
    };
    super::super::super::tools::AFTER_CHECK_CHOICE.with(|f| *f.borrow_mut() = Some(Box::new(start)));
    let text = done(&mut bed, "ready");
    super::super::super::tools::AFTER_CHECK_CHOICE.with(|f| *f.borrow_mut() = None);
    assert!(text.contains("A new `collab verify` of `$ true` started during `done`."), "{text}");
    assert_eq!(status(&bed), "claimed");
}

#[test]
fn a_stop_while_done_reads_the_changed_paths_leaves_the_task_claimed() {
    let mut bed = bed("web/**: shot\nweb/*.css: metric\n", &["$ true"], &["web/a.css"]);
    // git waits in its diff for the end of this pipe; only the main checkout
    // has it, where the rules' paths are read
    let order = bed.f.paths.data.join("order");
    assert!(std::process::Command::new("mkfifo").arg(&order).status().unwrap().success());
    git(&bed.f.paths.root, &["config", "extensions.worktreeConfig", "true"]).unwrap();
    git(&bed.f.paths.root, &["config", "--worktree", "diff.orderFile", order.to_str().unwrap()]).unwrap();
    let args = RawValue::from_string(serde_json::json!({"id": 1, "note": "ready"}).to_string()).unwrap();
    let stop = AtomicBool::new(false);
    let (text, took) = thread::scope(|s| {
        let done = s.spawn(|| (bed.ann.call("done", Some(&args), "1", &stop).0, Instant::now()));
        // opens once git reads it
        let pipe = std::fs::OpenOptions::new().write(true).open(&order).unwrap();
        let stopped = Instant::now();
        stop.store(true, Ordering::Release);
        let (text, ended) = done.join().unwrap();
        drop(pipe);
        (text, ended.saturating_duration_since(stopped))
    });
    assert_eq!(text, "Done was stopped before it was accepted. Call done again.");
    assert!(took < STOP_TIME, "{took:?}");
    assert_eq!(status(&bed), "claimed");
    assert!(!bed.f.hub.checking(1));
    assert_eq!(table(&bed.f.hub, "SELECT COUNT(*) AS n FROM receipts"), "n\n0");
    assert_eq!(table(&bed.f.hub, "SELECT COUNT(*) AS n FROM messages WHERE kind IN ('done', 'refused')"), "n\n0");
}

#[test]
fn the_owner_can_say_that_an_item_is_not_needed() {
    let mut bed = bed("web/**: shot\ndocs/**: shot\nweb/**: $ make web\n", &[], &["web/a.css", "docs/a.md"]);
    let text = done(&mut bed, "Fixed a comment.\nnot needed: shot: only a comment changed");
    // one line for one item, and nothing for the one that has its reason
    assert_eq!(text.lines().filter(|l| l.starts_with("- ")).count(), 1, "{text}");
    assert!(text.contains("- web/**: $ make web. Run"), "{text}");
    let note = "Fixed a comment.\nnot needed: shot: only a comment changed\nnot needed: $ make web: it builds no comment";
    assert_eq!(
        accepted(&mut bed, note),
        ["not needed: shot (only a comment changed; rule web/**, docs/**)", "not needed: $ make web (it builds no comment; rule web/**)"]
    );
    let out = table(&bed.f.hub, "SELECT kind, result, reason, criterion, runner FROM receipts WHERE result = 'not needed' ORDER BY id LIMIT 1");
    assert_eq!(out, "kind | result | reason | criterion | runner\nshot | not needed | only a comment changed | web/**, docs/**: shot | ann");
}

#[test]
fn a_reason_does_not_remove_a_line_of_the_accept() {
    let mut bed = bed("web/**: shot\n", &["shot: the list"], &["web/a.css"]);
    let text = done(&mut bed, "not needed: shot: only a comment changed");
    assert!(text.starts_with("task 1's accept asks for a shot"), "{text}");
    assert!(!text.contains("collab verify") && !text.contains(HEAD), "{text}");
}

#[test]
fn a_line_that_collab_cannot_use_is_a_row_and_stops_no_delivery() {
    let mut bed = bed("web/**: picture\nweb/**: shot\n/no/such/**: shot\n", &[], &["web/a.css"]);
    let text = done(&mut bed, "ready");
    assert!(text.contains("- web/**: shot. ") && !text.contains("picture"), "{text}");
    let bad = "not run: evidence rule (evidence line 1: write GLOB: shot, GLOB: metric or GLOB: $ COMMAND)";
    let rows = accepted(&mut bed, "not needed: shot: only a comment changed");
    assert_eq!(rows[0], bad);
    assert!(rows.contains(&"not needed: shot (only a comment changed; rule web/**)".to_owned()), "{rows:?}");

    let data = bed.f.paths.data.join("evidence");
    std::fs::remove_file(&data).unwrap();
    std::fs::create_dir(&data).unwrap();
    bed.commit("web/b.css");
    assert_eq!(accepted(&mut bed, "again"), ["not run: evidence rule (cannot read evidence: evidence is not a regular file)"]);
}

#[test]
fn a_quick_task_needs_only_the_commands() {
    let mut bed = bed("web/**: shot\nweb/**: metric\nweb/**: $ make web\n", &[], &["web/a.css"]);
    let db = Database::open(&bed.f.paths.dsn).unwrap();
    db.execute("UPDATE tasks SET quick = true WHERE id = 1", ()).unwrap();
    let text = done(&mut bed, "ready");
    let asked: Vec<&str> = text.lines().filter(|l| l.starts_with("- ")).collect();
    assert_eq!(asked, ["- web/**: $ make web. Run `collab verify -- make web` at this commit."]);
}

#[test]
fn a_done_with_no_commit_reads_no_rule() {
    let mut bed = bed("**: shot\nbad\n", &[], &["web/a.css"]);
    let text = call(&mut bed.ann, "done", serde_json::json!({"id": 1, "note": "looked", "no_commit": true}));
    assert!(text.starts_with("finished task 1"), "{text}");
    assert_eq!(lines(&bed.f.hub), ["not run: no project check (the task made no commit)"]);
}
