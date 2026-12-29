//! What collab keeps of a member's `collab verify`, and what `done` makes of
//! it. The tests speak for the command: `cli::verify` has its own.

use super::receipts::{call, lines, table};
use super::*;
use crate::runtime::server::verify::{self, Answer, Said, write_line};

/// The most that a look at the changed paths goes on after a stop.
pub(super) const STOP_TIME: Duration = Duration::from_secs(2);

/// ann works on task 1, with this accept, in her own worktree.
pub(super) struct Bed {
    /// Before the fixture: it closes the database when nobody else holds it.
    pub ann: Local,
    pub f: Fixture,
    pub tree: PathBuf,
}

impl Bed {
    pub fn new(accept: &[&str]) -> Self {
        let f = Fixture::new();
        let tree = f.paths.data.join("worktrees/ann");
        git(&f.paths.root, &["worktree", "add", "-qb", "collab/ann", tree.to_str().unwrap()]).unwrap();
        let mut ann = Local::join(f.hub.clone(), &f.paths, "ann").unwrap();
        call(&mut ann, "task", serde_json::json!({"title": "lexer", "claim": true, "accept": accept}));
        let bed = Self { f, tree, ann };
        bed.commit("lexer");
        bed
    }

    pub fn commit(&self, file: &str) -> String {
        std::fs::write(self.tree.join(file), file).unwrap();
        git(&self.tree, &["add", "-A"]).unwrap();
        git(&self.tree, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "--no-gpg-sign", "-qm", file]).unwrap();
        git(&self.tree, &["rev-parse", "HEAD"]).unwrap()
    }

    fn done(&mut self) {
        call(&mut self.ann, "done", serde_json::json!({"id": 1, "note": "ready"}));
    }

    /// Asks to run `line` as a script of sh.
    fn ask(&self, line: &str) -> Asked {
        self.ask_with(serde_json::json!({"member": "ann", "task": null, "argv": ["sh", "-c", line], "dir": self.tree}))
    }

    pub fn ask_with(&self, request: serde_json::Value) -> Asked {
        let (stream, server) = Stream::pair().unwrap();
        let db = Database::open(&self.f.paths.dsn).unwrap();
        let group = door::Group { hub: self.f.hub.clone(), db, root: self.f.paths.root.clone().into(), data: self.f.paths.data.clone().into() };
        let server = thread::spawn(move || {
            let reader = BufReader::new(ipc::clone(&server).unwrap());
            verify::serve(&group, request.to_string().as_bytes(), reader, &server).unwrap();
        });
        Asked { reader: BufReader::new(ipc::clone(&stream).unwrap()), stream, server }
    }

    /// Runs `line`, which ends as `exit`. What collab says of it.
    pub fn ran(&self, line: &str, exit: i32) -> String {
        let mut run = self.ask(line);
        run.allowed();
        run.end(exit)
    }

    /// Makes git wait in each look at the worktree. The file that is there
    /// once one waits, and the file that ends the wait.
    fn slow_git(&self) -> (PathBuf, PathBuf) {
        let hook = self.f.paths.data.join("wait");
        let (asked, go) = (self.f.paths.data.join("asked"), self.f.paths.data.join("go"));
        std::fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\nwhile ! test -e '{}'; do sleep 0.01; done\nexit 1\n", asked.display(), go.display())).unwrap();
        std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        git(&self.tree, &["config", "core.fsmonitor", hook.to_str().unwrap()]).unwrap();
        (asked, go)
    }

    /// The rows of the member's own runs.
    fn runs(&self) -> String {
        table(&self.f.hub, "SELECT result, reason FROM receipts WHERE delivery = 0 ORDER BY id").replacen("result | reason", "", 1).trim_start().to_owned()
    }

    /// The step and the reviewer of the notice that ends the next check.
    pub fn check(&self) -> Option<String> {
        self.f.result().about.step
    }
}

pub(super) struct Asked {
    stream: Stream,
    reader: BufReader<Stream>,
    server: thread::JoinHandle<()>,
}

