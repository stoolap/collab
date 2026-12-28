use super::*;

#[test]
fn clear_ends_the_members_browser_and_deletes_its_profile() {
    use crate::browser::{Call, available};
    if !available() {
        return;
    }
    let mut app = App::offline(&["alice"]);
    let root = tempfile::tempdir().unwrap();
    let browser = &app.hub.personal_mcp.browser;
    let input = serde_json::json!({"steps":[{"op":"eval","js":"document.title = 'Fixture'"}]});
    let result = browser.run(Call {
        member: "alice",
        tree: root.path(),
        scratch: root.path(),
        input,
        earlier: false,
        stop: &|| false,
        check_file: std::sync::Arc::new(|_| None),
        site: None,
    });
    assert!(!result.is_error, "{}", result.text);
    let (pid, profile) = browser.process("alice").unwrap();
    assert!(profile.is_dir());
    app.submit("/clear @alice");
    assert!(app.hub.personal_mcp.browser.process("alice").is_none());
    assert!(!crate::browser::tests::processes::running(pid));
    assert!(!profile.exists());
}

/// A /clear says its notice at once while git hangs; the branch with
/// unmerged commits is named under it once a read started after the clear
/// ends, not from one that began before. The held git is on the PATH of a
/// child process that runs this test again, not of this one.
#[cfg(unix)]
#[test]
fn a_clear_names_unmerged_branches_without_waiting_on_git() {
    const PROBE: &str = "COLLAB_TEST_CLEAR_DIR";
    if let Ok(dir) = std::env::var(PROBE) {
        return clear_with_git_held(Path::new(&dir));
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let real = std::process::Command::new("sh").args(["-c", "command -v git"]).output().unwrap();
    let real = String::from_utf8(real.stdout).unwrap().trim().to_owned();
    let git = |args: &[&str]| assert!(std::process::Command::new(&real).arg("-C").arg(&repo).args(args).output().unwrap().status.success(), "{args:?}");
    let commit = |m: &str| git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", m]);
    git(&["init", "-q", "-b", "main"]);
    commit("base");
    git(&["branch", "collab/alice"]);
    git(&["checkout", "-q", "collab/alice"]);
    commit("one");
    git(&["checkout", "-q", "main"]);
    // a git that waits for the go file
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let go = dir.path().join("go");
    std::fs::write(bin.join("git"), format!("#!/bin/sh\nwhile [ ! -e '{}' ]; do sleep 0.02; done\nexec '{real}' \"$@\"\n", go.display())).unwrap();
    std::fs::set_permissions(bin.join("git"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "app::tests::clear_rename::a_clear_names_unmerged_branches_without_waiting_on_git"])
        .env(PROBE, dir.path())
        .env("PATH", path)
        .status()
        .unwrap();
    assert!(status.success());
}

/// The child's part: `dir` has the repository and the go file's place.
#[cfg(unix)]
fn clear_with_git_held(dir: &Path) {
    let go = dir.join("go");
    let mut app = App::offline(&["alice"]);
    app.paths = Paths::new(dir.join("repo"), dir.join("sock"));
    let (tx, rx) = mpsc::channel();
    app.tx = Some(tx);
    // a 15 s read under way since before the clear
    app.review.reading_git = true;
    let start = Instant::now();
    app.submit("/clear");
    assert!(start.elapsed() < Duration::from_secs(1), "{:?}", start.elapsed());
    let said = |app: &App| app.entries.iter().find(|e| e.topic == "cleared").unwrap().text.clone();
    assert!(said(&app).starts_with("Cleared:") && !said(&app).contains("@alice's"), "{}", said(&app));
    // the earlier read ends, having seen nothing ahead: a new one starts
    app.handle(Ev::Git(None, HashMap::new(), Vec::new()));
    assert!(!said(&app).contains("@alice's") && app.review.reading_git);
    // git still held, the screen takes keys
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "git is held");
    app.submit("/task later");
    std::fs::write(&go, "").unwrap();
    let ev = rx.recv_timeout(Duration::from_secs(30)).expect("the git read");
    app.handle(ev);
    assert!(said(&app).ends_with(" @alice's branch keeps 1 unmerged commit."), "{}", said(&app));
    // said once: the next 15 s read adds nothing
    let branches = app.branches.clone();
    app.handle(Ev::Git(None, branches, Vec::new()));
    assert_eq!(said(&app).matches("@alice's").count(), 1);
}

