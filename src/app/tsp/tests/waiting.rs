//! My messages keeps what waits for the person's decision on top: a plan
//! to approve, a task only they review and a question a task waits on.

use super::*;
use crate::runtime::hub::SYSTEM;
use crate::store::{About, TaskWait};

/// Posts `body` as `author` through the hub and draws it: its entry.
fn post(app: &mut App, author: &str, kind: &str, body: &str, about: About) -> usize {
    let id = app.hub.post_about(author, kind, body, &about).unwrap();
    let mentions = vec![app.opts.human.clone()];
    app.posted(crate::app::Posted { id, author: author.into(), kind: kind.into(), body: body.into(), mentions, about });
    app.entries.iter().rposition(|e| e.post == id).unwrap()
}

/// A plan that waits for approval, a task only the person reviews and a
/// question task 8 waits on, oldest first, then `more` ordinary
/// conversations: the entries of the three, in that order. The task ids
/// are apart from the posts', which /review would take first.
fn waiting_scene(more: usize) -> (App, [usize; 3]) {
    let (mut app, id) = reviewed_plan();
    let human = app.opts.human.clone();
    app.hub.set_person(&human);
    let plan = app.entries.iter().position(|e| e.post == id).unwrap();
    app.hub
        .write(|s| {
            let mut t = String::new();
            s.add_task(7, "Lexer", "alice", None, None)?;
            s.claim(7, "alice", &mut t)?;
            s.done(7, "alice", Some("x"), Some(&human), &mut t).map(drop)
        })
        .unwrap();
    let about = About { whom: Some(human.clone()), ..About::of("alice", Some(7), Some("done.review")) };
    let review = post(&mut app, SYSTEM, "done", &format!("@alice finished task 7 (x); @{human} reviews it"), about);
    app.reviews = in_review(&app.hub, &app.paths.root);
    let question = post(&mut app, "bob", "question", &format!("@{human} Should the check run first?"), About::default());
    let asked = app.entries[question].post;
    app.hub
        .write(|s| {
            s.add_task(8, "Check", "bob", None, None)?;
            s.set_task_wait(8, TaskWait::Reply(asked))
        })
        .unwrap();
    for n in 0..more {
        post(&mut app, "bob", "say", &format!("@{human} Note {n}."), About::default());
    }
    (app, [plan, review, question])
}

#[test]
fn decisions_that_wait_for_the_person_stay_on_top_of_my_messages() {
    let (mut app, [plan, review, question]) = waiting_scene(60);
    // a later post in the plan's conversation keeps one row, the plan's
    let human = app.opts.human.clone();
    let id = app.entries[plan].post;
    post(&mut app, "bob", "say", &format!("@{human} re://{id} One more detail."), About::default());
    let top = |app: &App| app.inbox().into_iter().take(4).map(|r| (r.0, r.2, r.3, r.4)).collect::<Vec<_>>();
    let before = top(&app);
    let waits: Vec<_> = before.iter().map(|r| (r.0, r.3)).collect();
    assert_eq!(waits[..3], [(question, Some("needs answer")), (review, Some("needs review")), (plan, Some("needs approval"))], "{before:?}");
    assert_eq!(waits[3].1, None, "{before:?}");
    assert_eq!(before[2].1, "1. Test the lexer.");
    assert_eq!(app.inbox().iter().filter(|r| app.thread(plan).contains(&r.0)).count(), 1);
    assert_eq!(app.inbox().len(), MEMBER_SHOWN);
    // opened and left, each keeps its place and its wait; only the dot goes
    for i in [plan, review, question] {
        app.panel = Some((Panel::Inbox, 0));
        app.read(Some(i));
        app.read(None);
    }
    let after = top(&app);
    assert_eq!(after.iter().map(|r| (r.0, r.3)).collect::<Vec<_>>(), waits);
    assert!(after[..3].iter().all(|r| !r.2), "{after:?}");
}