impl Asked {
    fn answer(&mut self) -> Answer {
        let mut line = String::new();
        self.reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    pub fn allowed(&mut self) -> PathBuf {
        match self.answer() {
            Answer::Run { log } => log,
            Answer::Refused { why } => panic!("{why}"),
            _ => panic!("no answer to the request"),
        }
    }

    fn refused(mut self) -> String {
        let Answer::Refused { why } = self.answer() else { panic!("it runs") };
        self.server.join().unwrap();
        why
    }

    pub fn end(mut self, exit: i32) -> String {
        write_line(&mut self.stream, &Said::Ended { exit: Some(exit), signal: None, ms: 12_000 }).unwrap();
        let text = loop {
            match self.answer() {
                Answer::Saved { text } => break text,
                Answer::Stop => {}
                _ => panic!("no result"),
            }
        };
        self.server.join().unwrap();
        text
    }

    /// The command's `collab verify` is gone.
    fn lost(self) {
        drop((self.stream, self.reader));
        self.server.join().unwrap();
    }
}

const NO_CHECK: &str = "not run: no project check (none is set)";

#[test]
fn a_line_that_passed_at_the_commit_does_not_run_again_at_done() {
    let mut bed = Bed::new(&["$ touch ran && false", "keeps spaces"]);
    let said = bed.ran("touch ran && false", 0);
    let head = git(&bed.tree, &["rev-parse", "HEAD"]).unwrap();
    assert_eq!(said, format!("Saved for task 1 at {}: pass 12s. `done` does not run this $ line again at this commit.", &head[..7]));
    let tree = git(&bed.tree, &["rev-parse", "HEAD^{tree}"]).unwrap();
    let row = table(&bed.f.hub, "SELECT sha, tree, runner, place, ms FROM receipts");
    assert_eq!(row, format!("sha | tree | runner | place | ms\n{head} | {tree} | ann | worktree | 12000"));
    // no command is left: its reviewer is woken at once
    bed.done();
    assert_eq!(lines(&bed.f.hub), [NO_CHECK, "pass: $ touch ran && false (member's worktree)"]);
    assert!(!bed.f.hub.checking(1));
    assert_eq!(table(&bed.f.hub, "SELECT step, whom FROM messages WHERE kind = 'done'"), "step | whom\ndone.review | person");
    let detail = bed.f.hub.read(|s| s.panel_task_detail(1, crate::rules::command_words)).unwrap().unwrap();
    assert_eq!(detail.passed_commands, ["$ touch ran && false"]);
}

#[test]
fn the_project_check_and_a_reviewer_s_line_always_run_at_the_commit() {
    let mut bed = Bed::new(&["$ echo mine"]);
    std::fs::write(bed.f.paths.data.join("check"), "echo project").unwrap();
    bed.f.hub.write(|s| s.add_accept(1, "$ echo repro")).unwrap();
    assert!(bed.ran("echo mine", 0).ends_with("again at this commit."));
    assert!(bed.ran("echo repro", 0).ends_with(": pass 12s."));
    assert!(bed.ran("echo project", 0).ends_with(": pass 12s."));
    bed.done();
    assert_eq!(bed.check().as_deref(), Some("check.pass"));
    let here = "(member's worktree)";
    let rows = [
        "pass: project check: echo project".to_owned(),
        "pass: $ echo repro".into(),
        format!("pass: $ echo mine {here}"),
        format!("pass: $ echo repro {here}"),
        format!("pass: $ echo project {here}"),
    ];
    assert_eq!(lines(&bed.f.hub), rows);
}

#[test]
fn only_a_pass_each_time_at_the_commit_takes_a_line_off_the_check() {
    for (end, want) in [
        ("fail", "fail: $ echo x (exit status: 1; member's worktree)"),
        ("changed", "changed: $ echo x (tree changed: 1 path; exit status: 0; member's worktree)"),
        ("moved", "old changed: $ echo x (HEAD moved; exit status: 0; member's worktree; old commit "),
        ("killed", "killed: $ echo x (signal 9; member's worktree)"),
        ("lost", "unknown: $ echo x (its `collab verify` ended first; member's worktree)"),
        ("stopped", "stopped: $ echo x (/stop; member's worktree)"),
        ("timed out", "timed out: $ echo x (member's worktree)"),
    ] {
        let mut bed = Bed::new(&["$ echo x"]);
        // one pass does not hide the other run
        if end != "moved" {
            bed.ran("echo x", 0);
        }
        let mut run = bed.ask("echo x");
        run.allowed();
        match end {
            "fail" => _ = run.end(1),
            "changed" => {
                std::fs::write(bed.tree.join("new"), "").unwrap();
                assert!(run.end(0).contains("This result does not count."));
                std::fs::remove_file(bed.tree.join("new")).unwrap();
            }
            "moved" => {
                bed.commit("next");
                run.end(0);
            }
            "killed" => {
                write_line(&mut run.stream, &Said::Ended { exit: None, signal: Some(9), ms: 5 }).unwrap();
                assert!(matches!(run.answer(), Answer::Saved { .. }));
                run.server.join().unwrap();
            }
            "lost" => run.lost(),
            "stopped" => {
                bed.f.hub.stop_checks(&["ann".into()]);
                run.end(0);
            }
            _ => {
                run.end(0);
                // no limit of collab's ends such a run today
                Database::open(&bed.f.paths.dsn).unwrap().execute("UPDATE receipts SET result = 'timed out' WHERE id = 2", ()).unwrap();
            }
        }
        bed.done();
        assert_eq!(bed.check().as_deref(), Some("check.pass"), "{end}");
        let rows = lines(&bed.f.hub);
        assert_eq!(rows[..2], [NO_CHECK, "pass: $ echo x"], "{end}");
        assert!(rows.last().unwrap().starts_with(want), "{end}: {rows:?}");
        assert_eq!(rows.len(), if end == "moved" { 3 } else { 4 }, "{end}: {rows:?}");
    }
}

#[test]
fn a_new_commit_runs_the_line_again_and_shows_the_newest_old_run() {
    let mut bed = Bed::new(&["$ echo x", "$ echo y"]);
    bed.ran("echo x", 1);
    bed.ran("echo x", 0);
    bed.ran("echo y", 0);
    let old = git(&bed.tree, &["rev-parse", "--short=7", "HEAD"]).unwrap();
    bed.commit("fix");
    bed.ran("echo y", 0);
    bed.done();
    assert_eq!(bed.check().as_deref(), Some("check.pass"));
    let want = [
        NO_CHECK.to_owned(),
        "pass: $ echo x".into(),
        format!("old pass: $ echo x (member's worktree; old commit {old})"),
        "pass: $ echo y (member's worktree)".into(),
    ];
    assert_eq!(lines(&bed.f.hub), want);
    let detail = bed.f.hub.read(|s| s.panel_task_detail(1, crate::rules::command_words)).unwrap().unwrap();
    assert_eq!(detail.passed_commands, ["$ echo y", "$ echo x"]);
}

#[test]
fn a_run_that_goes_on_at_done_is_not_in_the_receipt_and_its_line_runs() {
    let mut bed = Bed::new(&["$ echo x"]);
    bed.ran("echo x", 0);
    let mut run = bed.ask("echo x");
    run.allowed();
    bed.done();
    assert_eq!(bed.check().as_deref(), Some("check.pass"));
    let want = [NO_CHECK, "pass: $ echo x", "pass: $ echo x (member's worktree)"];
    assert_eq!(lines(&bed.f.hub), want);
    run.end(1);
    assert_eq!(bed.runs(), "pass | NULL\nfail | exit status: 1");
    assert_eq!(lines(&bed.f.hub), want);
}

#[test]
fn a_run_that_a_restart_cut_is_unknown_and_collab_does_not_repeat_it() {
    let bed = Bed::new(&["$ echo x"]);
    let mut run = bed.ask("echo x");
    run.allowed();
    assert_eq!(bed.runs(), "running | NULL");
    // the old collab closes: it leaves the row as it is
    bed.f.hub.stop();
    run.lost();
    assert_eq!(bed.runs(), "running | NULL");
    let (hub, _posts) = restart_checks(&bed.f);
    let rows = "SELECT delivery, result, reason FROM receipts";
    assert_eq!(table(&hub, rows), "delivery | result | reason\n0 | unknown | collab restarted");
    assert!(!hub.checking(1));
    assert_eq!(lines(&hub), Vec::<String>::new());
}

#[test]
fn a_command_that_cannot_start_did_not_run() {
    let bed = Bed::new(&[]);
    let mut run = bed.ask("echo x");
    run.allowed();
    write_line(&mut run.stream, &Said::Failed { why: "no such file".into() }).unwrap();
    assert!(matches!(run.answer(), Answer::Saved { text } if text.ends_with(": not run (it could not start: no such file).")));
    run.server.join().unwrap();
    assert_eq!(bed.runs(), "not run | it could not start: no such file");
}

#[test]
fn a_stop_before_the_start_keeps_the_command_from_running() {
    let bed = Bed::new(&[]);
    let (asked, go) = bed.slow_git();
    let run = bed.ask("echo x");
    wait_until(|| asked.exists());
    bed.f.hub.stop_checks(&["bob".into()]);
    let stopped = Instant::now();
    bed.f.hub.stop_checks(&["ann".into()]);
    assert_eq!(run.refused(), "The person stopped it with /stop before the command started.");
    assert!(stopped.elapsed() < STOP_TIME, "{:?}", stopped.elapsed());
    std::fs::write(go, "").unwrap();
    assert_eq!(bed.runs(), "not run | /stop");
}

#[test]
fn a_group_stop_in_the_look_before_a_run_ends_it_with_no_row() {
    let bed = Bed::new(&[]);
    let (asked, go) = bed.slow_git();
    let run = bed.ask("echo x");
    wait_until(|| asked.exists());
    let stopped = Instant::now();
    bed.f.hub.stop_work();
    assert_eq!(run.refused(), "Git could not read your worktree. Run the command again.");
    assert!(stopped.elapsed() < STOP_TIME, "{:?}", stopped.elapsed());
    std::fs::write(go, "").unwrap();
    assert_eq!(bed.runs(), "");
}

#[test]
fn a_group_stop_in_the_look_after_a_run_ends_it_and_keeps_no_pass() {
    let bed = Bed::new(&["$ echo x"]);
    let mut run = bed.ask("echo x");
    run.allowed();
    let (asked, go) = bed.slow_git();
    let hub = bed.f.hub.clone();
    let stop = thread::spawn(move || {
        wait_until(|| asked.exists());
        hub.stop_work();
        Instant::now()
    });
    let said = run.end(0);
    let ended = Instant::now();
    assert!(said.ends_with(": unknown 12s (collab could not read the worktree after it; exit status: 0)."), "{said}");
    let took = ended.saturating_duration_since(stop.join().unwrap());
    assert!(took < STOP_TIME, "{took:?}");
    std::fs::write(go, "").unwrap();
    assert_eq!(bed.runs(), "unknown | collab could not read the worktree after it; exit status: 0");
}

#[test]
fn a_stop_tells_the_command_that_runs_and_says_so_when_it_is_lost() {
    let bed = Bed::new(&[]);
    for lost in [false, true] {
        let mut run = bed.ask("echo x");
        run.allowed();
        bed.f.hub.stop_checks(&["bob".into()]);
        bed.f.hub.stop_checks(&[if lost { "ann" } else { "all" }.into()]);
        assert!(matches!(run.answer(), Answer::Stop));
        if lost {
            run.lost();
        } else {
            assert!(run.end(0).ends_with(": stopped (/stop)."));
        }
    }
    assert_eq!(bed.runs(), "stopped | /stop\nstopped | /stop");
}

#[test]
fn a_stop_in_the_look_after_a_run_ends_it_and_keeps_no_pass() {
    let bed = Bed::new(&["$ echo x"]);
    let mut run = bed.ask("echo x");
    run.allowed();
    let (asked, go) = bed.slow_git();
    let hub = bed.f.hub.clone();
    let stop = thread::spawn(move || {
        wait_until(|| asked.exists());
        hub.stop_checks(&["ann".into()]);
        Instant::now()
    });
    // git still waits when the answer comes
    let said = run.end(0);
    let ended = Instant::now();
    assert!(said.ends_with(": stopped (/stop)."), "{said}");
    assert!(!go.exists());
    let took = ended.saturating_duration_since(stop.join().unwrap());
    assert!(took < STOP_TIME, "{took:?}");
    std::fs::write(go, "").unwrap();
    assert_eq!(bed.runs(), "stopped | /stop");
}

#[test]
fn a_run_that_starts_while_done_chooses_its_check_sends_done_back() {
    let mut bed = Bed::new(&["$ echo x"]);
    bed.ran("echo x", 0);
    let accept = "$ echo x".to_owned();
    let head = git(&bed.tree, &["rev-parse", "HEAD"]).unwrap();
    let hub = bed.f.hub.clone();
    let hook = &super::super::super::tools::AFTER_CHECK_CHOICE;
    hook.with(|f| {
        *f.borrow_mut() = Some(Box::new(move || {
            let run = store::Receipt::started("echo x".into(), "ann", Some(accept.clone()));
            assert_eq!(hub.write(|s| s.start_run(1, &head, None, &run)).unwrap(), 2);
        }));
    });
    let done = RawValue::from_string(r#"{"id":1,"note":"ready"}"#.into()).unwrap();
    let (text, failed) = bed.ann.call("done", Some(&done), "d", &AtomicBool::new(false));
    hook.with(|f| f.borrow_mut().take());
    assert!(failed && text.contains("A new `collab verify` of `$ echo x` started during `done`. Wait for its result, then call `done` again."), "{text}");
    assert_eq!(bed.f.hub.read(|s| s.task(1)).unwrap().unwrap().0, "claimed");
    assert_eq!(lines(&bed.f.hub), Vec::<String>::new());
    // its failure makes the next done run the line
    bed.f.hub.write(|s| s.set_receipt(2, store::ReceiptResult::Fail, Some("exit status: 1"), Some(5))).unwrap();
    bed.done();
    assert_eq!(bed.check().as_deref(), Some("check.pass"));
    assert_eq!(lines(&bed.f.hub)[..2], [NO_CHECK, "pass: $ echo x"]);
}

#[test]
fn only_a_clean_worktree_of_the_member_s_own_runs_a_command() {
    let bed = Bed::new(&[]);
    std::fs::write(bed.tree.join(".gitignore"), "target\n").unwrap();
    bed.commit("lexer.rs");
    std::fs::write(bed.tree.join("target"), "").unwrap();
    std::fs::write(bed.tree.join("notes"), "").unwrap();
    let why = bed.ask("true").refused();
    assert_eq!(why, "Your worktree has changes that are not in a commit: 1 path (notes). Commit them, then run the command again.");
    std::fs::remove_file(bed.tree.join("notes")).unwrap();
    std::fs::write(bed.tree.join("lexer.rs"), "changed").unwrap();
    assert!(bed.ask("true").refused().contains("1 path (lexer.rs)"));
    git(&bed.tree, &["checkout", "-q", "."]).unwrap();
    let ask =
        |member: &str, task: Option<i64>, dir: &Path| bed.ask_with(serde_json::json!({"member": member, "task": task, "argv": ["true"], "dir": dir})).refused();
    assert!(ask("ann", None, &bed.f.paths.root).starts_with("Run it in your worktree's root: "));
    assert!(ask("bob", None, &bed.tree).starts_with("Run it in your worktree's root: "));
    assert_eq!(ask("ann", Some(7), &bed.tree), "Task 7 is not yours.");
    bed.f.hub.set_roster(vec!["ann".into()]);
    assert_eq!(ask("bob", None, &bed.tree), "\"bob\" is not a member of this group.");
    assert_eq!(bed.runs(), "");
    // its ignored file is not a change
    assert!(bed.ran("true", 0).ends_with(": pass 12s."));
}

#[test]
fn a_run_belongs_to_the_task_that_the_member_works_on() {
    let mut bed = Bed::new(&[]);
    call(&mut bed.ann, "task", serde_json::json!({"title": "parser", "claim": true}));
    assert_eq!(bed.ask("true").refused(), "You hold tasks 1, 2. Name one with --task ID.");
    let mut run = bed.ask_with(serde_json::json!({"member": "ann", "task": 2, "argv": ["true"], "dir": bed.tree}));
    let log = run.allowed();
    assert!(log.ends_with("ann/2/verify-1.log"), "{}", log.display());
    assert!(run.end(0).starts_with("Saved for task 2 at "));
    call(&mut bed.ann, "drop", serde_json::json!({"id": 2, "note": "not needed"}));
    bed.done();
    assert!(bed.ask("true").refused().starts_with("You hold no claimed task."));
    // a fix of a task in review
    let mut run = bed.ask_with(serde_json::json!({"member": "ann", "task": 1, "argv": ["true"], "dir": bed.tree}));
    run.allowed();
    run.end(0);
}

#[test]
fn a_secret_in_a_command_is_not_kept() {
    let bed = Bed::new(&[]);
    bed.ran("curl --password hunter2-long-word https://example.com", 0);
    let what = table(&bed.f.hub, "SELECT what FROM receipts");
    assert!(!what.contains("hunter2") && what.contains("curl --password"), "{what}");
}

#[test]
fn a_claim_says_how_to_keep_a_result() {
    let mut bed = Bed::new(&[]);
    let hint = "\nCommit your change first. Then run its tests as `collab verify -- COMMAND`. Collab keeps each result for `done`";
    let plain = call(&mut bed.ann, "task", serde_json::json!({"title": "parser", "claim": true}));
    assert!(plain.contains(&format!("{hint}.")), "{plain}");
    let commands = call(&mut bed.ann, "task", serde_json::json!({"title": "printer", "claim": true, "accept": ["$ true"]}));
    assert!(commands.contains(&format!("{hint}, which does not run a $ line again that passed at the same commit.")), "{commands}");
}