/// A /clear whose drop of the tasks fails clears nothing: the members keep
/// their conversations and the stream its posts, with the error last.
#[test]
fn a_clear_that_cannot_drop_the_tasks_clears_nothing() {
    let mut app = App::offline(&["alice"]);
    app.agents[0].session = Some("s-alice".into());
    app.hub.write(|s| s.save_session("alice", "s-alice", None)).unwrap();
    app.info("before".into());
    app.hub.write(|s| s.exec("DROP TABLE tasks")).unwrap();
    app.submit("/clear");
    assert!(app.entries.iter().any(|e| e.text == "before"));
    assert!(
        app.entries.last().unwrap().text.starts_with("/clear cleared nothing: dropping the unfinished tasks failed"),
        "{}",
        app.entries.last().unwrap().text
    );
    assert_eq!(app.agents[0].session.as_deref(), Some("s-alice"));
    assert!(app.hub.read(|s| s.saved_session("alice")).unwrap().is_some());
}

#[test]
fn a_pending_question_follows_the_renamed_member_without_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    app.paths.make_data().unwrap();
    let questions: Vec<crate::store::questions::Question> = serde_json::from_str(
        r#"[{"header":"Format","question":"Which format?","options":[{"label":"SQL","description":"Database"},{"label":"Text","description":"File"}]}]"#,
    )
    .unwrap();
    let (tx, rx) = mpsc::channel();
    app.hub.set_listener(tx);
    let crate::runtime::hub::Ask::Sent(id) = app.hub.open_question("alice", &questions, || false).unwrap() else { panic!("question not sent") };
    app.posted(rx.try_recv().unwrap());
    assert_eq!((app.questions[0].id, app.questions[0].member.as_str()), (id, "alice"));
    app.submit("/rename @alice ann");
    assert_eq!(app.agents[0].name, "ann");
    assert_eq!((app.questions[0].id, app.questions[0].member.as_str()), (id, "ann"));
    assert_eq!(app.questions[0].questions, questions);
}

