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
