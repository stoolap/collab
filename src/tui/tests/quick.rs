use super::*;
use crate::runtime::hub::{Hub, Posted, QuickCall};
use std::path::Path;
use std::sync::{Arc, Mutex};

struct Group {
    app: App,
    posts: mpsc::Receiver<Posted>,
    dir: tempfile::TempDir,
}

impl Group {
    fn new(names: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-b", "main"]);
        git(dir.path(), &["commit", "--allow-empty", "-m", "base"]);
        let mut app = App::offline(names);
        app.paths = crate::platform::paths::Paths::new(dir.path().to_owned(), dir.path().join("data"));
        app.paths.make_data().unwrap();
        let db = stoolap::Database::open(&app.paths.dsn).unwrap();
        crate::store::init_schema(&db).unwrap();
        app.hub = Arc::new(Hub::new(crate::store::Session::new(db).unwrap()).unwrap());
        app.hub.set_person(&app.opts.human);
        app.hub.set_role("writer", Some(Role::Writer));
        app.hub.set_role("advisor", Some(Role::Advisor));
        let (tx, posts) = mpsc::channel();
        app.hub.set_listener(tx);
        for a in &mut app.agents {
            a.model = Some("opus".into());
            a.run_on(Box::new(Suggests(Arc::new(Mutex::new(Vec::new())))));
            a.status = Status::Idle;
            a.last_reply = "fixture".into();
        }
        Self { app, posts, dir }
    }

    fn posts(&mut self) {
        for post in self.posts.try_iter().collect::<Vec<_>>() {
            self.app.handle(Ev::Post(post));
        }
    }

    fn end(&mut self, i: usize) {
        self.app.handle(Ev::Agent(i, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never }));
        self.tick();
    }

    fn tick(&mut self) {
        self.app.dispatch_quick();
        self.posts();
    }

    fn owner(&self, id: i64) -> Option<String> {
        self.app.hub.read(|s| s.task(id)).unwrap().unwrap().1
    }

    fn reopen(&mut self) {
        let db = self.app.hub.read(crate::store::Session::database);
        let roles = self.app.hub.roles();
        self.app.hub = Arc::new(Hub::new(crate::store::Session::new(db).unwrap()).unwrap());
        self.app.hub.set_person(&self.app.opts.human);
        self.app.hub.set_roles(roles);
        let (tx, posts) = mpsc::channel();
        self.app.hub.set_listener(tx);
        self.posts = posts;
    }
}