#[test]
fn a_renamed_member_keeps_its_task_and_conversation_under_its_new_name() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice", "bob"]);
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    app.paths.make_data().unwrap();
    app.agents[0].session = Some("s-1".into());
    app.hub.write(|s| s.save_session("alice", "s-1", None)).unwrap();
    let mut body = String::new();
    let id = app.hub.add_task("parse", "robin", None, &[], i64::MAX, &mut body).unwrap().unwrap();
    app.hub.write(|s| s.claim(id, "alice", &mut String::new())).unwrap();
    let last = |app: &App| app.entries.last().unwrap().text.clone();
    // mid-turn, a taken name, a bad one: nothing changes
    app.agents[0].status = Status::Working;
    app.submit("/rename @alice ann");
    assert!(last(&app).contains("is in a turn"), "{}", last(&app));
    app.agents[0].status = Status::Idle;
    for bad in ["/rename @alice bob", "/rename @alice robin", "/rename @alice A!", "/rename @carol ann"] {
        app.submit(bad);
    }
    assert_eq!(app.agents[0].name, "alice");
    // what would still go to the old name: a check running for its task, a
    // plan of its own or one it reviews
    app.hub.check_start(id, "abc");
    app.submit("/rename @alice ann");
    assert!(last(&app).contains(&format!("task {id}'s check runs for @alice")), "{}", last(&app));
    app.hub.check_end(id, "abc");
    // ids past the hub's own, which it does not count
    let plan = |app: &App, n: i64, author: &str, whom: &str| {
        let about = crate::store::About { whom: Some(whom.to_owned()), ..crate::store::About::of(author, None, Some("plan.review")) };
        app.hub.write(|s| s.post(n, author, "plan", "a plan", &about)).unwrap();
        n
    };
    let mine = plan(&app, 90_001, "alice", "bob");
    app.submit("/rename @alice ann");
    assert!(last(&app).contains("@alice's plan waits for its approval"), "{}", last(&app));
    app.hub.write(|s| s.set_plan(mine, "plan.approved")).unwrap();
    let bobs = plan(&app, 90_002, "bob", "alice");
    app.submit("/rename @alice ann");
    assert!(last(&app).contains(&format!("@alice reviews plan #{bobs}")), "{}", last(&app));
    app.hub.write(|s| s.set_plan(bobs, "plan.approved")).unwrap();
    let table = context_file(&app.paths, "alice");
    std::fs::create_dir_all(table.parent().unwrap()).unwrap();
    std::fs::write(&table, "a table").unwrap();
    app.usages.insert("alice".into(), Usage { model: "m".into(), used: 1, window: 2, rows: Vec::new(), request_cache: None });
    app.set_role(0, Some(Role::Reviewer));
    let marker = crate::platform::paths::planning_file(&app.paths.data, "alice");
    std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
    std::fs::write(&marker, "").unwrap();
    app.submit("/rename @alice ann");
    assert_eq!(app.agents[0].name, "ann");
    // its plan mode marker goes with it
    assert!(!marker.exists() && crate::platform::paths::planning_file(&app.paths.data, "ann").exists());
    // its role goes with it, here and for the next start
    assert_eq!((app.hub.role("ann"), app.hub.role("alice")), (Some(Role::Reviewer), None));
    assert_eq!(app.paths.roles(), [("ann".into(), "reviewer".into())]);
    // its context table goes with it, and its old name is kept for a
    // restart before it is told
    assert!(!table.exists() && context_file(&app.paths, "ann").exists());
    assert!(app.usages.contains_key("ann") && !app.usages.contains_key("alice"));
    assert_eq!(agents::kept_renamed(&app.paths, "ann").as_deref(), Some("alice"));
    // no repository: no branch nor worktree to move; it works in the root
    assert_eq!(app.agents[0].dir, dir.path());
    assert_eq!(worktree::workdir(&app.paths, "ann"), dir.path());
    assert_eq!(app.agents[0].renamed_from.as_deref(), Some("alice"));
    assert!(matches!(app.agents[0].status, Status::NotStarted));
    let mut board = String::new();
    app.hub.board(&mut board).unwrap();
    assert!(board.contains(&format!("task {id} (@ann) parse")), "{board}");
    assert_eq!(app.hub.read(|s| s.saved_session("ann")).unwrap(), Some(("s-1".into(), None)));
    assert_eq!(app.paths.last_members().as_deref(), Some("ann,bob"));
    // the old name is no member now; the session's own /rename still works
    app.submit("/rename @alice bea");
    assert!(last(&app).contains("@alice is not a member"), "{}", last(&app));
    let mut log = String::new();
    app.hub.read(|s| s.query("SELECT id, old, new FROM renames WHERE at IS NOT NULL ORDER BY id", 4000, &mut log)).unwrap();
    assert_eq!(log, "id | old | new\n1 | alice | ann");
    app.submit("/rename work");
    assert_eq!(app.opts.name.as_deref(), Some("work"));
    // the roles not kept: the rename is undone whole, its role on its
    // name as it was, and the next start finishes no rename
    std::fs::create_dir_all(dir.path().join(".collab/roles.new")).unwrap();
    app.submit("/rename @ann cy");
    assert!(last(&app).contains("keeping the members") && !last(&app).contains("/restart"), "{}", last(&app));
    assert_eq!((app.agents[0].name.as_str(), app.hub.role("ann")), ("ann", Some(Role::Reviewer)));
    assert_eq!(app.paths.roles(), [("ann".into(), "reviewer".into())]);
    std::fs::remove_dir(dir.path().join(".collab/roles.new")).unwrap();
    assert_eq!(app.paths.pending_rename().unwrap(), None);
    assert_eq!(finish_rename(&app.paths, &app.hub).unwrap(), None);
    assert_eq!(app.paths.roles(), [("ann".into(), "reviewer".into())]);
    log.clear();
    app.hub.read(|s| s.query("SELECT old, new FROM renames ORDER BY id", 4000, &mut log)).unwrap();
    assert_eq!(log, "old | new\nalice | ann");
    // the members not kept, nor kept back as they were: the record stays
    // and the next start finishes the rename
    std::fs::remove_file(dir.path().join(".collab/members")).unwrap();
    std::fs::create_dir_all(dir.path().join(".collab/members.new")).unwrap();
    app.submit("/rename @ann bea");
    assert!(last(&app).contains("keeping the members") && last(&app).contains("/restart finishes it"), "{}", last(&app));
    assert_eq!(app.paths.pending_rename().unwrap(), Some(("ann".into(), "bea".into())));
    std::fs::remove_dir(dir.path().join(".collab/members.new")).unwrap();
    assert_eq!(finish_rename(&app.paths, &app.hub).unwrap(), Some(("ann".into(), "bea".into())));
    assert_eq!(app.hub.read(|s| s.saved_session("bea")).unwrap(), Some(("s-1".into(), None)));
    assert_eq!(app.paths.pending_rename().unwrap(), None);
    log.clear();
    app.hub.read(|s| s.query("SELECT old, new FROM renames ORDER BY id", 4000, &mut log)).unwrap();
    assert_eq!(log, "old | new\nalice | ann\nann | bea");
}