#[test]
fn both_lists_say_what_a_row_waits_for_in_place_of_new() {
    let (mut app, [plan, ..]) = waiting_scene(1);
    app.panel = Some((Panel::Inbox, 0));
    app.read(Some(plan));
    app.read(None);
    let list = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
    for wait in ["needs answer", "needs review", "needs approval"] {
        assert_eq!(list.matches(&format!(r#"{{"t":"{wait}","s":"warning"}}"#)).count(), 1, "{wait}: {list}");
    }
    // the one ordinary row unread, as before
    assert_eq!(list.matches(r#"{"t":"new","s":"warning"}"#).count(), 1, "{list}");
    app.tern = false;
    let app = TerminalApp::new(app);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let text = super::super::super::buffer_text(term.backend().buffer(), false);
    let heads: Vec<&str> = text.lines().filter(|l| l.contains("  needs ") || l.contains("  new ·")).map(str::trim).collect();
    assert_eq!(heads.len(), 4, "{text}");
    assert!(heads[0].contains("@bob · question  needs answer · "), "{heads:?}");
    assert!(heads[1].contains("needs review · "), "{heads:?}");
    // read now, its dot gone, and still waiting
    assert!(heads[2].contains("@alice · plan") && heads[2].contains("needs approval · ") && !heads[2].contains('●'), "{heads:?}");
    assert!(heads[3].contains("● @bob · say  new · "), "{heads:?}");
}

/// My messages with the three decisions on top, then one unread and one
/// read conversation: in a Tern pane, or with COLLAB_INBOX_TERM in a
/// terminal, for 12 s.
#[test]
#[ignore = "capture in Tern or a terminal"]
fn waiting_inbox_fixture() {
    let (mut app, _) = waiting_scene(2);
    let read = app.entries.len() - 2;
    app.panel = Some((Panel::Inbox, 0));
    app.read(Some(read));
    app.read(None);
    app.panel = Some((Panel::Inbox, 0));
    if std::env::var_os("COLLAB_INBOX_TERM").is_some() {
        app.tern = false;
        let app = TerminalApp::new(app);
        crossterm::execute!(std::io::stdout(), crossterm::terminal::EnterAlternateScreen).unwrap();
        let mut term = ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(std::io::stdout())).unwrap();
        term.clear().unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        std::thread::sleep(Duration::from_secs(12));
        crossterm::execute!(std::io::stdout(), crossterm::terminal::LeaveAlternateScreen).unwrap();
        return;
    }
    let mut session = connect().expect("run in a Tern pane");
    let sf = session.open(SurfaceOptions::inline().title("My messages").role("omp.session")).unwrap();
    session.stylesheet(sf, "collab", Some(SHEET)).unwrap();
    app.surface.cols = session.caps().cols;
    session.render(sf, app.view()).unwrap();
    while let Ok(Some(event)) = session.next(Some(Duration::from_secs(12))) {
        if let Input::Msg(msg, _) = event {
            app.on_msg(msg);
        }
        app.surface.cols = session.caps().cols;
        session.render(sf, app.view()).unwrap();
    }
}

/// The members the Web member bar marks as waiting for the person.
fn bar_waiting(app: &App) -> Vec<String> {
    let mut board = String::new();
    app.hub.board(&mut board).unwrap();
    let bar = app.member_bar(&board, None).to_json();
    bar["c"].as_array().unwrap().iter().filter(|card| card["p"]["waiting"] == true).map(|card| card["p"]["ref"].as_str().unwrap().to_owned()).collect()
}

#[test]
fn the_web_member_bar_marks_each_member_that_waits_for_a_decision() {
    // alice's plan and her task 7 wait for the person; task 8 waits on bob's question
    let (mut app, [plan, _, question]) = waiting_scene(0);
    let human = app.opts.human.clone();
    assert_eq!(bar_waiting(&app), ["alice", "bob"]);
    app.on_msg(Msg::PlanApprove(app.entries[plan].serial));
    assert_eq!(bar_waiting(&app), ["alice", "bob"], "her task still waits for the review");
    assert!(app.hub.write(|s| s.review(7, true, "good")).unwrap());
    app.reviews = in_review(&app.hub, &app.paths.root);
    assert_eq!(bar_waiting(&app), ["bob"]);
    // answered, bob's question is an ordinary one
    let asked = app.entries[question].post;
    let body = format!("@bob re://{asked} Yes, first.");
    let reply = app.hub.post(&human, "say", &body).unwrap();
    crate::runtime::server::wait_answered(&app.hub, &human, reply, &body).unwrap();
    assert!(bar_waiting(&app).is_empty());
}

/// The entries of the rows that wait for a decision, in their order.
fn waiting(app: &App) -> Vec<usize> {
    app.inbox().into_iter().filter(|r| r.4.is_some()).map(|r| r.0).collect()
}

#[test]
fn a_decision_leaves_the_top_once_made_on_each_path() {
    for path in [
        "approve plan",
        "send back plan",
        "cancel plan",
        "new plan",
        "plan in another window",
        "approve review",
        "send back review",
        "review in another window",
        "answer",
        "answer in another window",
        "wait cleared",
        "task dropped",
    ] {
        let (mut app, [plan, review, question]) = waiting_scene(0);
        let human = app.opts.human.clone();
        let (id, asked) = (app.entries[plan].post, app.entries[question].post);
        let gone = match path {
            "approve plan" => {
                app.on_msg(Msg::PlanApprove(app.entries[plan].serial));
                plan
            }
            "send back plan" => {
                app.tern = false;
                app.submit(&format!("/review {id} back Split the parser first."));
                app.tern = true;
                plan
            }
            "cancel plan" => {
                app.on_msg(Msg::Plan(plan));
                app.on_msg(Msg::PlanCancel(id, None));
                app.on_msg(Msg::PlanCancel(id, Some(true)));
                plan
            }
            "new plan" => {
                let about = About { step: Some("plan.review".into()), whom: Some("bob".into()), ..Default::default() };
                let new = app.hub.post_about("alice", "plan", "1. Split the parser.", &about).unwrap();
                assert!(crate::runtime::server::review_plan(&app.hub, "bob", new, true, false, "Smaller.", &[], &[], None, &mut String::new()).unwrap());
                draw_plan_posts(&mut app, 2);
                let new = app.entries.iter().rposition(|e| e.post == new).unwrap();
                assert_eq!(waiting(&app), [new, question, review], "{path}");
                assert!(!app.inbox().iter().any(|r| app.thread(plan).contains(&r.0)), "{path}: the old plan stays listed");
                plan
            }
            "plan in another window" => {
                app.hub.write(|s| s.set_plan(id, "plan.approved")).unwrap();
                app.hub.post(&human, "say", &format!("@alice re://{id} approved.")).unwrap();
                draw_plan_posts(&mut app, 1);
                plan
            }
            "approve review" | "send back review" => {
                app.tern = false;
                app.submit(if path == "approve review" { "/review 7 ok good" } else { "/review 7 back Test the EOF case." });
                app.tern = true;
                app.reviews = in_review(&app.hub, &app.paths.root);
                review
            }
            "review in another window" => {
                assert!(app.hub.write(|s| s.review(7, true, "good")).unwrap());
                app.reviews = in_review(&app.hub, &app.paths.root);
                review
            }
            "answer" => {
                assert!(app.open_task_question(8, asked));
                app.submit_text("Yes, first.", true);
                question
            }
            "answer in another window" => {
                let body = format!("@bob re://{asked} Yes, first.");
                let reply = post(&mut app, &human, "say", &body, About::default());
                let reply = app.entries[reply].post;
                crate::runtime::server::wait_answered(&app.hub, &human, reply, &body).unwrap();
                question
            }
            "wait cleared" => {
                assert_eq!(app.hub.change_task_wait(8, "bob", None, 0, None, || false).unwrap(), Ok(true));
                question
            }
            "task dropped" => {
                assert!(app.hub.write(|s| s.drop_task(8, "bob", "Not needed", &mut String::new())).unwrap().is_none());
                question
            }
            _ => unreachable!(),
        };
        let now = waiting(&app);
        if matches!(path, "wait cleared" | "task dropped") {
            assert_eq!(now, [question, review, plan], "The question stays open independently of the task: {path}");
        } else {
            let left: Vec<usize> = [question, review, plan].into_iter().filter(|&i| i != gone).collect();
            assert!(now.ends_with(&left) && !now.contains(&gone), "{path}: {now:?}");
        }
    }
}

/// A new question task `task` waits on, posted while the list is open.
fn ask(app: &mut App, task: i64) -> usize {
    let human = app.opts.human.clone();
    let question = post(app, "bob", "question", &format!("@{human} Question for task {task}?"), About::default());
    let asked = app.entries[question].post;
    app.hub
        .write(|s| {
            s.add_task(task, "Wait", "bob", None, None)?;
            s.set_task_wait(task, TaskWait::Reply(asked))
        })
        .unwrap();
    question
}

/// The row the screen shows picked: Tern's selected key, or the line
/// under the terminal's ›.
fn picked(app: &TerminalApp) -> usize {
    let rows = app.inbox();
    assert!(matches!(app.panel, Some((Panel::Inbox, _))), "no list");
    if app.tern {
        let view = app.view().regions()[2].unwrap().child_nodes()[0].to_json();
        let key = keyed(&view, "posts")["p"]["selected"].as_str().unwrap().to_owned();
        return rows.iter().find(|r| key == format!("layer.inbox.posts.{}", app.entries[r.0].serial)).unwrap().0;
    }
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let text = super::super::super::buffer_text(term.backend().buffer(), false);
    let lines: Vec<&str> = text.lines().collect();
    let mark = lines.iter().position(|l| l.contains("› ")).unwrap_or_else(|| panic!("no pick: {text}"));
    rows.iter().find(|r| lines[mark + 1].contains(&r.2)).unwrap_or_else(|| panic!("{}: {rows:?}", lines[mark + 1])).0
}

#[test]
fn the_picked_row_follows_the_new_order_by_keys_clicks_and_back() {
    use crate::app::key::{KeyCode, KeyEvent, KeyModifiers};
    for tern in [true, false] {
        let (app, [plan, review, _]) = waiting_scene(2);
        let mut app = TerminalApp::new(app);
        app.tern = tern;
        let key = |app: &mut App, code: KeyCode| app.key(KeyEvent::from(code));
        app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
        key(&mut app, KeyCode::Down);
        assert_eq!(picked(&app), review, "tern {tern}");
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.reading, Some(review), "tern {tern}");
        // a decision comes while it is open: Back picks it in its new place
        ask(&mut app, 9);
        key(&mut app, KeyCode::Esc);
        assert!(app.panel == Some((Panel::Inbox, 2)), "tern {tern}");
        assert_eq!(picked(&app), review, "tern {tern}");
        // another while the list shows: Enter opens the row shown picked
        key(&mut app, KeyCode::Down);
        assert_eq!(picked(&app), plan, "tern {tern}");
        ask(&mut app, 10);
        let shown = picked(&app);
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.reading, Some(shown), "tern {tern}");
        key(&mut app, KeyCode::Esc);
        // a click opens its row; Back picks it where it is now
        let serial = app.entries[plan].serial;
        app.on_msg(Msg::Entry(serial, EntryAction::Read));
        assert_eq!(app.reading, Some(plan), "tern {tern}");
        ask(&mut app, 11);
        app.on_msg(Msg::Read(None));
        assert_eq!(picked(&app), plan, "tern {tern}");
    }
}

#[test]
fn the_pick_and_enter_stay_on_the_last_row_when_the_list_shrinks_under_it() {
    use crate::app::key::{KeyCode, KeyEvent, KeyModifiers};
    for (tern, then) in [(true, KeyCode::Enter), (true, KeyCode::Up), (false, KeyCode::Enter), (false, KeyCode::Up)] {
        let (app, [plan, ..]) = waiting_scene(2);
        let mut app = TerminalApp::new(app);
        app.tern = tern;
        app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
        for _ in 0..4 {
            app.key(KeyEvent::from(KeyCode::Down));
        }
        let last = app.inbox().last().unwrap().0;
        assert_eq!(picked(&app), last, "tern {tern}");
        // the plan cancelled in another window: its row goes, the list is
        // one shorter than the pick
        let post = app.entries[plan].post;
        app.show_closed_plan(post, crate::store::PlanStep::Cancelled);
        assert_eq!(app.inbox().len(), 4, "tern {tern}");
        assert_eq!(picked(&app), last, "tern {tern}");
        app.key(KeyEvent::from(then));
        if then == KeyCode::Enter {
            assert_eq!(app.reading, Some(last), "tern {tern}");
        } else {
            assert_eq!(picked(&app), app.inbox()[2].0, "tern {tern}");
        }
    }
}

#[test]
fn decisions_stay_on_top_after_a_restart_even_when_the_stream_dropped_them() {
    // 60 conversations after them, and more than the kept stream holds
    for more in [60, crate::app::KEPT] {
        let (mut app, entries) = waiting_scene(more);
        let posts = entries.map(|i| app.entries[i].post);
        app.keep().unwrap();
        let mut resumed = App::offline(&["alice", "bob"]);
        resumed.tern = true;
        std::mem::swap(&mut app.paths, &mut resumed.paths);
        resumed.hub = app.hub.clone();
        assert!(resumed.replay());
        resumed.reviews = in_review(&resumed.hub, &resumed.paths.root);
        let top: Vec<(i64, Option<&str>)> = resumed.inbox().into_iter().take(4).map(|r| (resumed.entries[r.0].post, r.4)).collect();
        assert_eq!(top, [(posts[2], Some("needs answer")), (posts[1], Some("needs review")), (posts[0], Some("needs approval")), (top[3].0, None)], "{more}");
    }
}

#[test]
fn the_restarted_inbox_keeps_distinct_open_questions_in_one_conversation() {
    let (mut app, [plan, review, question]) = waiting_scene(MEMBER_SHOWN);
    let question = app.entries[question].post;
    let plan = app.entries[plan].post;
    let review = app.entries[review].post;
    let followup = post(&mut app, "bob", "question", &format!("@robin re #{question}: Does this wait for the export too?"), About::default());
    let followup = app.entries[followup].post;
    app.hub
        .write(|s| {
            s.add_task(9, "Export", "bob", None, None)?;
            s.set_task_wait(9, TaskWait::Reply(followup))
        })
        .unwrap();
    for i in 0..crate::app::KEPT {
        app.info(format!("Kept stream row {i}"));
    }
    app.keep().unwrap();
    let mut resumed = App::offline(&["alice", "bob"]);
    std::mem::swap(&mut app.paths, &mut resumed.paths);
    resumed.hub = app.hub.clone();
    assert!(resumed.replay());
    resumed.reviews = in_review(&resumed.hub, &resumed.paths.root);
    let rows = resumed.inbox();
    assert_eq!(rows.len(), MEMBER_SHOWN);
    assert_eq!(
        rows[..4].iter().map(|r| (resumed.entries[r.0].post, r.4)).collect::<Vec<_>>(),
        [(followup, Some("needs answer")), (question, Some("needs answer")), (review, Some("needs review")), (plan, Some("needs approval"))]
    );
    assert_eq!(rows.last().unwrap().2, "Note 4.");
}

#[test]
fn an_open_question_keeps_its_own_reply_target_and_hides_when_the_asker_leaves() {
    let (mut app, [_, _, first]) = waiting_scene(0);
    let id = app.entries[first].post;
    let second = post(&mut app, "bob", "question", &format!("@robin re #{id} (\"First?\"): Is the export ready?"), About::default());
    let post_id = app.entries[second].post;
    let open = |app: &App| app.inbox_rows().into_iter().filter(|row| row.age.is_some()).map(|row| app.entries[row.entry].post).collect::<Vec<_>>();
    assert_eq!(open(&app), [post_id, id]);
    app.panel = Some((Panel::Inbox, 0));
    app.read(Some(first));
    assert_eq!(app.replying().unwrap().post, id);
    app.read(Some(second));
    assert_eq!(app.replying().unwrap().post, post_id);
    app.read(None);
    assert_eq!(open(&app), [post_id, id]);
    post(&mut app, "robin", "say", &format!("@bob re://{post_id} I'll look later."), About::default());
    assert_eq!(open(&app), [id]);
    let other = post(&mut app, "bob", "question", "@robin Should we archive the export?", About::default());
    let other_id = app.entries[other].post;
    assert_eq!(open(&app), [other_id, id]);
    let bob = app.agents.iter_mut().find(|member| member.name == "bob").unwrap();
    bob.remove();
    let posts: Vec<_> = app.inbox_rows().into_iter().map(|row| app.entries[row.entry].post).collect();
    assert!(!posts.contains(&id), "task link kept a departed member's question in {posts:?}");
    assert!(!posts.contains(&other_id), "ordinary row kept a departed member's question in {posts:?}");
    assert_eq!(app.hub.read(|s| s.task_wait(8)).unwrap(), Some(TaskWait::Reply(id)));
}

#[test]
fn an_open_question_survives_trim_and_clear_without_returning_to_the_stream() {
    let mut app = App::offline(&["alice"]);
    app.hub.set_person("robin");
    let index = post(&mut app, "alice", "question", "@robin Which commit should we check?", About::default());
    let id = app.entries[index].post;
    for n in 0..crate::app::MAX_ENTRIES {
        app.info(format!("Stream item {n}"));
    }
    let check = |app: &App| {
        let row = app.inbox_rows().into_iter().find(|row| app.entries[row.entry].post == id).unwrap();
        assert!(row.age.is_some());
        assert!(app.entries[row.entry].inbox_only);
    };
    check(&app);
    app.submit("/clear");
    check(&app);
}

#[test]
fn a_plan_brought_back_after_a_restart_keeps_its_kept_reply_in_one_conversation() {
    let (mut app, [plan, ..]) = waiting_scene(crate::app::KEPT);
    let human = app.opts.human.clone();
    let id = app.entries[plan].post;
    let reply = app.hub.post(&human, "say", &format!("@alice re://{id} Why the lexer first?")).unwrap();
    draw_plan_posts(&mut app, 1);
    app.keep().unwrap();
    let mut resumed = App::offline(&["alice", "bob"]);
    resumed.tern = true;
    std::mem::swap(&mut app.paths, &mut resumed.paths);
    resumed.hub = app.hub.clone();
    assert!(resumed.replay());
    let at = |post: i64| resumed.entries.iter().position(|e| e.post == post).unwrap();
    let (plan, reply) = (at(id), at(reply));
    // the plan comes back after its reply in the stream
    assert!(plan > reply);
    assert_eq!(resumed.thread(reply), [plan, reply]);
    assert_eq!(resumed.thread(plan), [plan, reply]);
    let rows: Vec<_> = resumed.inbox().into_iter().filter(|r| r.0 == plan || r.0 == reply).collect();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!((rows[0].0, rows[0].4), (plan, Some("needs approval")));
    assert!(rows[0].1.ends_with(" · 2 messages"), "{rows:?}");
}

/// Plans from before a new plan closed the old one still say plan.user.
/// After a restart only a member's latest plan waits, however far back
/// the stream dropped it; the older ones offer no approval.
#[test]
fn only_a_member_s_latest_plan_waits_after_a_restart() {
    for more in [0, crate::app::KEPT] {
        let mut app = App::offline(&["alice", "bob"]);
        let human = app.opts.human.clone();
        app.hub.set_person(&human);
        let plan = |app: &mut App, author: &str, body: &str| {
            let at = post(app, author, "plan", body, About { step: Some("plan.review".into()), ..About::default() });
            app.entries[at].post
        };
        let old = [plan(&mut app, "alice", "Old plan."), plan(&mut app, "alice", "Older plan's successor.")];
        let approved = plan(&mut app, "alice", "Approved plan.");
        let waits = plan(&mut app, "bob", "Bob's plan.");
        // as such plans stand in the database
        app.hub
            .write(|s| {
                s.set_plan(old[0], "plan.user")?;
                s.set_plan(old[1], "plan.user")?;
                s.set_plan(approved, "plan.approved")?;
                s.set_plan(waits, "plan.user")
            })
            .unwrap();
        let stored = |app: &App| app.hub.read(|s| old.iter().map(|&id| s.stored_plan_step(id)).collect::<stoolap::Result<Vec<_>>>()).unwrap();
        let user = Some("plan.user".to_owned());
        assert_eq!(stored(&app), [user.clone(), user.clone()]);
        let mut found = Vec::new();
        app.hub.write(|s| s.waiting_for(&human, &mut found)).unwrap();
        assert_eq!(found.iter().map(|m| m.id).collect::<Vec<_>>(), [waits], "{more}");
        for n in 0..more {
            post(&mut app, "bob", "say", &format!("@{human} Note {n}."), About::default());
        }
        app.keep().unwrap();
        let mut resumed = App::offline(&["alice", "bob"]);
        resumed.tern = true;
        std::mem::swap(&mut app.paths, &mut resumed.paths);
        resumed.hub = app.hub.clone();
        assert!(resumed.replay());
        let posts: Vec<i64> = waiting(&resumed).iter().map(|&i| resumed.entries[i].post).collect();
        assert_eq!(posts, [waits], "{more}");
        for id in old {
            if let Some(row) = resumed.entries.iter().position(|e| e.post == id) {
                assert!(!resumed.plan_waiting(row), "{more}");
            }
        }
        resumed.tern = false;
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        resumed.panel = Some((Panel::Inbox, 0));
        let resumed = TerminalApp::new(resumed);
        term.draw(|f| resumed.draw(f)).unwrap();
        let text = super::super::super::buffer_text(term.backend().buffer(), false);
        let heads: Vec<&str> = text.lines().filter(|l| l.contains("  needs ")).map(str::trim).collect();
        assert_eq!(heads.len(), 1, "{text}");
        assert!(heads[0].contains("@bob · plan"), "{heads:?}");
        // only read: the rows hold what they held
        assert_eq!(stored(&resumed), [user.clone(), user.clone()]);
    }
}
