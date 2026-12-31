use super::*;

#[test]
fn a_branch_preview_does_not_read_git_on_the_input_thread() {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(dir.path()).args(args).output().unwrap().status.success(), "{args:?}");
    git(&["init", "-q", "-b", "main"]);
    git(&["-c", "user.name=test", "-c", "user.email=t@t", "commit", "--allow-empty", "-qm", "base"]);
    std::fs::write(dir.path().join("notes.md"), "untracked preview\n").unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths.root = dir.path().into();
    app.agents[0].dir = dir.path().into();
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    app.panel = Some((Panel::Branch, 0));
    app.pick_branch_row("m:alice");
    assert!(app.diff.is_none(), "Git results must not be read on the input thread");
    assert_eq!(app.branch_preview_note(), Some("Reading changes…"));
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    let view = app.branch_picker().to_json().to_string();
    assert!(view.contains("+untracked preview"), "{view}");

    // Nothing drains the response channel during these key repeats. At
    // most the first selection and the final one get a worker.
    for n in 0..19 {
        app.pick_branch_row(&format!("c:missing-{n}"));
    }
    app.pick_branch_row("c:HEAD");
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    assert!(app.diff.is_none(), "a stale worker filled the new selection");
    assert_eq!(app.branch_preview_note(), Some("Reading changes…"));
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    assert!(app.diff.as_ref().is_some_and(|d| d.1 == "c:HEAD"));
    assert!(rx.try_recv().is_err());

    // A stop cancels both the active Git job and the queued selection.
    app.pick_branch_row("m:alice");
    app.pick_branch_row("c:HEAD");
    app.stop_named(&["all".into()]);
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    assert_eq!(app.branch_preview_note(), Some("Preview stopped."));
    assert!(app.diff.is_none() && rx.try_recv().is_err());

    app.pick_branch_row("c:missing-preview");
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    let error = app.branch_preview_note().unwrap();
    assert!(error.starts_with("Could not read changes: ") && error.contains("missing-preview") && !error.contains('\n'), "{error}");

    app.pick_branch_row("m:alice");
    app.pick_branch_row("c:HEAD");
    app.open_branch(); // Close the panel during the read.
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    assert!(app.panel.is_none() && app.diff.is_none() && rx.try_recv().is_err());
}

#[test]
fn branch_keeps_the_picker_and_split_when_the_width_or_selection_changes() {
    let mut app = app();
    app.head = "main · 202 ahead of origin/main".into();
    app.branch_pick = "m:alice".into();
    app.surface.cols = 110;
    let wide = app.branch_picker().to_json();
    let split = &wide["c"][0];
    assert_eq!(split["k"], "split");
    assert_eq!(split["p"]["dir"], "row");
    assert_eq!(split["p"]["sizes"], serde_json::json!([0.4, 0.6]));
    assert_eq!(split["c"][0]["p"]["preview"], "none");
    assert_eq!(split["c"][0]["p"]["selected"], "m:alice");
    assert!(wide.to_string().contains("202 ahead of origin/main"));

    app.surface.cols = 109;
    let narrow = app.branch_picker().to_json();
    assert_eq!(narrow["c"][0]["p"]["dir"], "col");
    assert_eq!(narrow["c"][0]["p"]["key"], split["p"]["key"]);
    assert_eq!(narrow["c"][0]["c"], split["c"]);
    app.branch_pick = "c:head".into();
    let changed = app.branch_picker().to_json();
    assert_eq!(changed["c"][0]["p"], narrow["c"][0]["p"]);
    assert_eq!(changed["c"][0]["c"][0]["p"]["key"], split["c"][0]["p"]["key"]);
    assert_ne!(changed["c"][0]["c"][1]["p"]["key"], split["c"][1]["p"]["key"]);

    app.tern = true;
    app.panel = Some((Panel::Branch, 0));
    let scroll = app.tern_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE)).scroll;
    assert!(matches!(scroll, Some((ref id, tern_sdk::wire::ScrollBy::PageDown)) if id == "layer.branch-screen.branch-split.change:c:head.content"));
    assert_eq!(app.branch_pick, "c:head");
}