#[test]
fn a_rename_collab_stopped_in_is_finished_at_the_next_start() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::offline(&["alice", "bob"]);
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    paths.make_data().unwrap();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(dir.path()).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(dir.path().join(".gitignore"), ".collab\n").unwrap();
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "one"]);
    let from = worktree::workdir(&paths, "alice");
    std::fs::write(from.join("wip.rs"), "not committed").unwrap();
    std::fs::create_dir_all(paths.data.join("env")).unwrap();
    std::fs::write(paths.data.join("env/alice"), "X=1\n").unwrap();
    paths.keep_members(&["alice".into(), "bob".into()]).unwrap();
    paths.keep_picks([("alice", Some("opus"), Some("high")), ("bob", None, Some("low"))].into_iter()).unwrap();
    paths.keep_roles([("alice", "reviewer"), ("bob", "advisor")].into_iter()).unwrap();
    app.hub.write(|s| s.save_session("alice", "s-1", None)).unwrap();
    let id = app.hub.add_task("parse", "robin", None, &[], i64::MAX, &mut String::new()).unwrap().unwrap();
    app.hub.write(|s| s.claim(id, "alice", &mut String::new())).unwrap();
    // nothing left: a start as before
    assert_eq!(finish_rename(&paths, &app.hub).unwrap(), None);
    // a rename onto an env file there already: no record, so nothing a
    // start would move
    std::fs::write(paths.data.join("env/ann"), "Y=2\n").unwrap();
    let mut screen = App::offline(&["alice", "bob"]);
    screen.paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    screen.submit("/rename @alice ann");
    assert!(screen.entries.last().unwrap().text.contains("is there already"), "{}", screen.entries.last().unwrap().text);
    assert_eq!(paths.pending_rename().unwrap(), None);
    // a record cut or unread stops the start too
    for bad in ["alice", "alice ann bea", ""] {
        std::fs::write(paths.data.join("rename"), bad).unwrap();
        assert!(finish_rename(&paths, &app.hub).is_err(), "{bad:?}");
    }
    std::fs::remove_file(paths.data.join("rename")).unwrap();
    std::fs::create_dir(paths.data.join("rename")).unwrap();
    assert!(finish_rename(&paths, &app.hub).is_err());
    std::fs::remove_dir(paths.data.join("rename")).unwrap();
    // one left with something under both names stops the start and is
    // kept for the next, nothing moved
    paths.begin_rename("alice", "ann").unwrap();
    git(&["branch", "-m", "collab/alice", "collab/ann"]);
    assert!(finish_rename(&paths, &app.hub).unwrap_err().to_string().contains("under both @alice's and @ann's names"));
    assert_eq!(paths.pending_rename().unwrap(), Some(("alice".into(), "ann".into())));
    // while it is kept, no other rename begins over it
    screen.submit("/rename @bob cy");
    assert!(screen.entries.last().unwrap().text.contains("the rename of @alice to @ann is not finished"), "{}", screen.entries.last().unwrap().text);
    assert_eq!(paths.pending_rename().unwrap(), Some(("alice".into(), "ann".into())));
    assert!(from.exists() && paths.last_members().as_deref() == Some("alice,bob"));
    std::fs::remove_file(paths.data.join("env/ann")).unwrap();
    // so does picks it cannot read
    std::fs::rename(paths.data.join("models"), paths.data.join("models.kept")).unwrap();
    std::fs::create_dir(paths.data.join("models")).unwrap();
    assert!(finish_rename(&paths, &app.hub).is_err());
    assert_eq!(paths.pending_rename().unwrap(), Some(("alice".into(), "ann".into())));
    std::fs::remove_dir(paths.data.join("models")).unwrap();
    std::fs::rename(paths.data.join("models.kept"), paths.data.join("models")).unwrap();
    // stopped with its branch moved, nothing else (and, from the try
    // before, its worktree and env file)
    assert_eq!(finish_rename(&paths, &app.hub).unwrap(), Some(("alice".into(), "ann".into())));
    let to = paths.data.join("worktrees/ann");
    assert!(!from.exists());
    assert_eq!(std::fs::read_to_string(to.join("wip.rs")).unwrap(), "not committed");
    assert_eq!(git(&["-C", &to.to_string_lossy(), "branch", "--show-current"]).trim(), "collab/ann");
    assert_eq!(std::fs::read_to_string(paths.data.join("env/ann")).unwrap(), "X=1\n");
    assert_eq!(app.hub.read(|s| s.saved_session("ann")).unwrap(), Some(("s-1".into(), None)));
    let mut board = String::new();
    app.hub.board(&mut board).unwrap();
    assert!(board.contains(&format!("task {id} (@ann) parse")), "{board}");
    assert_eq!(paths.last_members().as_deref(), Some("ann,bob"));
    assert_eq!(paths.picks("ann"), (Some("opus".into()), Some("high".into())));
    assert_eq!(paths.picks("bob"), (None, Some("low".into())));
    // its role goes with its name
    assert_eq!(paths.roles(), [("ann".into(), "reviewer".into()), ("bob".into(), "advisor".into())]);
    // done once: the next start finds nothing to finish
    assert_eq!(paths.pending_rename().unwrap(), None);
    // stopped after all but the members and picks: those alone are left
    paths.begin_rename("ann", "bea").unwrap();
    assert_eq!(worktree::rename_tree(&paths, "ann", "bea").unwrap(), paths.data.join("worktrees/bea"));
    app.hub.rename_member("ann", "bea").unwrap();
    assert_eq!(finish_rename(&paths, &app.hub).unwrap(), Some(("ann".into(), "bea".into())));
    assert_eq!(app.hub.read(|s| s.saved_session("bea")).unwrap(), Some(("s-1".into(), None)));
    let palette = app.hub.write(|s| s.sync_member_palette(&["bob".into(), "bea".into()])).unwrap();
    assert_eq!(palette["bea"], app.member_palette["alice"]);
    assert_eq!(palette["bob"], app.member_palette["bob"]);
    assert_eq!(paths.last_members().as_deref(), Some("bea,bob"));
    assert_eq!(paths.picks("bea"), (Some("opus".into()), Some("high".into())));
    let mut log = String::new();
    app.hub.read(|s| s.query("SELECT old, new FROM renames ORDER BY id", 4000, &mut log)).unwrap();
    assert_eq!(log, "old | new\nalice | ann\nann | bea");
}