fn git(root: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .current_dir(root)
        .args(["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

type Local = crate::runtime::server::Local;

pub(super) struct Records(pub(super) Arc<Mutex<Vec<String>>>, pub(super) bool);

impl crate::harness::Harness for Records {
    fn quick_tasks(&self) -> bool {
        self.1
    }

    fn send(&mut self, text: &str, _: &crate::harness::Turn) -> std::io::Result<()> {
        self.0.lock().unwrap().push(text.into());
        Ok(())
    }

    fn send_question(&mut self, text: &str, turn: &crate::harness::Turn, wake: crate::runtime::hub::QuestionWake) -> std::io::Result<()> {
        wake.write_local(|| self.send(text, turn))
    }

    fn compact(&mut self) -> std::io::Result<()> {
        Ok(())
    }

    fn interrupt(&mut self) -> std::io::Result<()> {
        Ok(())
    }

    fn set_model(&mut self, _: Option<&str>) -> std::io::Result<()> {
        Ok(())
    }

    fn set_effort(&mut self, _: Option<&str>) -> std::io::Result<()> {
        Ok(())
    }

    fn set_mode(&mut self, _: &str) -> std::io::Result<()> {
        Ok(())
    }

    fn answer(&mut self, _: &str, _: crate::harness::Answer) -> std::io::Result<()> {
        Ok(())
    }

    fn kill(&mut self) {}
    fn wait(&mut self) -> bool {
        true
    }
}

fn tool(local: &mut Local, name: &str, args: serde_json::Value) -> String {
    let args = serde_json::value::to_raw_value(&args).unwrap();
    let (reply, err) = local.call(name, Some(&args), name, &std::sync::atomic::AtomicBool::new(false));
    assert!(!err, "{name}: {reply}");
    reply
}

fn add_fixture(tree: &Path, path: &str, bytes: impl AsRef<[u8]>) {
    let file = tree.join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, bytes).unwrap();
}

impl Group {
    fn connect(&self, name: &str) -> Local {
        Local::join(self.app.hub.clone(), &self.app.paths, name).unwrap()
    }

    fn start_review_fixture(&mut self, request: &str) -> (Local, Local, std::path::PathBuf) {
        self.app.sync_roster();
        self.app.hub.set_role("reviewer", Some(Role::Reviewer));
        let writer = self.connect("writer");
        let reviewer = self.connect("reviewer");
        self.app.submit(&format!("/quick {request}"));
        self.posts();
        let branch = crate::platform::git::branch("writer").to_string();
        let tree = self.app.paths.data.join("worktrees/writer");
        git(self.dir.path(), &["worktree", "add", "-b", &branch, tree.to_str().unwrap(), "main"]);
        (writer, reviewer, tree)
    }

    fn commit_review_fixture(&mut self, writer: &mut Local, tree: &Path) {
        git(tree, &["add", "."]);
        git(tree, &["commit", "--allow-empty", "-m", "Fixture change"]);
        tool(writer, "done", serde_json::json!({"id":1,"note":"Updated fixture"}));
        self.end(1);
    }

    fn merge_review_fixture(&mut self, reviewer: &mut Local) {
        tool(reviewer, "review", serde_json::json!({"id":1,"approve":true,"note":"The new text matches the request"}));
        let merged = crate::runtime::server::merge(&self.app.hub, &self.app.paths, "writer", None);
        assert!(matches!(merged, crate::runtime::server::Merged::Done { task: Some(1), .. }));
        self.end(2);
    }
}

#[test]
fn quick_review_gets_the_whole_change_and_merges_without_waking_the_advisor() {
    let mut g = Group::new(&["advisor", "writer", "reviewer"]);
    g.app.agents[2].harness = crate::harness::Kind::OpenAi;
    let received = Arc::new(Mutex::new(Vec::new()));
    g.app.agents[2].run_on(Box::new(Records(received.clone(), false)));
    let request = "Add a label.\nUse the word Apricot.";
    let (mut writer, mut reviewer, tree) = g.start_review_fixture(request);
    // Also test that an accepted `done` waits for the usual project check.
    g.app.hub.write(|s| s.add_accept(1, "$ git diff --check")).unwrap();
    add_fixture(&tree, "label.txt", "Apricot\n");
    g.commit_review_fixture(&mut writer, &tree);
    while g.app.agents[2].turns.is_empty() {
        let post = g.posts.recv_timeout(Duration::from_secs(3)).unwrap();
        g.app.handle(Ev::Post(post));
    }
    {
        let wakes = received.lock().unwrap();
        assert_eq!(wakes.len(), 1);
        let wake = &wakes[0];
        for text in ["Quick review of task 1.", crate::runtime::wake::QUICK_REVIEW, request, "diff --git a/label.txt b/label.txt", "+Apricot"] {
            assert!(wake.contains(text), "missing {text}: {wake}");
        }
    }
    assert_eq!(g.app.agents[1].turns.len(), 1);
    assert!(g.app.entries.iter().any(|e| e.text.starts_with("@writer got quick task 1: Add a label.")));
    g.merge_review_fixture(&mut reviewer);
    assert!(g.app.entries.iter().any(|e| e.text.starts_with("merged ") && e.text.contains("; quick task 1 (")));
    assert!(g.app.agents[0].turns.is_empty());
    assert!(g.app.hub.read(|s| s.report_batch()).unwrap().is_none());
    assert_eq!(std::fs::read_to_string(g.dir.path().join("label.txt")).unwrap(), "Apricot\n");
}

#[test]
fn quick_review_falls_back_for_large_guarded_binary_or_incomplete_diffs() {
    type Files<'a> = &'a [(&'a str, &'a [u8])];
    let large = "a\n".repeat(41);
    let cut = "a".repeat(401);
    let cases: &[(&str, Files<'_>)] = &[
        ("more than 40 lines", &[("label.txt", large.as_bytes())]),
        ("more than 4 files", &[("a", b"a\n"), ("b", b"b\n"), ("c", b"c\n"), ("d", b"d\n"), ("e", b"e\n")]),
        ("touches .github/workflows/", &[(".github/workflows/ci.yml", b"name: CI\n")]),
        ("a binary file", &[("fixture.bin", b"\0\x01\x02")]),
        ("the whole diff as text", &[("label.txt", cut.as_bytes())]),
        ("the whole diff as text", &[]),
    ];
    for (reason, files) in cases {
        let mut g = Group::new(&["advisor", "writer", "reviewer"]);
        let received = Arc::new(Mutex::new(Vec::new()));
        g.app.agents[2].run_on(Box::new(Records(received.clone(), false)));
        let (mut writer, mut reviewer, tree) = g.start_review_fixture("Update the fixture");
        for (path, bytes) in *files {
            add_fixture(&tree, path, bytes);
        }
        g.commit_review_fixture(&mut writer, &tree);
        assert_eq!(g.app.hub.read(|s| s.quick_kind(1)).unwrap(), Some(false), "{reason}");
        {
            let wakes = received.lock().unwrap();
            assert_eq!(wakes.len(), 1);
            let text = &wakes[0];
            assert!(!text.contains(crate::runtime::wake::QUICK_REVIEW), "{text}");
            assert!(text.contains("reviews it"), "{text}");
        }
        let notice = g.app.entries.iter().find(|e| e.text.starts_with("Task 1 needs ordinary review:")).unwrap();
        assert!(notice.text.contains(reason), "{}", notice.text);
        if *reason == "more than 40 lines" {
            tool(&mut reviewer, "review", serde_json::json!({"id":1,"approve":false,"note":"Keep it short","findings":["label.txt:1 Use one line"]}));
            g.end(2);
            add_fixture(&tree, "label.txt", "Apricot\n");
            g.commit_review_fixture(&mut writer, &tree);
            assert_eq!(g.app.hub.read(|s| s.quick_kind(1)).unwrap(), Some(false));
            let wakes = received.lock().unwrap();
            assert_eq!(wakes.len(), 2);
            assert!(!wakes[1].contains(crate::runtime::wake::QUICK_REVIEW));
            assert_eq!(g.app.entries.iter().filter(|e| e.text.starts_with("Task 1 needs ordinary review:")).count(), 1);
        }
        g.merge_review_fixture(&mut reviewer);
        assert!(g.app.entries.iter().any(|e| e.text.starts_with("merged ") && e.text.contains("; quick task 1 (")));
        assert!(g.app.agents[0].turns.is_empty());
        assert!(g.app.hub.read(|s| s.report_batch()).unwrap().is_none());
    }
}

#[test]
fn quick_review_checks_both_paths_of_a_workflow_rename() {
    for (from, to) in [(".github/workflows/ci.yml", "old-ci.yml"), ("old-ci.yml", ".github/workflows/ci.yml")] {
        let mut g = Group::new(&["advisor", "writer", "reviewer"]);
        add_fixture(g.dir.path(), from, "name: CI\n");
        git(g.dir.path(), &["add", from]);
        git(g.dir.path(), &["commit", "-m", "Base fixture"]);
        let (mut writer, _reviewer, tree) = g.start_review_fixture("Move the CI file");
        std::fs::create_dir_all(tree.join(to).parent().unwrap()).unwrap();
        git(&tree, &["mv", from, to]);
        g.commit_review_fixture(&mut writer, &tree);
        assert_eq!(g.app.hub.read(|s| s.quick_kind(1)).unwrap(), Some(false));
        assert!(g.app.entries.iter().any(|e| e.text == "Task 1 needs ordinary review: its diff touches .github/workflows/."));
    }
}

#[test]
fn quick_review_send_back_keeps_the_writer_and_the_quick_mark() {
    let mut g = Group::new(&["advisor", "writer", "reviewer"]);
    let (mut writer, mut reviewer, tree) = g.start_review_fixture("Add a label");
    add_fixture(&tree, "label.txt", "Apricot\n");
    g.commit_review_fixture(&mut writer, &tree);
    tool(&mut reviewer, "review", serde_json::json!({"id":1,"approve":false,"note":"Use a capital letter","findings":["label.txt:1 Use APPLE"]}));
    g.end(2);
    assert_eq!(g.owner(1).as_deref(), Some("writer"));
    assert_eq!(g.app.hub.read(|s| s.quick_kind(1)).unwrap(), Some(true));
    assert!(g.app.entries.iter().any(|e| e.text.contains("sent back task 1") && e.text.contains("Use a capital letter")));
    assert!(g.app.agents[1].turns[1].text.contains("Use APPLE"));
    assert!(g.app.agents[0].turns.is_empty());
}

#[test]
fn giving_back_quick_work_closes_it_for_an_advisor_or_reopens_it_without_one() {
    for has_advisor in [true, false] {
        let names: &[&str] = if has_advisor { &["advisor", "writer", "other"] } else { &["writer", "other"] };
        let mut g = Group::new(names);
        let received = Arc::new(Mutex::new(Vec::new()));
        if has_advisor {
            g.app.agents[0].run_on(Box::new(Records(received.clone(), false)));
        }
        g.app.sync_roster();
        let mut writer = g.connect("writer");
        g.app.submit("/quick Change the label.\nUse the word Apricot.");
        g.posts();
        let reply = tool(&mut writer, "drop", serde_json::json!({"id":1,"reopen":true,"note":"It also changes stored data"}));
        g.posts();
        let (status, owner, ..) = g.app.hub.read(|s| s.task(1)).unwrap().unwrap();
        if has_advisor {
            assert!(reply.contains("closed it and sent its request to @advisor"), "{reply}");
            assert_eq!(status, "dropped");
            assert_eq!(g.app.hub.read(|s| s.quick_kind(1)).unwrap(), None);
            assert!(g.app.hub.read(|s| s.idle_tasks(i64::MAX)).unwrap().is_empty());
            assert!(g.app.hub.read(|s| s.report_batch()).unwrap().is_none());
            assert!(g.app.agents[2].turns.is_empty());
            let mut advisor = g.connect("advisor");
            {
                let wakes = received.lock().unwrap();
                assert_eq!(wakes.len(), 1);
                let turn = &wakes[0];
                for text in ["Handle its request as an ordinary request.", "It also changes stored data", "Use the word Apricot."] {
                    assert!(turn.contains(text), "missing {text}: {turn}");
                }
            }
            tool(&mut advisor, "task", serde_json::json!({"title":"Change the stored label","accept":["Keep both labels readable"]}));
            assert_eq!(g.app.hub.read(|s| s.task(1)).unwrap().unwrap().0, "dropped");
            assert_eq!(g.app.hub.read(|s| s.accept(2)).unwrap(), "Keep both labels readable");
        } else {
            assert!(reply.contains("open for ordinary work"), "{reply}");
            assert_eq!((status.as_str(), owner), ("open", None));
            assert_eq!(g.app.hub.read(|s| s.quick_kind(1)).unwrap(), None);
            let mut other = g.connect("other");
            tool(&mut other, "claim", serde_json::json!({"id":1}));
            assert_eq!(g.owner(1).as_deref(), Some("other"));
        }
    }
}

#[test]
fn a_quick_return_with_a_failed_notice_leaves_the_task_with_the_writer() {
    let mut g = Group::new(&["advisor", "writer"]);
    g.app.sync_roster();
    let mut writer = g.connect("writer");
    g.app.submit("/quick Change the label.");
    let db = g.app.hub.read(crate::store::Session::database);
    let next = db.query_one::<i64, _>("SELECT MAX(id) + 1 FROM messages", ()).unwrap();
    // Reserve the hub's next notice id, so the notice INSERT must fail.
    db.execute("INSERT INTO messages (id, author, kind, body) VALUES ($1, 'fixture', 'say', 'Reserved id')", (next,)).unwrap();
    let args = serde_json::value::to_raw_value(&serde_json::json!({"id":1,"reopen":true,"note":"Stored data"})).unwrap();
    let (reply, err) = writer.call("drop", Some(&args), "drop", &std::sync::atomic::AtomicBool::new(false));
    assert!(err && reply.contains("database error"), "{reply}");
    assert_eq!(g.owner(1).as_deref(), Some("writer"));
    assert_eq!(g.app.hub.read(|s| s.quick_kind(1)).unwrap(), Some(true));
    let deliveries = g.app.hub.read(|s| s.question_deliveries()).unwrap();
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0].member, "writer");
    let post = g.posts.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!(post.about.step.as_deref(), Some(crate::store::QUICK_TAKEN));
    assert!(g.posts.try_recv().is_err());
}

#[test]
fn a_quick_return_survives_restart_and_never_repeats_an_uncertain_write() {
    for writing in [false, true] {
        let mut g = Group::new(&["advisor", "writer", "other"]);
        let received = Arc::new(Mutex::new(Vec::new()));
        g.app.agents[0].run_on(Box::new(Records(received.clone(), false)));
        g.app.sync_roster();
        let mut writer = g.connect("writer");
        g.app.submit("/quick Change the label.\nUse the word Apricot.");
        let source = g.app.hub.read(|s| s.question_deliveries()).unwrap()[0].id;
        g.posts();
        tool(&mut writer, "drop", serde_json::json!({"id":1,"reopen":true,"note":"It changes stored data"}));
        let deliveries = g.app.hub.read(|s| s.question_deliveries()).unwrap();
        assert_eq!(deliveries.len(), 1);
        let id = deliveries[0].id;
        assert_eq!(deliveries[0].step.as_deref(), Some(crate::store::DROP_QUICK));
        if writing {
            let wake = crate::runtime::hub::QuestionWake::new(&g.app.hub, "advisor", vec![id]);
            assert!(wake.begin().unwrap());
        }
        g.reopen();
        let mut told = Vec::new();
        g.app.recover_question_answers(&mut told);
        let mut advisor = g.connect("advisor");
        let expected = ["It changes stored data".to_owned(), format!("#{source} {}", g.app.opts.human), "Use the word Apricot.".to_owned()];
        if writing {
            assert!(told.is_empty());
            let (read, err) = advisor.call("read", None, "read", &std::sync::atomic::AtomicBool::new(false));
            assert!(!err, "{read}");
            assert!(read.contains(&format!("#{id} collab [drop]")), "{read}");
            for needle in &expected {
                assert!(read.contains(needle), "missing {needle}: {read}");
            }
        } else {
            assert_eq!(told.len(), 1);
            let (to, about, text) = told.pop().unwrap();
            assert_eq!((to.as_str(), about), ("advisor", id));
            g.app.tell(0, about, text);
            {
                let wakes = received.lock().unwrap();
                assert_eq!(wakes.len(), 1);
                for needle in &expected {
                    assert!(wakes[0].contains(needle), "missing {needle}: {}", wakes[0]);
                }
            }
            tool(&mut advisor, "task", serde_json::json!({"title":"Change the saved label","accept":["Keep both labels readable"]}));
            assert!(g.app.hub.read(|s| s.task(2)).unwrap().is_some());
            assert!(g.app.hub.read(|s| s.task(3)).unwrap().is_none());
        }
        assert_eq!(received.lock().unwrap().len(), usize::from(!writing));
        assert_eq!(g.app.hub.read(|s| s.task(1)).unwrap().unwrap().0, "dropped");
        assert!(g.app.hub.read(|s| s.report_batch()).unwrap().is_none());
        assert!(g.app.agents[2].turns.is_empty());
        g.app.recover_question_answers(&mut told);
        assert!(told.is_empty());
    }
}

#[test]
fn a_quick_return_uses_the_drop_row_in_each_front_end_even_with_an_unknown_step() {
    let mut app = app();
    let body = "@alice gave quick task 1 back: It changes stored data";
    let row = app.entry(SYSTEM, None, Kind::Notice, body.into(), String::new());
    app.entries[row].topic = "drop".into();
    for (tern, browser) in [(false, false), (true, false), (true, true)] {
        app.tern = tern;
        app.surface.browser = browser;
        let mut render = |step: &str| {
            app.entries[row].about.step = Some(step.into());
            if tern {
                app.view().regions()[0].unwrap().to_json().to_string()
            } else {
                let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 25)).unwrap();
                term.draw(|f| app.draw(f)).unwrap();
                buffer_text(term.backend().buffer(), false)
            }
        };
        let old = render("drop.drop");
        assert!(old.contains(body), "{old}");
        assert_eq!(render(crate::store::DROP_QUICK), old);
        assert_eq!(render("drop.unknown"), old);
    }
}