#[test]
fn the_branch_seg_opens_the_commits_and_the_members_branches() {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(dir.path()).args(args).output().unwrap().status.success(), "{args:?}");
    let commit = |m: &str| git(&["-c", "user.name=ann", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", m]);
    git(&["init", "-q", "-b", "main"]);
    commit("base");
    std::fs::write(dir.path().join("lex.rs"), "let a = 1;\n").unwrap();
    git(&["add", "lex.rs"]);
    commit("Lexer (bob #9, task 5): the first token");
    std::fs::write(dir.path().join("notes.md"), "wip\n").unwrap();
    let rev = |r: &str| {
        String::from_utf8(std::process::Command::new("git").arg("-C").arg(dir.path()).args(["rev-parse", "--short", r]).output().unwrap().stdout)
            .unwrap()
            .trim()
            .to_owned()
    };
    let mut app = App::offline(&["alice", "bob"]);
    app.paths.root = dir.path().to_path_buf();
    app.agents[0].dir = dir.path().to_path_buf();
    app.head = "main".into();
    app.branches.insert("alice".into(), (2, 1));
    app.hub.set_ready("alice", "abc");
    // alice's task, in review by bob
    let mut t = String::new();
    app.hub.add_task("Lexer: numbers", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
    app.hub.write(|s| s.done(1, "alice", None, Some("bob"), &mut t)).unwrap();
    // the seg in the composer's bar opens it
    let bar = app.composer_bar(true, Vec::new(), None, None).to_json().to_string();
    assert!(bar.contains(r#""text":"main""#) && bar.contains("git-branch"), "{bar}");
    // a pull request a member opened says whose it is
    // said twice, it is one row: tern draws rows of one id over each other
    for _ in 0..2 {
        app.hub.notice_to("pr", "@alice opened PR #12: https://github.com/o/r/pull/12", None, Default::default()).unwrap();
    }
    // whose a commit is: the merge that brought it, not git's author
    let (base, head) = (rev("HEAD~1"), rev("HEAD"));
    app.hub.post("collab", "merge", &format!("merged collab/alice into main ({base}..{head}): 1 file changed")).unwrap();
    app.open_branch();
    assert!(app.panel == Some((Panel::Branch, 0)));
    let sheet = |app: &App| app.branch_picker().to_json().to_string();
    let s = sheet(&app);
    assert_eq!(s.matches(r##""label":"#12""##).count(), 1, "{s}");
    // tern's picker: the main checkout's name and state at its head
    // tern's own sheet and preview: no rule on its inner parts; the
    // whole window, as omp's git app, in omp's full overlay
    assert!(!SHEET.contains("collab.branch"));
    assert!(s.starts_with(r#"{"k":"overlay","p":{"key":"branch-screen","role":"omp.app.screen","size":"full","modal":true"#), "{s}");
    for want in [
        r#""role":"collab.branch""#,
        r#""size":"screen""#,
        r#""head":"main""#,
        r#""meta":"1 file not committed · "#,
        // a member: its avatar, the task it holds, its branch and tasks in full the tooltip, its state as badges
        r#""label":"@alice""#,
        r#""detail":"task 1 · Lexer: numbers""#,
        r#""title":"collab/alice\ntask 1 · Lexer: numbers""#,
        r#""title":"collab/bob\nreviews task 1 of @alice""#,
        r#""text":"review @bob""#,
        // the one reviewing it says so
        r#""detail":"reviews task 1 of @alice""#,
        r#""text":"↑2""#,
        r#""text":"↓1""#,
        r#""text":"1 edited""#,
        r#""text":"ready""#,
        // ready: Merge is the picker's action
        r#""label":"Merge @alice""#,
        // a commit: its subject without the group's mark, whose and which task
        r#""label":"Lexer: the first token""#,
        r#""who":"@alice · task 5""#,
        r#""when":"now""#,
        r#""label":"base""#,
        r#""who":"ann""#,
        // a pull request, last
        r##""label":"#12""##,
        r#""who":"@alice""#,
    ] {
        assert!(s.contains(want), "{want} missing: {s}");
    }
    // one close button, at the panel's head as on the other panels; the list draws no head row with a second esc
    let panel = app.branch_picker().to_json();
    let close = keyed(&panel, "end");
    assert!(close["k"] == "button" && close["p"]["icon"] == "x" && close["p"]["title"] == "Close  Esc", "{close}");
    assert_eq!(keyed(keyed(&panel, "branch-split"), "branch")["p"]["search"], "list", "{panel}");
    // the first member picked: what its worktree changed, its new notes.md too
    assert_eq!(app.branch_pick, "m:alice");
    assert!(s.contains("+wip") && s.contains(r#""t":"notes.md""#), "{s}");
    app.tern = true;
    app.tern_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE));
    assert!(matches!(app.panel, Some((Panel::Branch, 0))), "Tern must not merge on a typed letter");
    assert!(sheet(&app).contains(r#""label":"Merge @alice""#), "Tern keeps the explicit Merge action");
    app.tern = false;
    // what gh read of it: its title without "(alice)" and its state
    let url = "https://github.com/o/r/pull/12".to_owned();
    app.review.pr_reading.insert(url.clone());
    app.handle(super::super::super::Ev::Pr(url.clone(), Some(("Lexer: numbers (alice)".into(), "MERGED".into()))));
    assert!(!app.review.pr_reading.contains(&url));
    app.pick_branch_row("p:12");
    let s = sheet(&app);
    assert!(s.contains(r##""label":"#12 Lexer: numbers""##) && s.contains(r#""text":"merged""#) && s.contains(&format!(r#""href":"{url}""#)), "{s}");
    assert!(!s.contains("Merge @alice"));
    // a commit picked: its change beside
    let hash = app.log.as_ref().unwrap().0[0].short.clone();
    app.pick_branch_row(&format!("c:{hash}"));
    let s = sheet(&app);
    assert!(s.contains(r#""t":"lex.rs""#) && s.contains("+let a = 1;"), "{s}");
    // past the first five, "N more" shows the rest
    app.log.as_mut().unwrap().0 = (0..7)
        .map(|i| crate::app::Commit { full: format!("{i:040x}"), short: format!("h{i}"), who: "ann".into(), when: String::new(), subject: format!("c{i}") })
        .collect();
    let s = sheet(&app);
    assert!(s.contains(r#""label":"2 more""#) && !s.contains(r#""label":"c6""#), "{s}");
    app.pick_branch_row("c:more");
    let s = sheet(&app);
    assert!(!s.contains("2 more") && s.contains(r#""label":"c6""#), "{s}");
    // alice holds a second task, bob one while he reviews hers
    let mut t = String::new();
    app.hub.add_task("Parser: tabs", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.add_task("Docs: the lexer", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.write(|s| s.claim(2, "alice", &mut t)).unwrap();
    app.hub.write(|s| s.claim(3, "bob", &mut t)).unwrap();
    let s = sheet(&app);
    assert!(s.contains(r#""detail":"task 1 · Lexer: numbers +1""#) && s.contains(r#""detail":"task 3 · Docs: the lexer""#), "{s}");
    assert!(s.contains(r#""text":"reviews 1""#), "{s}");
    // The seg toggles the panel; Escape closes it on the screen too.
    app.panel = None;
    app.open_branch();
    app.open_branch();
    assert!(app.panel.is_none());
    app.open_branch();
    app.tern = true;
    app.tern_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.panel.is_none());
}

#[cfg(unix)]
#[test]
fn a_slow_branch_status_does_not_block_keys_or_stop() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(dir.path()).args(args).output().unwrap().status.success(), "{args:?}");
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(dir.path().join("tracked"), "base\n").unwrap();
    git(&["add", "tracked"]);
    git(&["-c", "user.name=test", "-c", "user.email=t@t", "commit", "-qm", "base"]);
    let hook = dir.path().join(".git/slow-status");
    std::fs::write(&hook, "#!/bin/sh\ncd .git\ntouch started\nsleep 2\ntouch finished\nexit 1\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    git(&["config", "core.fsmonitor", hook.to_str().unwrap()]);
    git(&["config", "core.fsmonitorHookVersion", "2"]);
    let started = dir.path().join(".git/started");
    let finished = dir.path().join(".git/finished");
    let stop = std::sync::atomic::AtomicBool::new(true);
    assert!(App::read_branch(dir.path(), "main", &[], &[], &stop).is_none());
    assert!(!started.exists(), "a stopped read ran Git");

    let mut app = App::offline(&[]);
    app.tern = true;
    app.paths.root = dir.path().into();
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);

    let start = Instant::now();
    app.on_msg(Msg::Branch);
    assert!(app.log.is_none(), "Branch read Git on the input thread in {:?}", start.elapsed());
    let picker = app.branch_picker().to_json().to_string();
    assert!(picker.contains(r#""meta":"Reading changes… · "#), "{picker}");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !started.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(started.exists(), "git status did not reach the hook");
    app.on_msg(Msg::Edit(0, 0, "draft".into(), 5, 0));
    assert_eq!(app.input.text(), "draft");
    // Close, reopen, then stop while the replacement is still queued.
    app.on_msg(Msg::ClosePanel);
    app.on_msg(Msg::Branch);
    assert!(app.branch_reading());
    app.submit("/stop @all");
    let ended = rx.recv_timeout(Duration::from_secs(1)).unwrap();
    assert!(matches!(ended, Ev::BranchRead(None)));
    app.handle(ended);
    assert!(app.log.is_none() && !finished.exists());
    assert!(!app.branch_reading() && rx.recv_timeout(Duration::from_millis(60)).is_err());
}

#[test]
fn branch_badge_requires_a_clean_member_status() {
    let dir = tempfile::tempdir().unwrap();
    let status = std::process::Command::new("git").arg("-C").arg(dir.path()).args(["init", "-q", "-b", "main"]).status().unwrap();
    assert!(status.success());
    let mut app = App::offline(&["alice", "bob"]);
    app.paths.root = dir.path().into();
    app.agents[0].dir = dir.path().into();
    app.agents[1].dir = dir.path().join("missing");
    app.open_branch();
    let dirty = &app.log.as_ref().unwrap().1;
    assert_eq!(dirty.get("alice"), Some(&0));
    assert_eq!(dirty.get("bob"), None);

    let app = TerminalApp::new(app);
    let rows = app.branch_rows();
    let picker = app.branch_picker().to_json();
    let items = picker["c"][0]["c"][0]["p"]["items"].as_array().unwrap();
    for (id, clean) in [("m:alice", true), ("m:bob", false)] {
        let item = items.iter().find(|item| item["id"] == id).unwrap();
        let (_, row) = rows.iter().find(|(key, _)| key.as_deref() == Some(id)).unwrap();
        assert_eq!(row.to_string().contains("up to date"), clean, "terminal: {id}");
        assert_eq!(item.to_string().contains(r#""text":"up to date""#), clean, "Tern: {item}");
    }
}

#[test]
fn branch_refresh_drops_a_result_from_the_previous_panel() {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(dir.path()).args(args).output().unwrap().status.success(), "{args:?}");
    let commit = |m: &str| git(&["-c", "user.name=test", "-c", "user.email=t@t", "commit", "--allow-empty", "-qm", m]);
    git(&["init", "-q", "-b", "main"]);
    commit("base");
    let mut app = App::offline(&[]);
    app.tern = true;
    app.paths.root = dir.path().into();
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    app.on_msg(Msg::Branch);
    let old = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(&old, Ev::BranchRead(Some(log)) if log.0[0].subject == "base"));

    app.on_msg(Msg::ClosePanel);
    commit("new commit");
    app.on_msg(Msg::Branch);
    app.posted(crate::runtime::hub::Posted {
        id: 1,
        author: "collab".into(),
        kind: "merge".into(),
        body: "new merge".into(),
        mentions: Vec::new(),
        about: Default::default(),
    });
    // The worker finished, but the input loop hasn't handled its result.
    // Keep at most one result in flight and one replacement queued.
    assert!(rx.recv_timeout(Duration::from_millis(60)).is_err());
    app.handle(old);
    assert!(app.log.is_none());
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    assert_eq!(app.log.as_ref().unwrap().0[0].subject, "new commit");
    assert!(!app.branch_reading() && rx.try_recv().is_err());
}

fn git_said(dir: &std::path::Path, args: &[&str]) -> String {
    let who = ["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgSign=false"];
    let o = std::process::Command::new("git").arg("-C").arg(dir).args(who).args(args).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap().trim().to_owned()
}

fn commit_file(dir: &std::path::Path, file: &str) {
    std::fs::write(dir.join(file), format!("{file}\n")).unwrap();
    git_said(dir, &["add", file]);
    git_said(dir, &["commit", "-qm", file]);
}

/// A main with a stack of one commit more than `moves`, after that many
/// moves; each took the oldest commit out, as its pull request merged, and
/// brought a commit of someone else. The branches of alice, with one commit,
/// and bob, with none, began on main as it was before move `from`.
fn after_moves(moves: usize, from: usize) -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let (root, alice) = (tmp.path().join("repo"), tmp.path().join("alice"));
    std::fs::create_dir(&root).unwrap();
    git_said(&root, &["init", "-q", "-b", "main"]);
    commit_file(&root, "base");
    git_said(&root, &["branch", "merged"]);
    for n in 1..=moves + 1 {
        commit_file(&root, &format!("stack{n}"));
    }
    let leave = || {
        git_said(&root, &["branch", "collab/bob"]);
        git_said(&root, &["worktree", "add", "-q", "-b", "collab/alice", alice.to_str().unwrap()]);
        commit_file(&alice, "own");
    };
    for n in 1..=moves {
        if n == from {
            leave();
        }
        let old = git_said(&root, &["rev-parse", "HEAD"]);
        let rest = git_said(&root, &["rev-list", "--reverse", "merged..main"]);
        git_said(&root, &["update-ref", &format!("refs/collab/main-before/{n}"), &old]);
        git_said(&root, &["reset", "-q", "--hard", "merged"]);
        commit_file(&root, &format!("stack{n}"));
        commit_file(&root, &format!("theirs{n}"));
        git_said(&root, &["branch", "-f", "merged"]);
        let rest: Vec<&str> = ["cherry-pick"].into_iter().chain(rest.lines().skip(1)).collect();
        git_said(&root, &rest);
    }
    if moves == 0 {
        leave();
        commit_file(&root, "later");
    }
    (tmp, root, alice)
}

#[test]
fn after_moves_a_branch_shows_its_own_commits_and_changes_only_in_the_stack_flow() {
    use crate::platform::paths::MainFlow;
    use crate::runtime::hub::Hub;
    for (moves, from) in [(0, 0), (1, 1), (2, 1), (2, 2)] {
        let (_tmp, root, alice) = after_moves(moves, from);
        // not committed: a change and a new file
        std::fs::write(alice.join("base"), "changed\n").unwrap();
        std::fs::write(alice.join("new"), "new\n").unwrap();
        let count = |range: &str| git_said(&root, &["rev-list", "--count", range]).parse::<u32>().unwrap();
        for flow in [MainFlow::Stack, MainFlow::Local, MainFlow::Pr] {
            let mut app = App::offline(&["alice", "bob"]);
            let db = stoolap::Database::open_in_memory().unwrap();
            crate::store::init_schema(&db).unwrap();
            app.hub = std::sync::Arc::new(Hub::with_main_flow(crate::store::Session::new(db).unwrap(), flow).unwrap());
            app.paths.root = root.clone();
            app.agents[0].dir = alice.clone();
            app.refresh_git();
            app.panel = Some((Panel::Branch, 0));
            app.pick_branch_row("m:alice");
            let shown: Vec<&str> = app.diff.as_ref().unwrap().2.iter().map(|file| file.0.as_str()).collect();
            let case = format!("{moves} moves, from {from}, {}", flow.name());

            // "behind" is all that main has and the branch does not
            assert_eq!(app.branches["alice"].1, count("collab/alice..main"), "{case}");
            assert_eq!(app.branches["bob"].1, count("collab/bob..main"), "{case}");
            let ahead = (app.branches["alice"].0, app.branches["bob"].0);
            let of_main = (count("main..collab/alice"), count("main..collab/bob"));
            if flow == MainFlow::Stack || moves == 0 {
                assert_eq!((ahead, &*shown), ((1, 0), &["base", "own", "new"][..]), "{case}");
                assert_eq!(ahead == of_main, moves == 0, "{case}");
            } else {
                assert_eq!(ahead, of_main, "{case}");
                let base = git_said(&root, &["merge-base", "main", "collab/alice"]);
                let files = git_said(&alice, &["diff", "--name-only", &base]);
                assert_eq!(shown, files.lines().chain(["new"]).collect::<Vec<_>>(), "{case}");
                assert!(shown.iter().any(|file| file.starts_with("stack")), "{case}: {shown:?}");
            }
        }
    }
}

/// A git that opens the FIFO waits on it without end.
#[cfg(unix)]
#[test]
fn a_stop_ends_each_git_of_a_read_of_the_branches() {
    let names = ["alice".to_owned(), "bob".to_owned()];
    // the first git reads packed-refs. Only the last, which counts alice's
    // own commits, reads the commit that main had before the second move
    for last in [false, true] {
        let (_tmp, root, _) = after_moves(2, 1);
        let read = |stopped: &dyn Fn() -> bool| crate::app::branches(&root, &names, crate::platform::paths::MainFlow::Stack, stopped);
        assert_eq!(read(&|| false).len(), 2);
        let old = git_said(&root, &["rev-parse", "refs/collab/main-before/2"]);
        let fifo = root.join(".git").join(if last { format!("objects/{}/{}", &old[..2], &old[2..]) } else { "packed-refs".into() });
        assert_eq!(fifo.exists(), last);
        let _ = std::fs::remove_file(&fifo);
        assert!(std::process::Command::new("mkfifo").arg(&fifo).status().unwrap().success());

        let start = Instant::now();
        assert!(read(&|| true).is_empty());
        assert!(start.elapsed() < Duration::from_millis(500), "a git started after the stop");
        let start = Instant::now();
        let got = read(&|| start.elapsed() >= Duration::from_secs(1));
        let took = start.elapsed();
        assert!(got.is_empty(), "{got:?}");
        assert!(took >= Duration::from_secs(1) && took < Duration::from_secs(5), "{took:?}");
    }
}

/// What one read of the branches of alice and bob costs after `moves` moves.
fn branches_cost(moves: usize) {
    use std::sync::atomic::Ordering::Relaxed;
    let (_tmp, root, _) = after_moves(moves, 1);
    let names = ["alice".to_owned(), "bob".to_owned()];
    let read = || crate::app::branches(&root, &names, crate::platform::paths::MainFlow::Stack, &|| false);
    let n: usize = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
    assert_eq!(read().len(), 2);
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        std::hint::black_box(read());
    }
    let took = start.elapsed().as_nanos();
    println!("COLLAB_BENCH {} {} {took}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
}

#[test]
#[ignore = "run with tests/bench-compare.sh"]
fn branches_cost_with_no_move() {
    branches_cost(0);
}

#[test]
#[ignore = "run with tests/bench-compare.sh"]
fn branches_cost_after_20_moves() {
    branches_cost(20);
}