#[test]
fn a_member_not_running_moved_to_another_company_leaves_its_session() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    app.paths.make_data().unwrap();
    // as after a restart: a kept Claude Code session, no process yet
    app.agents[0].session = Some("claude-session".into());
    app.agents[0].origin = Some("before-the-group".into());
    app.hub.write(|s| s.save_session("alice", "claude-session", None)).unwrap();
    // the wrapper's openai/X runs on OpenAI, signed in, as the plan lists X
    use harness::openai::models::{self, Model};
    let home = tempfile::tempdir().unwrap();
    let listed = ["gpt-6.2-astra", "gpt-6-luna"].map(|m| Model {
        slug: m.into(),
        display_name: m.into(),
        window: None,
        priority: None,
        tiers: None,
        effort_updates: Some(false),
    });
    harness::openai::oauth::sign_in_fake(home.path());
    std::fs::write(home.path().join(models::FILE), serde_json::to_vec(&listed).unwrap()).unwrap();
    models::HOME.set(Some(home.path().to_owned()));
    app.submit("/model @alice openai/gpt-6.2-astra");
    let a = &app.agents[0];
    assert_eq!((a.session.as_deref(), a.harness), (None, harness::Kind::OpenAi));
    // nor the conversation it joined from: a move back would fork it again
    assert_eq!(a.origin, None);
    assert!(a.status == Status::NotStarted);
    assert_eq!(app.hub.write(|s| s.saved_session("alice")).unwrap(), None);
    assert!(app.entries.iter().any(|e| e.text.contains("it starts a new conversation there")));
    // a model of the same company keeps the session
    app.agents[0].session = Some("thread".into());
    app.submit("/model @alice openai/gpt-6-luna");
    assert_eq!(app.agents[0].session.as_deref(), Some("thread"));
    // a Codex thread that could not be resumed: said, and it starts as a
    // newcomer, with no turn of the old one to rewind to or ask beside
    app.agents[0].last_reply = "u1".into();
    app.agent_event(0, AgentEvent::SessionGone(String::new()));
    assert!(app.agents[0].last_reply.is_empty() && app.agents[0].turns.is_empty());
    assert!(app.entries.iter().any(|e| e.text == "@alice's session could not be continued; it starts a new one"));
    // an OpenAI member's says why
    app.agent_event(0, AgentEvent::SessionGone("no rollout of thread t9".into()));
    assert!(app.entries.iter().any(|e| e.text == "@alice's session could not be continued (no rollout of thread t9); it starts a new one"));
    assert!(app.agents[0].read_due && app.agents[0].queue.iter().any(|(_, t)| t == wake::NEWCOMER));
    models::HOME.set(None);
}