#[test]
fn quick_command_assigns_at_birth_and_wakes_only_the_writer_with_the_full_request() {
    let mut g = Group::new(&["advisor", "writer"]);
    let text = format!("Change one CSS color.\n{}", "More details. ".repeat(100));
    g.app.agents[1].auto_effort = true;
    g.app.submit(&format!("/quick {text}"));
    assert_eq!(g.owner(1).as_deref(), Some("writer"));
    assert_eq!(g.app.hub.read(|s| s.task(1)).unwrap().unwrap().2, "Change one CSS color.");
    g.posts();
    assert!(g.app.agents[0].turns.is_empty());
    let turn = &g.app.agents[1].turns[0].text;
    for part in ["Quick task 1.", "Run the related check.", "Rebase your branch", "`reopen: true`", "Call `done` with one line.", text.trim()] {
        assert!(turn.contains(part), "missing {part}: {turn}");
    }
    assert!(!turn.contains("Your read") && !turn.contains("Call `read`"));
    assert_eq!(g.app.agents[1].effort.as_deref(), Some("low"));
    assert!(help_commands().flat_map(|(_, commands)| commands).any(|(cmd, _)| cmd == "/quick text"));
}

#[test]
fn quick_waits_for_the_first_writer_to_finish_not_the_idle_advisor() {
    let mut g = Group::new(&["advisor", "writer", "other"]);
    g.app.hub.set_role("other", Some(Role::Writer));
    for a in &mut g.app.agents[1..] {
        a.status = Status::Working;
        a.begin_turn();
    }
    g.app.submit("/quick Fix the typo");
    assert_eq!(g.owner(1), None);
    assert_eq!(g.app.hub.read(|s| s.idle_tasks(i64::MAX)).unwrap(), []);
    g.posts();
    g.end(2);
    assert_eq!(g.owner(1).as_deref(), Some("other"));
    assert!(g.app.agents[0].turns.is_empty() && g.app.agents[1].turns.is_empty());
    assert!(g.app.agents[2].turns[0].text.contains("Fix the typo"));
    assert!(g.app.entries.iter().any(|e| e.text.starts_with("@other got quick task 1: Fix the typo")));
}

