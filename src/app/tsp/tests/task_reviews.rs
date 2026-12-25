use super::*;

#[test]
fn a_tasks_way_to_master_is_one_kind_of_step() {
    let mut app = app();
    for (post, (topic, text)) in [
            ("review", "@alice approved task 163 by @claude (Tern: 13px again): 6543b7d iyi.\nIt is done; its owner marks the branch ready when it is committed and rebased."),
            ("ready", "@claude marked collab/claude ready to merge into master: 1 commit(s), at 6543b7d Tern"),
            ("merge", "merged collab/claude into master (30c0307..6543b7d): 2 files changed"),
            ("claim", "@bob claimed task 164: a rail"),
            ("task", "@alice added task 165 (part of 72): Tern (robin #1456): a rail"),
            ("done", "@alice finished task 165 (a618874: the rail); @bob reviews it: look at the change, then call review with task 165 to approve it or send it back"),
            ("leave", "@alice left"),
            ("leave", "@bob left"),
            ("join", "@bob joined"),
            ("join", "@alice joined"),
            ("leave", "@bob left; reopened task 165"),
        ]
        .into_iter()
        .enumerate()
        {
            if topic == "task" {
                // as collab posts it: the task's title is kept
                app.posted(super::super::super::Posted { id: 1, author: crate::runtime::hub::SYSTEM.into(), kind: topic.into(), body: text.into(), mentions: Vec::new(), about: Default::default() });
                continue;
            }
            let n = app.entry("collab", None, Kind::Notice, text.into(), String::new());
            app.entries[n].topic = topic.into();
            app.entries[n].post = 10 + post as i64;
            app.answered(n);
        }
    assert_eq!(task_named("@ann claimed task 12: Lexer: EOF"), Some((12, "Lexer: EOF")));
    assert_eq!(task_named("@ann claimed task 12"), None);
    let view = app.view();
    let main = view.regions()[0].unwrap();
    // every notice that is not a card is a work step, as a tool call's:
    // a review and a merge as a claim and a task added
    let kinds: Vec<&str> = main.child_nodes().iter().map(|n| n.kind()).collect();
    assert_eq!(kinds, ["tool"; 8]);
    let step = |main: &Node<Msg>, k: usize| {
        let p = main.child_nodes()[k].props();
        (p["key"].clone(), p["title"].as_str().unwrap().to_owned(), p.get("collapsed").cloned(), p.get("role").and_then(|r| r.as_str()).map(str::to_owned))
    };
    // a loud one: "@who · " its head and the task's title; green for what
    // went through, waiting for what waits on someone till a later notice
    // answers it
    let ok = Some("collab.step.ok".to_owned());
    let t = Some(serde_json::json!(true));
    assert_eq!(step(main, 0), (serde_json::json!(0), "@alice · approved task 163 by @claude · Tern: 13px again".to_owned(), t.clone(), ok.clone()));
    assert_eq!(step(main, 1).1, "@claude · marked collab/claude ready to merge into master · 1 commit(s), at 6543b7d Tern");
    assert_eq!(step(main, 1).3, None);
    assert_eq!(step(main, 2), (serde_json::json!(2), "merged collab/claude into master · 30c0307..6543b7d".to_owned(), t.clone(), ok));
    // a quiet one, "@who · what": "(part of 72)" is not the task's title;
    // even a short one opens: only Tern knows where its line cuts
    assert_eq!(step(main, 3), (serde_json::json!(3), "@bob · claimed task 164: a rail".to_owned(), t, None));
    assert_eq!(step(main, 4).1, "@alice · added task 165 (part of 72): Tern (robin #1456): a rail");
    // a done, not yet reviewed, names its task by the title it was added with
    assert_eq!(step(main, 5).1, "@alice · finished task 165 · Tern (robin #1456): a rail");
    assert_eq!(step(main, 5).3.as_deref(), Some("collab.step.waits"));
    // a loud one opens to its note, without what collab tells the members;
    // a quiet one to its whole text
    let body = |k: usize| main.child_nodes()[k].child_nodes().first().map(|c| c.props()["text"].as_str().unwrap().to_owned());
    assert_eq!(body(0).as_deref(), Some("6543b7d iyi."));
    assert_eq!(body(2).as_deref(), Some("2 files changed"));
    assert_eq!(body(5).as_deref(), Some("a618874: the rail; @bob reviews it"));
    assert_eq!(body(3).as_deref(), Some("@bob claimed task 164: a rail"));
    // a restart's joins and leaves are one step, with nothing to open; one
    // that says more is its own
    assert_eq!(step(main, 6), (serde_json::json!(6), "@alice, @bob left; @bob, @alice joined".to_owned(), None, None));
    assert_eq!(step(main, 7).1, "@bob · left; reopened task 165");
    // its review answers the done: the done waits no more, and reads as
    // the other steps
    let n = app.entry("collab", None, Kind::Notice, "@bob approved task 165 by @alice (a rail): iyi.".into(), String::new());
    app.entries[n].topic = "review".into();
    app.entries[n].post = 99;
    app.answered(n);
    let view = app.view();
    let main = view.regions()[0].unwrap();
    assert_eq!(step(main, 5).3, None);
    assert_eq!(step(main, 8).3.as_deref(), Some("collab.step.ok"));
    // a quiet one opens to its whole text, long or wide: few characters
    // of a wide script fill a narrow pane's line too
    for long in [
        format!("@alice added task 166: {}", "a rail ".repeat(20)),
        "@alice added task 167: 測試標題的寬字元".to_owned(),
        format!("@ann added task 7: {}", "界".repeat(60)),
    ] {
        let n = app.entry("collab", None, Kind::Notice, long.clone(), String::new());
        app.entries[n].topic = "task".into();
        let view = app.view();
        let last = view.regions()[0].unwrap().child_nodes().last().unwrap();
        assert_eq!(last.props()["collapsed"], true);
        assert_eq!(last.child_nodes()[0].props()["text"], long.as_str());
    }
    let none = crate::runtime::hub::About::default();
    assert_eq!(subject("poll", "poll 4 closed: x", &none), None);
    assert_eq!(subject("merge", "@ann collab/ann does not fast-forward master", &none), Some("collab/ann".into()));
    // a repository's other side can have written it
    assert_eq!(subject("merge", "@ann collab-docker/ann does not fast-forward master", &none), Some("collab-docker/ann".into()));
    // what a notice is about comes before its text
    let about = crate::runtime::hub::About::of("cy", Some(12), None);
    assert_eq!(subject("merge", "@ann collab/ann does not fast-forward master", &about), Some("collab/cy".into()));
    assert_eq!(subject("review", "@bob approved task 165 by @alice", &about), Some("task 12".into()));
}