/// A stopped process keeps its place in the group until its end is
/// reported. A message that comes sooner waits for that end: a start before
/// it is refused, or the old end is taken for the new process's.
#[test]
fn a_message_right_after_a_stop_waits_for_the_old_process_to_end() {
    type Stop = fn(&mut App);
    let stops: [(&str, Stop); 4] = [
        ("a move to another endpoint", |app| app.set_model(0, "others/b/m")),
        ("/kill and /spawn", |app| {
            app.submit("/kill @alice");
            app.submit("/spawn alice");
        }),
        ("/rename", |app| app.submit("/rename @alice ann")),
        // a rewind leaves the member idle until that end
        ("a rewind's stop", |app| app.agents[0].kill()),
    ];
    for (what, stop) in stops {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::offline(&["alice"]);
        app.paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
        app.paths.make_data().unwrap();
        let a = &mut app.agents[0];
        (a.model, a.harness, a.status) = (Some("others/a/m".into()), harness::Kind::Others, Status::Idle);
        a.run_on(Box::new(Suggests(Default::default())));
        stop(&mut app);
        assert!(app.agents[0].ending, "{what} did not stop it");
        app.tell(0, 0, "Go on.".into());
        assert_eq!(app.agents[0].queue, [(0, "Go on.".to_owned())], "{what}: it did not wait for the old process");
        // the old one's last turn can end before the process does
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
        app.tell(0, 0, "Then test.".into());
        let both = [(0, "Go on.".to_owned()), (0, "Then test.".to_owned())];
        assert_eq!(app.agents[0].queue, both, "{what}: the old turn's end took what waits");
        // the old one's end sends what waits
        app.agent_event(0, AgentEvent::Exited);
        assert!(app.agents[0].queue.is_empty(), "{what}");
        assert!(app.entries.iter().any(|e| e.text.ends_with("process ended with messages waiting for it; it starts again")), "{what}");
    }
}

/// Another of the user's endpoints is another server: a member moved to
/// it starts a new conversation, as on another company's model; another
/// model on the same endpoint goes on with its conversation.
#[test]
fn a_member_moved_to_another_endpoint_starts_a_new_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    app.paths.make_data().unwrap();
    let on = |app: &mut App, model: &str, session: &str| {
        let a = &mut app.agents[0];
        (a.model, a.harness, a.session) = (Some(model.into()), harness::Kind::Others, Some(session.into()));
        app.hub.write(|s| s.save_session("alice", session, None)).unwrap();
    };
    on(&mut app, "others/a/m", "others-1");
    app.set_model(0, "others/a/m2");
    assert_eq!(app.agents[0].session.as_deref(), Some("others-1"));
    assert!(app.entries.last().unwrap().text.contains("its prompt cache starts cold"));
    // another endpoint, and back: each a new conversation
    for (from, to) in [("others/a/m2", "others/b/m"), ("others/b/m", "others/a/m")] {
        on(&mut app, from, "others-2");
        app.set_model(0, to);
        assert_eq!((app.agents[0].session.as_deref(), app.agents[0].model.as_deref()), (None, Some(to)));
        assert_eq!(app.hub.read(|s| s.saved_session("alice")).unwrap(), None);
        assert_eq!(app.entries.last().unwrap().text, format!("@alice now runs on {to}; it starts a new conversation there"));
    }
    // at work: refused with the move to another company's words
    on(&mut app, "others/a/m", "others-3");
    app.agents[0].status = Status::Working;
    app.set_model(0, "others/b/m");
    assert_eq!((app.agents[0].session.as_deref(), app.agents[0].model.as_deref()), (Some("others-3"), Some("others/a/m")));
    let refused = "could not switch @alice's model: @alice is at work: move it to another company's model once its turn ends";
    assert!(app.entries.iter().any(|e| e.text == refused));
    app.agents[0].status = Status::NotStarted;
    // a restart reads the kept pick and session apart: the move is kept
    // whole or not at all. A pick not kept goes back to A, on a new
    // conversation
    let picks = app.paths.data.join("models");
    std::fs::remove_file(&picks).unwrap();
    std::fs::create_dir(&picks).unwrap();
    app.set_model(0, "others/b/m");
    assert_eq!((app.agents[0].session.as_deref(), app.agents[0].model.as_deref()), (None, Some("others/a/m")));
    assert_eq!(app.hub.read(|s| s.saved_session("alice")).unwrap(), None);
    let said = &app.entries.last().unwrap().text;
    assert!(said.ends_with(". @alice stays on others/a/m; it starts a new conversation there"), "{said}");
    std::fs::remove_dir(&picks).unwrap();
    // B written, the old picks file not removed: B is what a restart reads,
    // so it stays on B
    let old = app.paths.data.join("picks");
    std::fs::create_dir(&old).unwrap();
    app.set_model(0, "others/b/m");
    assert!(app.entries.last().unwrap().text.starts_with("could not keep @alice's model for the next start: "));
    assert_eq!((app.agents[0].model.as_deref(), app.paths.picks("alice").0.as_deref()), (Some("others/b/m"), Some("others/b/m")));
    assert_eq!(app.agents[0].session, None);
    std::fs::remove_dir(&old).unwrap();
    // a session not forgotten: no move, A's session and pick stay
    on(&mut app, "others/a/m", "others-4");
    app.hub.write(|s| s.exec("DROP TABLE mcp_offers")).unwrap();
    app.set_model(0, "others/b/m");
    assert_eq!((app.agents[0].session.as_deref(), app.agents[0].model.as_deref()), (Some("others-4"), Some("others/a/m")));
    assert_eq!(app.hub.read(|s| s.saved_session("alice")).unwrap(), Some(("others-4".into(), None)));
    assert!(app.entries.last().unwrap().text.starts_with("could not switch @alice's model: could not forget its session: "));
}