#[test]
fn a_queued_quick_task_respects_a_later_wait_and_subtask() {
    let mut g = Group::new(&["writer"]);
    g.app.agents[0].status = Status::Working;
    g.app.agents[0].begin_turn();
    g.app.submit("/quick Fix the typo");
    g.app.hub.write(|s| s.add_task(100, "Dependency", "advisor", None, None)).unwrap();
    let author = g.app.opts.human.clone();
    let wait = crate::store::TaskWait::Task(100);
    assert!(g.app.hub.change_task_wait(1, &author, Some(wait), i64::MAX, Some("writer"), || false).unwrap().unwrap());
    g.end(0);
    assert_eq!(g.owner(1), None);
    g.app.hub.write(|s| s.add_task(101, "Subtask", "advisor", Some(1), None)).unwrap();
    assert!(g.app.hub.change_task_wait(1, &author, None, i64::MAX, Some("writer"), || false).unwrap().unwrap());
    g.tick();
    assert_eq!(g.owner(1), None);
    assert!(g.app.agents[0].turns.is_empty());
    g.app.hub.write(|s| assert!(s.drop_task(101, "advisor", "Not needed", &mut String::new()).unwrap().is_none()));
    g.tick();
    assert_eq!(g.owner(1).as_deref(), Some("writer"));
    assert!(g.app.agents[0].turns[0].text.contains("Fix the typo"));
}