/// Restarts give a review no member can take to no one else, and say
/// nothing: it stays the person's, with its card's buttons.
#[test]
fn after_restarts_a_review_no_member_can_take_stays_the_person_s_card() {
    let mut app = App::offline(&["ann"]);
    app.hub.set_person("robin");
    app.hub.set_roster(vec!["ann".into()]);
    let mut t = String::new();
    app.hub.add_task("parser", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.write(|s| s.claim(1, "ann", &mut t)).unwrap();
    app.hub.write(|s| s.done(1, "ann", Some("x"), Some("robin"), &mut t)).unwrap();
    app.posted(super::super::super::Posted {
        id: 9,
        author: crate::runtime::hub::SYSTEM.into(),
        kind: "done".into(),
        body: "@ann finished task 1 (x); @robin reviews it, as no other member can".into(),
        mentions: Vec::new(),
        about: crate::runtime::hub::About { whom: Some("robin".into()), ..Default::default() },
    });
    let ix = app.entries.len() - 1;
    app.resume_held(Some(""), &[]);
    app.resume_held(Some(""), &[]);
    let mut said = Vec::new();
    app.hub.read(|s| s.recent(50, &mut said)).unwrap();
    assert!(!said.iter().any(|m| m.body.contains("cannot review")), "{:?}", said.iter().map(|m| &m.body).collect::<Vec<_>>());
    app.reviews = in_review(&app.hub, &app.paths.root);
    assert!(app.review_for_me(&app.entries[ix]));
    let c = app.node(ix, false, false).to_json().to_string();
    for label in ["Diff", "Approve", "Send back"] {
        assert!(c.contains(&format!(r#""text":"{label}""#)), "{c}");
    }
}

#[test]
fn a_task_in_review_is_a_card_the_person_approves_or_sends_back() {
    let mut app = app();
    app.submit("/task Lexer");
    let mut t = String::new();
    app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
    app.hub.write(|s| s.done(1, "alice", Some("x"), Some("bob"), &mut t)).unwrap();
    let body = "@alice finished task 1 (x); @bob reviews it: look at the change, then call review with task 1 to approve it or send it back";
    app.posted(super::super::super::Posted {
        id: 9,
        author: crate::runtime::hub::SYSTEM.into(),
        kind: "done".into(),
        body: body.into(),
        mentions: Vec::new(),
        about: Default::default(),
    });
    let ix = app.entries.len() - 1;
    app.reviews = in_review(&app.hub, &app.paths.root);
    // on the done notice in the stream, not over the composer
    let card = |app: &App| app.node(ix, false, false).to_json().to_string();
    let view = app.view();
    assert!(!view.regions()[1].unwrap().child_nodes().iter().any(|n| n.kind() == "questions"));
    let c = card(&app);
    assert!(c.contains(r#""text":"Approve""#) && c.contains(r#""text":"Send back""#) && !c.contains(r#""on":true"#), "{c}");
    // its owner works in the root: approving merges nothing, and the card says so
    assert!(c.contains(IN_ROOT), "{c}");
    // a static note: the welcome tip's role fades it in 1.65 s late, past reduced motion
    assert!(c.contains(r#""key":"in-root","role":"collab.setup.note""#), "{c}");
    // in a worktree of its own it does not
    let root = std::mem::replace(&mut app.agents[0].dir, app.paths.data.join("worktrees/alice"));
    assert!(!card(&app).contains("already in this directory"));
    app.agents[0].dir = root;
    assert!(app.boxed(&app.entries[ix]));
    app.input.set("/review 1 back ".into());
    app.refresh_review_draft();
    assert!(card(&app).contains(r#""on":true"#));
    // done again after it was sent back: the buttons move to the new notice
    app.posted(super::super::super::Posted {
        id: 10,
        author: crate::runtime::hub::SYSTEM.into(),
        kind: "done".into(),
        body: body.into(),
        mentions: Vec::new(),
        about: Default::default(),
    });
    assert!(!card(&app).contains("Approve"));
    assert!(app.node(app.entries.len() - 1, false, false).to_json().to_string().contains("Approve"));
    // a note is needed, as from a member
    app.submit("/review 1 back");
    assert!(app.entries.last().is_some_and(|e| e.text.contains("Write what to fix")));
    app.submit("/review 1 back the EOF case fails");
    assert_eq!(app.entries.last().map(|e| e.text.as_str()), Some("sent back task 1"));
    app.reviews = in_review(&app.hub, &app.paths.root);
    assert!(!card(&app).contains("Approve"));
    // a card while it waits for the person; reviewed, a work step
    assert!(!app.boxed(&app.entries[ix]));
    assert_eq!(numstat("80\t10\tsrc/tui/tsp.rs\n3\t1\tDESIGN.md\n"), ("tsp.rs +80 −10 · DESIGN.md +3 −1".into(), "2 files +83 −11".into()));
    // the Branch panel's head
    let st = "# branch.oid abc\n# branch.head master\n# branch.upstream origin/master\n# branch.ab +2 -1\n1 .M N... a\n? b\n";
    assert_eq!(checkout_state("master", st), "master · 2 ahead of origin/master, 1 behind · 2 files not committed");
    assert_eq!(checkout_state("master", "# branch.upstream origin/master\n# branch.ab +0 -0\n"), "master · even with origin/master");
    assert_eq!(checkout_state("master", "# branch.head master\n"), "master");
}

#[test]
fn web_handover_keeps_unpaired_parentheses_and_following_receipts() {
    let tail = "\n- accept: keep strings\nshot: fixture.png\n· 2m 18s · $0.42";
    for note in ["Fix parsing of `(` in strings", "Keep `)` and the rest of the line", "Keep `(`\n\n- A second line"] {
        let routed = format!("@alice finished task 1 at ab12cd3 ({note}); @bob reviews it once its check passes{tail}");
        let expected = format!("{note}\n- accept: keep strings\n· 2m 18s · $0.42");
        assert_eq!(handover_note(&routed, Some("bob")), expected);
        assert_eq!(handover_note(&routed, None), expected);
        let alone = format!("@alice finished task 1 at ab12cd3 ({note})\nshot: fixture.png\n· 2m 18s · $0.42");
        assert_eq!(handover_note(&alone, None), format!("{note}\n· 2m 18s · $0.42"));
    }
    let unrecognized = "@alice finished task 1 (Keep `(` with the rest\n- accept: keep strings\n· 2m 18s · $0.42";
    assert_eq!(handover_note(unrecognized, None), "Keep `(` with the rest\n- accept: keep strings\n· 2m 18s · $0.42");
}

#[test]
fn web_handover_uses_the_current_board_assignment() {
    let mut app = app();
    let human = app.opts.human.clone();
    app.submit("/task Preserve the fallback");
    let mut scratch = String::new();
    app.hub.write(|s| s.claim(1, "alice", &mut scratch)).unwrap();
    app.hub.write(|s| s.done(1, "alice", Some("c1"), Some(&human), &mut scratch)).unwrap();
    app.reviews = in_review(&app.hub, &app.paths.root);
    let body = "@alice finished task 1 at ab12cd3 (Kept the fallback (without changing the saved export).\n\n- Tested empty rows.); @bob reviews it once its check passes\n- accept: preserve the saved export\n· 2m 18s · $0.42";
    app.posted(super::super::super::Posted {
        id: 9,
        author: crate::runtime::hub::SYSTEM.into(),
        kind: "done".into(),
        body: body.into(),
        mentions: Vec::new(),
        about: crate::runtime::hub::About { whom: Some("bob".into()), ..crate::runtime::hub::About::of("alice", Some(1), Some("done.check")) },
    });
    let ix = app.entries.len() - 1;
    let card = |app: &App| app.node(ix, false, false).to_json().to_string();
    let tern = card(&app);
    assert!(!tern.contains("reviewState") && tern.contains("@alice finished task"));
    app.surface.browser = true;
    let yours = card(&app);
    for value in [
        "collab.view.review.handover",
        "Preserve the fallback",
        "Kept the fallback (without changing the saved export).",
        "Tested empty rows.",
        "2m 18s · $0.42 · ab12cd3",
        r#""reviewState":"yours""#,
    ] {
        assert!(yours.contains(value), "Missing {value}: {yours}");
    }
    assert!(!yours.contains("reviews it once"));
    assert!(!yours.contains(r#""reviewer":"bob""#));
    app.reviews[0].reviewer = Some("finch".into());
    let member = card(&app);
    assert!(member.contains(r#""reviewState":"review","reviewer":"finch""#), "{member}");
    app.reviews[0].reviewer = None;
    assert!(card(&app).contains(r#""reviewState":"review""#));
    assert!(!card(&app).contains("reviewer"));
    app.surface.browser = false;
    assert_eq!(tern, card(&app));
    app.surface.browser = true;
    app.reviews.clear();
    let old = card(&app);
    assert!(!old.contains("reviewState") && !old.contains("Approve") && old.contains("Kept the fallback"));
}

#[test]
fn a_task_only_the_person_can_review_waits_in_my_messages_with_its_buttons() {
    let mut app = app();
    app.tern = true;
    let human = app.opts.human.clone();
    app.submit("/task Lexer");
    let mut t = String::new();
    app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
    app.hub.write(|s| s.done(1, "alice", Some("x"), Some(&human), &mut t)).unwrap();
    let about = |step: &str| crate::runtime::hub::About { whom: Some(human.clone()), ..crate::runtime::hub::About::of("alice", Some(1), Some(step)) };
    let notice = |id: i64, kind: &str, body: &str, step: &str| super::super::super::Posted {
        id,
        author: crate::runtime::hub::SYSTEM.into(),
        kind: kind.into(),
        body: body.into(),
        mentions: vec![human.clone()],
        about: about(step),
    };
    app.posted(notice(9, "done", &format!("@alice finished task 1 (x); @{human} reviews it once its check passes"), "done.check"));
    let ix = app.entries.len() - 1;
    app.reviews = in_review(&app.hub, &app.paths.root);
    // in My messages at once, but unread only once its check passed
    assert!(app.inbox().iter().any(|r| r.0 == ix) && !app.unread.contains(&ix));
    app.posted(notice(10, "check", &format!("✓ task 1's check passed: @{human} reviews it"), "check.pass"));
    assert!(app.unread.contains(&ix));
    // read there, it has the stream card's Diff, Approve and Send back
    app.panel = Some((Panel::Inbox, 0));
    app.read(Some(ix));
    let sheet = app.view().regions()[2].expect("the layer").child_nodes()[0].to_json().to_string();
    assert!(sheet.contains(r#""text":"Diff""#) && sheet.contains(r#""text":"Approve""#) && sheet.contains(r#""text":"Send back""#), "{sheet}");
    // answered, it leaves My messages
    app.submit("/review 1 ok good");
    app.reviews = in_review(&app.hub, &app.paths.root);
    assert!(!app.inbox().iter().any(|r| r.0 == ix));
}

#[test]
fn task_verdicts_read_only_the_delivery_they_answer() {
    use crate::runtime::hub::{About, SYSTEM};
    for (tern, verdict, status) in [(true, "ok", "done"), (true, "back", "claimed"), (false, "ok", "done"), (false, "back", "claimed")] {
        let mut app = App::offline(&["alice"]);
        app.tern = tern;
        app.preview.quiet = true;
        let human = app.opts.human.clone();
        app.submit("/task Lexer");
        app.hub.write(|s| s.claim(1, "alice", &mut String::new())).unwrap();
        app.hub.write(|s| s.done_as(1, "alice", Some("Measured"), Some(&human), true, None, &mut String::new())).unwrap();
        let announce = |app: &mut App, author, kind, body: &str, about: About| {
            let id = app.hub.post_about(author, kind, body, &about).unwrap();
            app.posted(crate::app::Posted { id, author: author.into(), kind: kind.into(), body: body.into(), mentions: vec![human.clone()], about });
            app.entries.len() - 1
        };
        let about = |step| About { whom: Some(human.clone()), ..About::of("alice", Some(1), Some(step)) };
        let done = announce(&mut app, SYSTEM, "done", "@alice finished task 1 (no commit); you review it after its check", about("done.check"));
        let check = announce(&mut app, SYSTEM, "check", "Task 1's check passed", about("check.pass"));
        let other = announce(&mut app, "alice", "say", "The parser also needs a test.", About::default());
        assert_eq!(app.unread, [done, other]);
        app.unread.push(check); // If its linked check notice is also unread, read it with the delivery.
        app.submit("/review 1 back");
        assert_eq!(app.unread, [done, other, check]);
        if tern {
            app.on_msg(Msg::Review(1, verdict.into()));
            assert_eq!(app.unread, [done, other, check]);
            let text = format!("{}Reviewed the result.", app.input.text());
            app.on_msg(Msg::Send(text));
        } else {
            app.submit(&format!("/review 1 {verdict} Reviewed the result."));
        }
        assert_eq!(app.hub.write(|s| s.task(1)).unwrap().unwrap().0, status);
        draw_plan_posts(&mut app, 1);
        assert_eq!(app.unread, [other], "{tern} {verdict}");
        app.keep().unwrap();
        let post = app.entries[other].post;
        let mut resumed = App::offline(&["alice"]);
        std::mem::swap(&mut app.paths, &mut resumed.paths);
        resumed.hub = app.hub.clone();
        assert!(resumed.replay());
        assert_eq!(resumed.unread.iter().map(|&i| resumed.entries[i].post).collect::<Vec<_>>(), [post]);
    }
}

#[test]
fn review_drafts_keep_the_shown_target_and_do_not_send_on_click() {
    let mut app = App::offline(&["alice"]);
    app.tern = true;
    crate::runtime::server::plan(&app.hub, "alice", "Test the lexer").unwrap();
    let last = app.hub.read(|s| s.last_ids()).unwrap().0;
    let id = (1..=last).find(|&id| app.hub.read(|s| s.plan(id)).unwrap().is_some()).unwrap();
    for _ in 0..id {
        app.submit("/task Lexer");
    }
    let human = app.opts.human.clone();
    app.hub
        .write(|s| {
            s.claim(id, "alice", &mut String::new())?;
            s.done_as(id, "alice", Some("Measured"), Some(&human), true, None, &mut String::new())?;
            Ok::<_, stoolap::Error>(())
        })
        .unwrap();
    app.reviews = in_review(&app.hub, &app.paths.root);
    let dock = |app: &App| app.view().regions()[1].unwrap().to_json().to_string();
    let waits = |app: &App| app.hub.read(|s| s.plan(id)).unwrap().unwrap().1;
    let status = |app: &App| app.hub.read(|s| s.task(id)).unwrap().unwrap().0;

    app.tern = false;
    app.hub.write(|s| s.set_plan(id, "plan.review")).unwrap();
    let command = format!("/review {id} ok");
    app.handle(Ev::Paste(command.clone()));
    assert_eq!(app.review_hint().as_deref(), Some(format!("Press Enter to approve task {id}. You can add a note.").as_str()));
    app.hub.write(|s| s.set_plan(id, "plan.user")).unwrap();
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(app.input.text(), command);
    assert_eq!(status(&app), "review");
    assert_eq!(waits(&app), "plan.user");
    assert!(app.review_hint().is_none());

    app.input.clear();
    app.refresh_review_draft();
    app.tern = true;
    app.hub.write(|s| s.set_plan(id, "plan.review")).unwrap();
    app.on_msg(Msg::Edit(0, 0, format!("/review {id} ok"), 0, 0));
    assert!(dock(&app).contains(&format!("Press Enter to approve task {id}.")));
    app.hub.write(|s| s.set_plan(id, "plan.user")).unwrap();
    app.on_msg(Msg::Submit(None));
    assert_eq!(app.input.text(), format!("/review {id} ok"));
    assert_eq!(status(&app), "review");
    assert_eq!(waits(&app), "plan.user");
    assert!(!dock(&app).contains("Press Enter to approve"));

    app.on_msg(Msg::Review(id, "ok".into()));
    assert_eq!(app.input.text(), format!("/review task:{id} ok "));
    assert!(dock(&app).contains(&format!("Press Enter to approve task {id}.")));
    assert_eq!(status(&app), "review");
    app.hub.check_start(id, "fixture");
    app.on_msg(Msg::Submit(None));
    assert!(app.entries.last().is_some_and(|e| e.text.contains("check is still running")));
    assert_eq!(app.input.text(), format!("/review task:{id} ok "));
    app.hub.forget_check(id);
    app.on_msg(Msg::Submit(None));
    assert_eq!(status(&app), "done");
    assert_eq!(waits(&app), "plan.user");
    assert!(app.input.is_empty() && !dock(&app).contains("Press Enter to approve"));
    let mut recent = Vec::new();
    app.hub.read(|s| s.recent(1, &mut recent)).unwrap();
    assert!(recent[0].body.contains("(Lexer)\n"), "{}", recent[0].body);

    app.on_msg(Msg::Edit(0, 0, format!("/review {id} ok"), 0, 0));
    assert!(dock(&app).contains(&format!("Press Enter to approve plan {id}.")));
    app.on_msg(Msg::ComposerSend(app.input.text().to_owned(), None));
    assert_eq!(waits(&app), "plan.approved");
    app.hub.read(|s| s.recent(1, &mut recent)).unwrap();
    assert!(recent[0].body.starts_with(&format!("@alice re://{id} approved.\n\n")), "{}", recent[0].body);

    for text in ["/review ok", "/review 999 ok"] {
        let len = app.input.text().len();
        app.on_msg(Msg::Edit(0, len, text.into(), 0, len));
        assert!(!dock(&app).contains("Press Enter to approve"));
        app.on_msg(Msg::Submit(None));
        assert_eq!(app.input.text(), text);
    }
}

#[test]
fn task_review_keeps_the_inbox_and_its_reply_after_the_verdict_note() {
    for (tern, from_diff, verdict, status) in
        [(true, false, "ok", "done"), (true, true, "back", "claimed"), (false, true, "ok", "done"), (false, true, "back", "claimed")]
    {
        let mut app = App::offline(&["alice"]);
        app.tern = tern;
        app.preview.quiet = true;
        let human = app.opts.human.clone();
        app.submit("/task Lexer");
        app.hub.write(|s| s.claim(1, "alice", &mut String::new())).unwrap();
        app.hub.write(|s| s.done_as(1, "alice", Some("Measured"), Some(&human), true, None, &mut String::new())).unwrap();
        app.reviews = in_review(&app.hub, &app.paths.root);
        let conversation = app.entry("alice", None, Kind::Post { to_me: true }, "The lexer now has spans".into(), "The lexer now has spans".into());
        app.input.set("group draft".into());
        app.on_msg(Msg::Inbox);
        app.read(Some(conversation));
        let reply = "conversation draft\n".repeat(8);
        app.handle(Ev::Paste(reply.clone()));
        let reply_mark = app.input.text().to_owned();
        assert!(reply_mark.starts_with("[Pasted text"));
        let choose = |app: &mut App| {
            if from_diff {
                app.on_msg(Msg::Diff(1));
                assert!(matches!(app.panel, Some((Panel::Diff, _))) && app.keeps_inbox_open());
            }
            if tern {
                app.on_msg(Msg::Review(1, verdict.into()));
            } else {
                app.key(KeyEvent::from(KeyCode::Char(if verdict == "ok" { 'a' } else { 'b' })));
            }
        };
        choose(&mut app);
        assert!(app.panel.is_none() && app.keeps_inbox_open());
        assert_eq!(app.hub.read(|s| s.task(1)).unwrap().unwrap().0, "review");
        app.key(KeyEvent::from(KeyCode::Esc));
        assert!(matches!(app.panel, Some((Panel::Inbox, _))) && app.input.text() == reply_mark);
        choose(&mut app);
        if verdict == "back" {
            let draft = app.input.text().to_owned();
            app.submit_input(false);
            assert!(app.panel.is_none() && app.task_verdict_open());
            assert_eq!(app.input.text(), draft);
            app.input.insert_str("Reviewed the delivery.");
        }
        if tern {
            app.on_msg(Msg::ComposerSend(app.input.text().to_owned(), None));
        } else {
            app.key(KeyEvent::from(KeyCode::Enter));
        }
        assert_eq!(app.hub.write(|s| s.task(1)).unwrap().unwrap().0, status);
        assert!(matches!(app.panel, Some((Panel::Inbox, _))));
        assert_eq!(app.reading, Some(conversation));
        assert_eq!(app.input.text(), reply_mark);
        assert_eq!(app.prepare_input(app.input.text()), reply);
        app.read(None);
        assert_eq!(app.input.text(), "group draft");
    }
}

#[test]
fn a_task_in_the_persons_review_keeps_a_button_to_its_diff_over_the_composer() {
    let mut app = app();
    app.tern = true;
    let human = app.opts.human.clone();
    app.submit("/task Lexer");
    app.submit("/task Parser");
    let mut t = String::new();
    app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
    app.hub.write(|s| s.done(1, "alice", Some("x"), Some(&human), &mut t)).unwrap();
    app.hub.write(|s| s.claim(2, "alice", &mut t)).unwrap();
    app.hub.write(|s| s.done(2, "alice", Some("y"), Some("bob"), &mut t)).unwrap();
    let dock = |app: &App| app.view().regions()[1].unwrap().to_json().to_string();
    // read before git has: no button that opens nothing
    assert!(!dock(&app).contains("Review task"));
    app.reviews = in_review(&app.hub, &app.paths.root);
    // with no done notice in view: only the person's task, not bob's
    let d = dock(&app);
    assert!(d.contains(r#""text":"Review task 1""#) && !d.contains("Review task 2"), "{d}");
    // one click: its Diff, with Approve and Send back
    app.on_msg(Msg::Diff(1));
    assert!(matches!(app.panel, Some((Panel::Diff, _))));
    assert!(app.diff_panel().unwrap().to_json().to_string().contains(r#""text":"Approve""#));
    // Approve there: the composer holds the verdict, the person writes
    // only the note
    app.on_msg(Msg::Review(1, "ok".into()));
    assert!(app.panel.is_none() && app.input.text() == "/review task:1 ok ");
    let sent = format!("{}good", app.input.text());
    app.submit(&sent);
    assert_eq!(app.hub.write(|s| s.task(1)).unwrap().map(|t| t.0), Some("done".into()));
    // reviewed, the button goes
    app.reviews = in_review(&app.hub, &app.paths.root);
    assert!(!dock(&app).contains("Review task"));
}

/// What the review row costs each frame on an eight-task board, with no
/// review waiting (REVIEWS=0) or the person's one (REVIEWS=1); ITER calls.
/// Run alone:
/// REVIEWS=1 ITER=200000 cargo test --release review_row_cost -- --ignored --nocapture
#[test]
#[ignore]
fn review_row_cost() {
    let mut app = app();
    let human = app.opts.human.clone();
    let mut t = String::new();
    for i in 1..=8 {
        app.submit(&format!("/task Task {i}"));
    }
    for i in 1..=4 {
        app.hub.write(|s| s.claim(i, "alice", &mut t)).unwrap();
    }
    app.hub.write(|s| s.done(1, "alice", Some("x"), Some(&human), &mut t)).unwrap();
    if std::env::var("REVIEWS").as_deref() == Ok("1") {
        app.reviews = in_review(&app.hub, &app.paths.root);
        assert_eq!(app.reviews.len(), 1);
    }
    let mut board = String::new();
    let _ = app.hub.board(&mut board);
    let n: u32 = std::env::var("ITER").ok().and_then(|n| n.parse().ok()).unwrap_or(200_000);
    let (allocs, bytes) = (crate::ALLOCS.load(std::sync::atomic::Ordering::Relaxed), crate::ALLOC_BYTES.load(std::sync::atomic::Ordering::Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        std::hint::black_box(app.review_row(std::hint::black_box(&board)));
    }
    let took = start.elapsed() / n.max(1);
    let allocs = (crate::ALLOCS.load(std::sync::atomic::Ordering::Relaxed) - allocs) / u64::from(n.max(1));
    let bytes = (crate::ALLOC_BYTES.load(std::sync::atomic::Ordering::Relaxed) - bytes) / u64::from(n.max(1));
    println!("reviews {}: {took:?}, {allocs} allocations, {bytes} bytes allocated per frame", app.reviews.len());
}

#[test]
fn a_branch_row_says_how_long_ago_short_and_a_title_without_whose() {
    let ages: Vec<_> = [-5, 30, 300, 7200, 3 * 86_400, 30 * 86_400].into_iter().map(short_age).collect();
    assert_eq!(ages, ["now", "now", "5m", "2h", "3d", "4w"]);
    assert_eq!(pr_title("Lexer: numbers (ann)", "ann"), "Lexer: numbers");
    assert_eq!(pr_title("Lexer (bob)", "ann"), "Lexer (bob)");
}

#[test]
fn a_repository_diff_keeps_markers_but_not_credentials() {
    let out = "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1 +1,4 @@\n-ghp_0123456789abcdef\n+-----BEGIN PRIVATE KEY-----\n+private key body fixture\n+-----END PRIVATE KEY-----\n+safe\n";
    let files = split_diff(out);
    assert_eq!(files[0].2, "+4 −1");
    assert_eq!(files[0].1.lines().count(), out.lines().count());
    assert!(files[0].1.contains("-ghp_…[secret]\n") && files[0].1.contains("+…[secret]\n"), "{:?}", files[0]);
    assert!(files[0].1.ends_with("+-----END PRIVATE KEY-----\n+safe\n"));
    assert!(!files[0].1.contains("fixture"));
}

#[test]
fn the_diff_panel_shows_a_file_at_a_time_and_the_verdict_buttons() {
    let out = "diff --git a/src/lex.rs b/src/lex.rs\nindex 1..2 100644\n--- a/src/lex.rs\n+++ b/src/lex.rs\n@@ -1,2 +1,2 @@\n-let a = 1;\n+let a = 2;\n+let b = 3;\ndiff --git a/README.md b/README.md\n--- a/README.md\n+++ b/README.md\n@@ -1,2 +1 @@\n-old\n---\n";
    let files = split_diff(out);
    let heads: Vec<_> = files.iter().map(|(p, _, n)| (p.as_str(), n.as_str())).collect();
    assert_eq!(heads, [("src/lex.rs", "+2 −1"), ("README.md", "+0 −2")]);
    assert!(files[0].1.starts_with("diff --git a/src/lex.rs") && files[0].1.ends_with("+let b = 3;\n"));
    let mut app = app();
    // a task not in review: nothing opens
    app.open_diff(1);
    assert!(app.panel.is_none());
    app.diff = Some((Some(1), "task 1".into(), files, 1));
    let p = app.diff_panel().unwrap().to_json().to_string();
    assert!(p.contains(r#""head":"task 1 · 2 files""#) && p.contains(r#""label":"lex.rs""#) && p.contains(r#""detail":"src""#), "{p}");
    // a task's file as its lines, a note a click away; a commit's as a diff
    assert!(p.contains(r#""role":"omp.review.diff""#) && p.contains(r#"{"t":"old","s":"mono"}"#) && !p.contains(r#""t":"let a = 2;""#), "{p}");
    // the full id, as the list matches it
    assert!(p.contains(r#""selected":"layer.diff.body.split.files.1""#));
    assert!(p.contains(r#""text":"Approve""#) && p.contains(r#""text":"Send back""#));
    app.diff.as_mut().unwrap().0 = None;
    let p = app.diff_panel().unwrap().to_json().to_string();
    assert!(p.contains(r#""path":"README.md""#) && !p.contains("omp.review.diff") && !p.contains("Approve"));
    // as in Branch, a narrow window puts the files over the diff
    let dir = |app: &App| keyed(keyed(&app.diff_panel().unwrap().to_json(), "body"), "split")["p"]["dir"].clone();
    app.surface.cols = 150;
    assert_eq!(dir(&app), "row");
    app.surface.cols = 47;
    assert_eq!(dir(&app), "col");
}

#[test]
fn notes_on_a_tasks_lines_go_with_its_review() {
    let rows = patch_rows("diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -3,3 +3,3 @@ fn f\n keep\n-old\n+new\n\\ No newline at end of file\n");
    assert_eq!(
        rows,
        [('@', None, "@@ -3,3 +3,3 @@ fn f".to_owned()), (' ', Some(3), "keep".to_owned()), ('-', Some(4), "old".to_owned()), ('+', Some(4), "new".to_owned())]
    );
    let mut app = app();
    app.submit("/task Lexer");
    let mut t = String::new();
    app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
    app.hub.write(|s| s.done(1, "alice", Some("x"), Some("bob"), &mut t)).unwrap();
    let out = "diff --git a/src/lex.rs b/src/lex.rs\n--- a/src/lex.rs\n+++ b/src/lex.rs\n@@ -10,2 +10,2 @@\n-let a = 1;\n+let a = 2;\n let b = 3;\n";
    app.diff = Some((Some(1), "task 1".into(), split_diff(out), 0));
    app.panel = Some((Panel::Diff, 0));
    app.input.set("my draft".into());
    // a hunk's head takes no note
    app.note_on(0);
    assert!(app.noting.is_none());
    // nor a task no longer in review: its /review would drop the note
    app.note_on(2);
    app.input.set("lost".into());
    app.add_note();
    assert!(app.notes.is_empty() && app.input.text() == "my draft");
    app.reviews = in_review(&app.hub, &app.paths.root);
    // a line picked: its field opens, the keys write there, Enter adds it
    app.note_on(2);
    assert_eq!(app.input.text(), "");
    let p = app.diff_panel().unwrap().to_json().to_string();
    assert!(
        p.contains(r#""placeholder":"A note on src/lex.rs:10: Enter adds it, Esc drops it""#) && p.contains(r#""selected":"layer.diff.body.split.lines.l2""#),
        "{p}"
    );
    for c in "2 breaks the tests".chars() {
        app.key(KeyEvent::from(KeyCode::Char(c)));
    }
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!((app.input.text(), app.noting.is_none(), app.panel.is_some()), ("my draft", true, true));
    // one on a line taken out says so; Esc drops a note
    app.note_on(1);
    app.input.set("why 1?".into());
    app.add_note();
    app.note_on(3);
    app.input.set("not this".into());
    app.key(KeyEvent::from(KeyCode::Esc));
    assert_eq!((app.input.text(), app.notes.len(), app.panel.is_some()), ("my draft", 2, true));
    // under their lines, and counted on the verdict's buttons
    let p = app.diff_panel().unwrap().to_json().to_string();
    assert!(p.contains(r#""label":"2 breaks the tests""#) && p.contains(r#""text":"Send back · 2 notes""#), "{p}");
    // the review sends them as what to fix, then they are gone
    app.submit("/review 1 back two things");
    assert_eq!(app.entries.last().map(|e| e.text.as_str()), Some("sent back task 1"));
    let mut recent = Vec::new();
    app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
    let text = &recent[0].body;
    assert!(text.contains("two things\n- src/lex.rs:10 2 breaks the tests\n- src/lex.rs:10 (a line taken out) why 1?"), "{text}");
    assert!(app.notes.is_empty());
    // done again at another commit: the notes on the old one's lines go
    let note = |commit: &str| super::super::super::DiffNote { task: 1, commit: commit.into(), path: "a".into(), row: 1, at: "a:1".into(), text: "x".into() };
    app.notes = vec![note("c1"), note("c2")];
    app.reviews = vec![TaskReview { id: 1, commit: "c2".into(), ..TaskReview::default() }];
    app.open_diff(1);
    assert_eq!(app.notes, [note("c2")]);
}