#[test]
fn a_start_says_a_large_history_once_and_that_nothing_is_deleted() {
    // the line is the person's alone, an entry, never a group message
    assert_eq!(many_messages(crate::store::MESSAGES_WARN), None);
    let line = many_messages(crate::store::MESSAGES_WARN + 1).unwrap();
    assert_eq!(line, "The group has 100001 messages. collab deletes none of them; `collab doctor` shows the size of the database.");
}

/// An Always Allow notice of a call whose arguments hold keys: the server
/// gets them byte for byte; the stream, the terminal and the kept stream
/// show each key's body hidden. Tern draws the same entry (tsp's test).
#[test]
fn an_always_allow_notice_hides_the_keys_in_its_arguments() {
    use crate::mcp::fake::{echo, recorded, serve};
    use crate::mcp_tools::{OPENAI, check, pin, send};
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let (url, log) = serve(recorded("call_json"));
    crate::mcp_config::save(&dir, "fixture", &url, None, &[echo()]).unwrap();
    let e = echo();
    let pem = "-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEA\n-----END RSA PRIVATE KEY-----\n";
    let args = serde_json::json!({"text": pem, "auth": "Bearer eyJhbGciOi.J9eyJzdWIiOi.0xMjM0NTY3OD", "token": "ghp_0123456789abcdefABCDEF0123456789abcd"});
    let pinned = pin(&dir, "alice", OPENAI, "mcp__fixture__fixture_echo", &e.description, &e.input_schema, &args).unwrap();
    let pool = crate::mcp::procs::Pool::default();
    let reach = check(&pool, &dir, &pinned).unwrap();
    let last = || check(&pool, &dir, &pinned).map(drop);
    send(&pool, &dir, &pinned, &reach, &last, &AtomicBool::new(false), crate::mcp::TOTAL, &|| false).result.unwrap();
    // the server gets the keys as the member wrote them
    let body = log.lock().unwrap().last().unwrap().body.clone();
    assert_eq!(body, crate::mcp::call_body("fixture_echo", &args));
    assert!(String::from_utf8_lossy(&body).contains("MIIEpAIBAAKCAQEA"));

    let notice = pinned.allowed_notice(&args);
    let mut app = App::offline(&["alice"]);
    app.paths.data = disk.path().to_path_buf();
    app.agent_event(0, AgentEvent::McpNotice(notice));
    assert_eq!(
        app.entries.last().unwrap().text,
        r#"@alice: fixture · fixture_echo: Allowed by an Always Allow approval. Arguments: {"text":"-----BEGIN RSA PRIVATE KEY-----\n…[secret]\n","auth":"Bearer …[secret]","token":"ghp_…[secret]"}"#
    );
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(240, 32)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let screen = buffer_text(term.backend().buffer(), false);
    app.keep().unwrap();
    let kept = std::fs::read_to_string(disk.path().join(STREAM_FILE)).unwrap();
    for (what, text) in [("terminal", &screen), ("kept stream", &kept)] {
        assert!(text.contains("Always Allow"), "{what}: {text}");
        for body in ["MIIEpAIBAAKCAQEA", "eyJhbGciOi", "0123456789abcdef"] {
            assert!(!text.contains(body), "{what} shows {body}: {text}");
        }
    }
}