#[test]
fn quick_does_not_use_a_writer_with_unmerged_commits_or_another_task() {
    let mut g = Group::new(&["writer"]);
    let branch = crate::platform::git::branch("writer").to_string();
    git(g.dir.path(), &["switch", "-c", &branch]);
    git(g.dir.path(), &["commit", "--allow-empty", "-m", "work on something else"]);
    git(g.dir.path(), &["switch", "main"]);
    g.app.submit("/quick Fix the typo");
    assert_eq!(g.owner(1), None);
    git(g.dir.path(), &["merge", "--ff-only", &branch]);
    let mut title = String::new();
    g.app.hub.write(|s| {
        s.add_task(100, "Earlier work", "advisor", None, None).unwrap();
        s.claim(100, "writer", &mut title).unwrap();
        s.done(100, "writer", Some("Done"), Some("advisor"), &mut title).unwrap();
    });
    g.tick();
    assert_eq!(g.owner(1), None);
    assert!(g.app.agents[0].turns.is_empty());
}

#[test]
fn quick_survives_a_restart_with_its_writer_and_recovers_an_unsent_wake() {
    let mut g = Group::new(&["writer"]);
    g.app.submit("/quick One writer is enough");
    let mut told = Vec::new();
    g.reopen();
    g.app.recover_question_answers(&mut told);
    assert_eq!(g.owner(1).as_deref(), Some("writer"));
    assert_eq!(g.app.hub.read(|s| s.member_effort("writer")).unwrap(), Some((1, "low")));
    assert_eq!(told.len(), 1);
    assert_eq!(&told[0].0, "writer");
    assert!(told[0].2.contains("One writer is enough"));
}

#[test]
fn a_quick_wake_interrupted_during_its_write_is_not_sent_again_on_restart() {
    let mut g = Group::new(&["writer"]);
    g.app.submit("/quick Fix the typo");
    let post = g.posts.recv_timeout(Duration::from_secs(1)).unwrap();
    let wake = crate::runtime::hub::QuestionWake::new(&g.app.hub, "writer", vec![post.id]);
    assert!(wake.begin().unwrap());
    drop(wake);
    let mut told = Vec::new();
    g.app.recover_question_answers(&mut told);
    assert!(told.is_empty());
    assert_eq!(g.owner(1).as_deref(), Some("writer"));
    let notice = g.posts.recv_timeout(Duration::from_secs(1)).unwrap();
    assert!(notice.body.contains("Delivery of quick task 1 to @writer is uncertain"));
    g.app.recover_question_answers(&mut told);
    assert!(told.is_empty() && g.posts.try_recv().is_err());
}

#[test]
fn quick_without_a_managed_member_reverts_to_an_ordinary_open_task() {
    let mut g = Group::new(&[]);
    let _external = crate::runtime::server::Local::join(g.app.hub.clone(), &g.app.paths, "external").unwrap();
    g.app.submit("/quick Fix the typo");
    assert_eq!(g.owner(1), None);
    assert_eq!(g.app.hub.read(|s| s.idle_tasks(i64::MAX)).unwrap(), [(1, "Fix the typo".to_owned(), false)]);
}

#[test]
fn quick_tool_commits_with_an_owner_and_uses_the_explicit_effort() {
    let mut g = Group::new(&["advisor", "writer"]);
    let (calls, pending) = mpsc::channel::<QuickCall>();
    g.app.hub.set_quick_calls(calls);
    let mut local = crate::runtime::server::Local::join(g.app.hub.clone(), &g.app.paths, "advisor").unwrap();
    let args = serde_json::value::to_raw_value(&serde_json::json!({"title":"Fix the typo","quick":true,"accept":["effort: medium"]})).unwrap();
    std::thread::scope(|s| {
        let caller = s.spawn(|| local.call("task", Some(&args), "quick", &std::sync::atomic::AtomicBool::new(false)));
        g.app.handle(Ev::Quick(pending.recv_timeout(Duration::from_secs(2)).unwrap()));
        let (text, err) = caller.join().unwrap();
        assert!(!err, "{text}");
    });
    assert_eq!(g.owner(1).as_deref(), Some("writer"));
    assert_eq!(g.app.hub.read(|s| s.member_effort("writer")).unwrap(), Some((1, "medium")));
}

#[test]
fn a_quick_task_that_follows_one_names_it_in_its_notice_and_wake() {
    let mut g = Group::new(&["advisor", "writer"]);
    g.app.hub.write(|s| s.add_task(1, "Parser", "robin", None, None)).unwrap();
    g.reopen();
    let head = hub::quick_ahead(g.dir.path(), &|| false);
    let quick = |follows| {
        let writer = ["writer".to_owned()];
        let task =
            hub::QuickTask { title: "Fix the typo".into(), author: "robin".into(), accept: String::new(), parent: None, follows, seen: i64::MAX, source: None };
        g.app.hub.add_quick(task, &writer, &writer, head.as_deref(), || false)
    };
    assert_eq!(quick(Some(9)), Err("There is no task 9.".into()));
    assert_eq!(quick(Some(1)), Ok(Some(2)));
    let post = g.posts.try_recv().unwrap();
    assert_eq!(post.body, "@writer got quick task 2 (follows 1): Fix the typo");
    g.app.handle(Ev::Post(post));
    let turn = &g.app.agents[1].turns[0].text;
    let line = "\nThis task follows task 1: Parser. `query` shows the note and the messages of task 1.\n\nRequest:\nFix the typo";
    assert!(turn.contains(&format!("Call `done` with one line.{line}")), "{turn}");
}

#[test]
fn an_advisor_wake_offers_quick_only_with_the_current_tool_field() {
    use crate::runtime::wake::ADVISOR_ACTION;
    for (queued, quick_field) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut g = Group::new(&["advisor"]);
        g.app.hub.set_roster(vec!["advisor".into()]);
        let turns = Arc::new(Mutex::new(Vec::new()));
        g.app.agents[0].run_on(Box::new(Records(turns.clone(), quick_field && !queued)));
        if queued {
            g.app.agents[0].status = Status::Working;
        }
        let source = "Fix the spelling in the heading.";
        g.app.hub.post(&g.app.opts.human, "say", source).unwrap();
        g.posts();
        if queued {
            assert!(turns.lock().unwrap().is_empty());
            assert!(g.app.agents[0].queue[0].1.contains(ADVISOR_ACTION));
            g.app.agents[0].run_on(Box::new(Records(turns.clone(), quick_field)));
            g.end(0);
        }
        let turns = turns.lock().unwrap();
        assert_eq!(turns.len(), 1, "{turns:?}");
        let text = &turns[0];
        assert_eq!(text.matches(source).count(), 1, "{text}");
        assert_eq!(text.contains(ADVISOR_ACTION), !quick_field, "{text}");
        assert_eq!(text.contains("call `task` once with `quick: true` and `from` set to that message number."), quick_field, "{text}");
        assert_eq!(text.contains("Do not post an answer for that request."), quick_field, "{text}");
    }
}