#[test]
fn the_group_check_says_once_why_the_rules_file_cannot_be_read_and_when_it_can() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    app.paths.data = dir.path().to_path_buf();
    let file = dir.path().join(crate::rules::FILE);
    let path = file.display().to_string();
    let start = app.entries.len();
    let said = |app: &App| {
        let kind = |k: Kind| {
            if k == Kind::Error {
                "error"
            } else if k == Kind::Info {
                "info"
            } else {
                "other"
            }
        };
        app.entries[start..].iter().map(|e| format!("{}: {}", kind(e.kind), e.text)).collect::<Vec<_>>()
    };
    // no file: nothing to say
    app.check_rules();
    assert_eq!(said(&app), Vec::<String>::new());
    // one line without its two | marks: said once
    std::fs::write(&file, "Bash | sed -i | Use Edit.\nBash | rm -rf Use rm -r.\n").unwrap();
    app.check_rules();
    app.check_rules();
    assert_eq!(said(&app), [format!("error: collab ignores line 2 of its rules file {path}: it needs two | marks.")]);
    // the file cannot be read: said once, however many checks
    std::fs::write(&file, b"Bash | \xff | x\n").unwrap();
    app.check_rules();
    app.check_rules();
    let unread = format!(
        "error: collab could not read its rules file {path}: line 1 is not UTF-8. collab refuses every tool call of every member until it can read this file."
    );
    assert_eq!(said(&app)[1..], [unread]);
    // read again: the person hears the refusals ended
    std::fs::write(&file, "Bash | sed -i | Use Edit.\n").unwrap();
    app.check_rules();
    app.check_rules();
    assert_eq!(said(&app)[2..], ["info: collab reads its rules file again.".to_owned()]);
}

/// A member that leaves its conversation, by /clear, a move to another
/// endpoint or a rewind's copy, leaves no job unread there: no turn would
/// read it and the cleanup would keep the session for it. Another
/// session's jobs, and a start that goes on with the same one, stay.
#[test]
fn a_member_leaving_its_conversation_leaves_no_job_unread_there() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    app.paths.make_data().unwrap();
    let unread = |app: &App, session: &str| app.hub.read(|s| (s.calls_started_in(session).unwrap().len(), s.jobs_untold(session).unwrap().len()));
    // ended with the member, one kept closed and one the store could not
    let jobs = |app: &mut App, session: &str| {
        app.hub.write(|s| {
            for id in ["b1", "b2"] {
                s.job_started(session, id, "cargo nextest run", "/tmp/x/b.log").unwrap();
            }
            assert!(s.call_done(session, "b2", "[collab] Background job b2 ended", false).unwrap());
        });
        assert_eq!(unread(app, session), (1, 1));
    };
    let on = |app: &mut App, session: &str| {
        let a = &mut app.agents[0];
        (a.model, a.harness, a.session) = (Some("others/a/m".into()), harness::Kind::Others, Some(session.into()));
        app.hub.write(|s| s.save_session("alice", session, None)).unwrap();
    };
    jobs(&mut app, "bob-1");
    // /clear
    on(&mut app, "s-1");
    jobs(&mut app, "s-1");
    app.submit("/clear");
    assert_eq!(app.agents[0].session, None);
    assert_eq!(unread(&app, "s-1"), (0, 0));
    // another endpoint
    on(&mut app, "s-2");
    jobs(&mut app, "s-2");
    app.set_model(0, "others/b/m");
    assert_eq!(app.hub.read(|s| s.saved_session("alice")).unwrap(), None);
    assert_eq!(unread(&app, "s-2"), (0, 0));
    // a rewind's copy: the new member says its session
    on(&mut app, "s-3");
    jobs(&mut app, "s-3");
    app.agent_event(0, AgentEvent::Session("s-3".into()));
    assert_eq!(unread(&app, "s-3"), (1, 1), "the same session goes on");
    app.agent_event(0, AgentEvent::Session("s-4".into()));
    assert_eq!(app.hub.read(|s| s.saved_session("alice")).unwrap(), Some(("s-4".into(), None)));
    assert_eq!(unread(&app, "s-3"), (0, 0));
    assert_eq!(unread(&app, "bob-1"), (1, 1), "another member's jobs stay");
}