#[test]
fn quick_tool_keeps_the_full_source_for_immediate_queued_and_recovered_wakes() {
    for queued in [false, true] {
        let mut g = Group::new(&["advisor", "writer"]);
        if queued {
            g.app.agents[1].status = Status::Working;
            g.app.agents[1].begin_turn();
        }
        let human = g.app.opts.human.clone();
        let source = "Use #455ACC in web/style.css.\nOnly change the header.\n[image: /trial/header.png (open it with Read)]";
        let id = g.app.hub.post(&human, "say", source).unwrap();
        assert_eq!(g.posts.try_recv().unwrap().id, id);
        let mut local = crate::runtime::server::Local::join(g.app.hub.clone(), &g.app.paths, "advisor").unwrap();
        let stop = std::sync::atomic::AtomicBool::new(false);
        assert!(!local.call("read", None, "read", &stop).1);
        local.kept(true);
        let (calls, pending) = mpsc::channel();
        g.app.hub.set_quick_calls(calls);
        let args = serde_json::value::to_raw_value(&serde_json::json!({"title":"Change the color","quick":true,"from":id})).unwrap();
        std::thread::scope(|s| {
            let caller = s.spawn(|| local.call("task", Some(&args), "quick", &stop));
            g.app.handle(Ev::Quick(pending.recv_timeout(Duration::from_secs(2)).unwrap()));
            let (text, err) = caller.join().unwrap();
            assert!(!err, "{text}");
        });
        assert_eq!(g.owner(1).as_deref(), (!queued).then_some("writer"));
        g.app.hub.unpost(id, &human).unwrap();
        assert!(g.app.hub.read(|s| s.message_at(id)).unwrap().is_none());
        if queued {
            g.reopen();
            g.app.agents[1].status = Status::Idle;
            g.app.dispatch_quick();
        }
        let post = g.posts.try_iter().find(|post| post.about.step.as_deref() == Some(crate::store::QUICK_TAKEN)).unwrap();
        g.reopen();
        let mut told = Vec::new();
        g.app.recover_question_answers(&mut told);
        assert_eq!(told.len(), 1);
        let text = &told[0].2;
        assert!(text.contains(&format!("#{id} {human}\n{source}")), "{text}");
        assert!(text.contains("The source has an image."), "{text}");
        g.app.handle(Ev::Post(post));
        assert_eq!(&g.app.agents[1].turns[0].text, text);
    }
}

#[test]
fn a_long_quick_source_is_cut_at_a_utf8_boundary_and_the_full_message_stays_readable() {
    let mut g = Group::new(&["writer"]);
    let head = format!("Change the color.\n{}", "x".repeat(3_999 - "Change the color.\n".len()));
    let source = format!("{head}ğTail");
    g.app.submit(&format!("/quick {source}"));
    let notice = g.posts.try_recv().unwrap();
    assert!(notice.body.ends_with(&source));
    let before = notice.id + 1;
    g.app.handle(Ev::Post(notice));
    let text = &g.app.agents[0].turns[0].text;
    assert!(text.contains(&format!("{head}\nSource cut. Use `read` with `before: {before}`")));
    assert!(!text.contains("ğTail"));
    let mut local = crate::runtime::server::Local::join(g.app.hub.clone(), &g.app.paths, "writer").unwrap();
    let args = serde_json::value::to_raw_value(&serde_json::json!({"before":before})).unwrap();
    let (read, err) = local.call("read", Some(&args), "read", &std::sync::atomic::AtomicBool::new(false));
    assert!(!err && read.contains(&source));
}

#[test]
fn dropping_a_stopped_quick_task_retires_its_held_wake_before_resume_or_restart() {
    for restarted in [false, true] {
        let mut g = Group::new(&["writer"]);
        g.app.submit("/quick Fix the typo");
        let id = g.app.hub.read(|s| s.question_deliveries()).unwrap()[0].id;
        g.app.submit("/stop @all");
        g.posts();
        assert!(g.app.held.iter().any(|(_, id2, _)| *id2 == id));
        g.app.submit("/task-drop 1 cancelled");
        assert_eq!(g.app.hub.read(|s| s.task(1)).unwrap().unwrap().0, "dropped");
        assert!(g.app.hub.read(|s| s.question_deliveries()).unwrap().is_empty());
        let transport = crate::runtime::hub::QuestionWake::new(&g.app.hub, "writer", vec![id]);
        assert!(!transport.begin().unwrap());
        if restarted {
            g.reopen();
            let mut held = std::mem::take(&mut g.app.held);
            g.app.recover_question_answers(&mut held);
            assert!(held.is_empty());
        }
        g.app.submit("/resume");
        assert!(!g.app.agents[0].turns.iter().any(|t| t.text.contains("Quick task 1.")));
    }
}

#[test]
fn the_user_can_reopen_and_assign_a_quick_task_on_the_normal_board() {
    let mut g = Group::new(&["writer"]);
    g.app.submit("/quick Fix the typo");
    assert_eq!(g.owner(1).as_deref(), Some("writer"));
    g.app.submit("/task-reopen 1 put this back on the board");
    assert_eq!(g.app.hub.read(|s| s.idle_tasks(i64::MAX)).unwrap(), [(1, "Fix the typo".into(), false)]);
    assert!(g.app.hub.read(|s| s.question_deliveries()).unwrap().is_empty());
    g.app.submit("/assign 1 @writer");
    assert_eq!(g.owner(1).as_deref(), Some("writer"));
    g.posts();
    assert!(!g.app.agents[0].turns.iter().any(|t| t.text.contains("Quick task 1.")));
}

#[test]
fn stop_prevents_a_queued_quick_task_from_starting_and_interrupts_a_running_one() {
    let mut g = Group::new(&["writer"]);
    g.app.agents[0].status = Status::Working;
    g.app.agents[0].begin_turn();
    g.app.submit("/quick Fix the typo");
    g.app.submit("/stop @all");
    g.end(0);
    assert_eq!(g.owner(1), None);
    assert!(g.app.agents[0].turns.is_empty());
    g.app.submit("/resume");
    g.tick();
    assert!(g.app.agents[0].status == Status::Working);
    g.app.submit("/stop @writer");
    assert!(g.app.agents[0].stopped);
    assert_eq!(g.owner(1).as_deref(), Some("writer"));
}

#[test]
fn stop_cancels_the_quick_branch_probe_and_a_tool_waiting_for_the_app() {
    let mut g = Group::new(&["advisor", "writer"]);
    let (tx, events) = mpsc::channel();
    g.app.tx = Some(tx);
    g.app.submit("/quick Stopped before the probe could take effect");
    let event = events.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(matches!(event, Ev::QuickReady(..)));
    g.app.submit("/stop @all");
    g.app.handle(event);
    assert!(g.app.hub.read(|s| s.task(1)).unwrap().is_none());

    let (calls, pending) = mpsc::channel::<QuickCall>();
    g.app.hub.set_quick_calls(calls);
    let mut local = crate::runtime::server::Local::join(g.app.hub.clone(), &g.app.paths, "advisor").unwrap();
    let args = serde_json::value::to_raw_value(&serde_json::json!({"title":"Another stopped request","quick":true})).unwrap();
    std::thread::scope(|s| {
        let caller = s.spawn(|| local.call("task", Some(&args), "quick", &std::sync::atomic::AtomicBool::new(false)));
        let call = pending.recv_timeout(Duration::from_secs(2)).unwrap();
        g.app.submit("/stop @advisor");
        let (text, err) = caller.join().unwrap();
        assert!(err && text.contains("Stopped"), "{text}");
        g.app.handle(Ev::Quick(call));
    });
    assert!(g.app.hub.read(|s| s.task(1)).unwrap().is_none());
}

/// A pipe in Git's configuration holds the branch query until it is opened.
#[cfg(unix)]
#[test]
fn the_quick_branch_query_waits_for_a_slow_git_and_ends_at_stop() {
    let g = Group::new(&["writer"]);
    let root = g.dir.path();
    git(root, &["branch", "collab/writer"]);
    let (config, pipe) = (root.join(".git/config"), root.join("held"));
    assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    let free = std::fs::read_to_string(&config).unwrap();
    let held = format!("{free}[include]\n\tpath = {}\n", pipe.display());

    std::fs::write(&config, &held).unwrap();
    let started = Instant::now();
    let stopped = crate::runtime::hub::quick_ahead(root, &|| started.elapsed() > Duration::from_millis(300));
    assert_eq!(stopped, None);
    let took = started.elapsed();
    assert!(took > Duration::from_millis(300) && took < Duration::from_secs(2), "{took:?}");

    std::thread::scope(|s| {
        let query = s.spawn(|| crate::runtime::hub::quick_ahead(root, &|| false));
        let started = Instant::now();
        // This open never waits. It fails until Git has the pipe open.
        let mut open = std::fs::OpenOptions::new();
        std::os::unix::fs::OpenOptionsExt::custom_flags(open.write(true), libc::O_NONBLOCK);
        let writer = loop {
            match open.open(&pipe) {
                Ok(writer) => break writer,
                Err(e) => assert!(e.raw_os_error() == Some(libc::ENXIO) && started.elapsed() < Duration::from_secs(4), "Git did not open the pipe: {e}"),
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        std::thread::sleep(Duration::from_millis(600).saturating_sub(started.elapsed()));
        assert!(!query.is_finished(), "the pipe did not hold Git");
        std::fs::write(&config, &free).unwrap();
        drop(writer);
        assert_eq!(query.join().unwrap().as_deref(), Some(""));
    });
}

#[test]
fn quick_skips_saved_native_prompts_without_the_quick_rule() {
    let mut g = Group::new(&["writer", "other"]);
    g.app.agents[0].harness = harness::Kind::OpenAi;
    g.app.agents[0].session = Some("old".into());
    g.app.hub.write(|s| s.prompt_set("old", "Read before you decide.", None)).unwrap();
    g.app.submit("/quick Fix the typo");
    assert_eq!(g.owner(1).as_deref(), Some("other"));
    g.app.agents[1].removed = true;
    g.app.submit("/quick Fix a second typo");
    assert_eq!(g.owner(2), None);
    assert_eq!(g.app.hub.read(|s| s.idle_tasks(i64::MAX)).unwrap(), [(2, "Fix a second typo".to_owned(), false)]);
}
