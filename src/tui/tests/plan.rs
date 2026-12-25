use super::*;

#[test]
fn cancelling_a_plan_stops_only_its_current_planning_turn_and_survives_restart() {
    use crate::store::PlanStep;

    for provider in [harness::Kind::Claude, harness::Kind::OpenAi, harness::Kind::Antigravity] {
        for step in ["plan.review", "plan.user", "plan.back"] {
            for working in [false, true] {
                for fixed in [false, true] {
                    let mut app = App::offline(&["alice", "bob"]);
                    app.hub.set_person("robin");
                    app.paused = true;
                    app.opts.permission_mode = fixed.then(|| "plan".into());
                    let answers = Arc::new(std::sync::Mutex::new(Vec::new()));
                    app.agents[0].run_on(Box::new(super::asks::Answers(answers.clone())));
                    app.agents[0].harness = provider;
                    // ACP can publish before its turn end copies the marker to memory.
                    app.agents[0].planning = provider != harness::Kind::Antigravity;
                    app.agents[0].status = if working { Status::Working } else { Status::Idle };
                    if working {
                        app.agents[0].begin_turn();
                    }
                    let (tx, rx) = mpsc::channel();
                    app.hub.set_listener(tx);
                    let about = crate::store::About { step: Some(step.into()), ..Default::default() };
                    let post = app.hub.post_about("alice", "plan", "Move the parser.", &about).unwrap();
                    app.posted(rx.recv().unwrap());
                    let row = app.entries.iter().position(|e| e.post == post).unwrap();
                    let marker = crate::platform::paths::planning_file(&app.paths.data, "alice");
                    std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
                    std::fs::write(&marker, "").unwrap();
                    app.agents[0].queue.push((0, "Keep this wake.".into()));
                    app.open_plan(row);
                    app.plan_cancel_action(post, None);
                    assert_eq!(app.review.cancel_plan, Some(post));
                    app.plan_cancel_action(post, Some(false));
                    assert!(marker.exists());
                    app.plan_cancel_action(post, None);
                    app.plan_cancel_action(post, Some(true));
                    app.posted(rx.recv().unwrap());
                    assert_eq!(app.hub.read(|s| s.plan_step(post)).unwrap(), Some(PlanStep::Cancelled));
                    assert_eq!(app.agents[0].stopped, working, "{provider:?} {step}");
                    assert!(!app.agents[0].planning && !marker.exists() && !kept_planning(&app.paths, &app.hub, "alice"));
                    assert_eq!(app.agents[0].mode(&app.opts) == "plan", fixed);
                    assert!(app.agents[0].queue.iter().any(|(_, text)| text == "Keep this wake."));
                    assert!(app.entries.iter().any(|e| e.text.contains("Do not start this work. Do not submit a revised plan.")));

                    // An earlier approval notice arrives after the cancellation.
                    let late = crate::runtime::hub::Posted {
                        id: post + 100,
                        author: SYSTEM.into(),
                        kind: "review".into(),
                        body: format!("@bob approved plan #{post} by @alice: Looks good."),
                        mentions: vec!["alice".into()],
                        about: crate::store::About { step: Some("plan.user".into()), ..Default::default() },
                    };
                    app.posted(late);
                    assert!(!app.plan_waiting(row) && !app.unread.contains(&row));
                    assert!(!app.agents[0].queue.iter().any(|(_, text)| text.contains("Looks good.")));
                    assert!(!app.held.iter().any(|(_, _, text)| text.contains("Looks good.")));
                    if working {
                        assert!(app.hub.post("alice", "plan", "Late revision.").unwrap_err().to_string().contains("cancelled"));
                        assert!(app.hub.keep_plan_mode("alice", &marker).is_err());
                        app.agent_event(
                            0,
                            AgentEvent::Ask {
                                request_id: "late".into(),
                                tool: "ExitPlanMode".into(),
                                input: serde_json::json!({"plan":"Late revision."}),
                                suggestions: serde_json::Value::Null,
                                why: String::new(),
                            },
                        );
                        assert!(answers.lock().unwrap().iter().any(|reply| reply.contains("late deny The user cancelled the plan.")));
                        app.agents[0].on_turn_end(None, 0);
                        app.flush_member(0);
                        assert!(!app.hub.plan_turn_cancelled("alice"));
                    }
                    let mut restarted = App::offline(&["alice", "bob"]);
                    restarted.hub = app.hub.clone();
                    assert!(restarted.replay());
                    assert!(!kept_planning(&restarted.paths, &restarted.hub, "alice"));
                    assert_eq!(restarted.closed_plan(post).as_deref(), Some("Plan cancelled. No work will start."));
                    crate::runtime::server::plan(&app.hub, "alice", "New work the user requested.").unwrap();
                    assert!(app.hub.read(|s| s.planning("alice")).unwrap());
                }
            }
        }
    }
}

#[test]
fn cancellation_after_the_marker_was_removed_can_finish_without_stopping_unrelated_work() {
    let mut app = App::offline(&["alice"]);
    app.hub.set_person("robin");
    let post = app.hub.post_about("alice", "plan", "Move the lexer.", &crate::store::About::of("alice", None, Some("plan.back"))).unwrap();
    // After a crash between marker removal and the verdict, its plan still holds the mode.
    assert!(kept_planning(&app.paths, &app.hub, "alice"));
    app.agents[0].status = Status::Working;
    app.agents[0].begin_turn();
    assert!(!app.agents[0].planning);
    app.cancel_plan(post);
    assert!(!app.agents[0].stopped && !app.hub.plan_turn_cancelled("alice"));
    assert!(!kept_planning(&app.paths, &app.hub, "alice"));
}

#[test]
fn a_replacement_closes_the_previous_plans_cancel_confirmation() {
    use crate::store::{About, PlanStep};

    let mut app = App::offline(&["alice"]);
    app.hub.set_person("robin");
    app.agents[0].planning = true;
    let (tx, rx) = mpsc::channel();
    app.hub.set_listener(tx);
    let old = app.hub.post_about("alice", "plan", "First plan.", &About::of("alice", None, Some("plan.user"))).unwrap();
    app.posted(rx.recv().unwrap());
    let row = app.entries.iter().position(|e| e.post == old).unwrap();
    app.open_plan(row);
    app.plan_cancel_action(old, None);
    assert_eq!(app.review.cancel_plan, Some(old));

    crate::runtime::server::plan(&app.hub, "alice", "Replacement plan.").unwrap();
    let replacement = rx.recv().unwrap();
    let new = replacement.id;
    assert_eq!(replacement.kind, "plan");
    app.posted(replacement);
    assert_eq!(app.review.cancel_plan, None);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let text = buffer_text(term.backend().buffer(), false);
    assert!(text.contains(&format!("Replaced by plan #{new}.")), "{text}");

    app.plan_cancel_action(old, Some(true));
    assert_eq!(app.hub.read(|s| s.plan_step(new)).unwrap(), Some(PlanStep::User));
    assert!(app.agents[0].planning);
}

#[test]
fn a_new_plan_closes_the_previous_plan_waiting_for_the_user() {
    use crate::runtime::server::{plan, review_plan};

    let mut app = App::offline(&["alice", "bob"]);
    app.hub.set_person("robin");
    app.paused = true;
    app.agents[0].planning = true;
    let (tx, rx) = mpsc::channel();
    app.hub.set_listener(tx);

    let about = crate::store::About { step: Some("plan.review".into()), whom: Some("bob".into()), ..Default::default() };
    let old = app.hub.post_about("alice", "plan", "First plan.", &about).unwrap();
    let mut out = String::new();
    assert!(review_plan(&app.hub, "bob", old, true, true, "Ready.", &[], &[], None, &mut out).unwrap(), "{out}");
    for notice in rx.try_iter() {
        app.posted(notice);
    }
    let old_row = app.entries.iter().position(|e| e.post == old).unwrap();
    assert!(app.plan_waiting(old_row) && app.unread.contains(&old_row));

    plan(&app.hub, "alice", "Replacement plan.").unwrap();
    for notice in rx.try_iter() {
        app.posted(notice);
    }
    let waiting = app.plan_waiting(old_row);
    let unread = app.unread.contains(&old_row);
    let verdict = app.plan_settled(old, true);
    assert_eq!((waiting, unread, verdict, app.agents[0].planning), (false, false, None, true));
}

#[test]
fn late_plan_decisions_name_the_replacement_without_sending_a_reply() {
    use crate::runtime::server::{plan, review_plan};

    for action in ["approve", "back", "review"] {
        let mut app = App::offline(&["alice", "bob"]);
        app.hub.set_person("robin");
        app.agents[0].planning = true;
        let (tx, rx) = mpsc::channel();
        app.hub.set_listener(tx);
        let marker = crate::platform::paths::planning_file(&app.paths.data, "alice");
        std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
        std::fs::write(&marker, "").unwrap();
        let about = crate::store::About { step: Some("plan.user".into()), ..Default::default() };
        let old = app.hub.post_about("alice", "plan", "Old plan.", &about).unwrap();
        let other = app.hub.post_about("bob", "plan", "Independent plan.", &about).unwrap();
        plan(&app.hub, "alice", "Current plan.").unwrap();
        let mut new = 0;
        for p in rx.try_iter() {
            if p.author == "alice" && p.body == "Current plan." {
                new = p.id;
            }
            app.posted(p);
        }
        assert!(new > old);
        let before = app.hub.read(|s| s.last_ids()).unwrap().0;
        let reason = format!("Replaced by plan #{new}.");
        match action {
            "approve" => app.submit(&format!("@alice re://{old} approved")),
            "back" => app.submit(&format!("/review {old} back More tests.")),
            _ => {
                let mut out = String::new();
                assert!(!review_plan(&app.hub, "bob", old, true, false, "Ready.", &[], &[], None, &mut out).unwrap());
                assert_eq!(out, reason);
            }
        }
        if action != "review" {
            assert!(app.entries.iter().any(|e| e.text == reason));
        }
        assert_eq!(app.hub.read(|s| s.last_ids()).unwrap().0, before, "{action}");
        assert!(marker.exists() && app.agents[0].planning);
        assert_eq!(app.hub.read(|s| s.plan_step(other)).unwrap(), Some(crate::store::PlanStep::User));
        let mut restarted = App::offline(&["alice", "bob"]);
        restarted.hub = app.hub.clone();
        assert!(restarted.replay());
        let row = restarted.entries.iter().position(|e| e.post == old).unwrap();
        assert_eq!(restarted.closed_plan(old).as_deref(), Some(reason.as_str()));
        assert!(!restarted.plan_waiting(row));
        assert!(!restarted.inbox().iter().any(|r| r.0 == row));
    }
}

#[test]
fn antigravity_starts_a_plan_from_the_marker_and_keeps_it_after_stop() {
    for stopped in [false, true] {
        let mut app = App::offline(&["alice"]);
        app.hub.set_person("robin");
        app.agents[0].harness = harness::Kind::Antigravity;
        app.agents[0].status = Status::Working;
        app.paused = true; // keep the next wake for inspection
        let call = AgentEvent::ToolUse { id: "1".into(), name: "mcp__collab__plan_mode".into(), input: serde_json::json!({}) };
        app.agent_event(0, call);
        app.agent_event(0, AgentEvent::ToolResult { id: "1".into(), is_error: false, text: String::new() });
        assert!(!app.agents[0].planning, "ACP tool reports must not enter plan mode");
        let marker = crate::platform::paths::planning_file(&app.paths.data, "alice");
        std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
        std::fs::write(&marker, "").unwrap();
        app.agents[0].stopped = stopped;
        app.agent_event(0, AgentEvent::TurnEnd { is_error: stopped, cost: None, window: 0, error: String::new(), retry: Never });
        assert!(app.agents[0].planning);
        if stopped {
            assert!(app.held.is_empty());
        } else {
            let [(who, _, wake)] = app.held.as_slice() else { panic!("expected one plan turn: {:?}", app.held) };
            assert_eq!(who, "alice");
            assert_ne!(wake, wake::PLAN_TURN);
            assert!(wake.contains("Submit the plan with `post` kind `plan`. End the turn"), "{wake}");
        }
        assert!(kept_planning(&app.paths, &app.hub, "alice"));
        crate::runtime::server::plan(&app.hub, "alice", "Split the parser. Test the split.").unwrap();
        let last = app.hub.write(|s| s.last_ids()).unwrap().0;
        let id = (1..=last).rev().find(|&id| app.hub.write(|s| s.plan(id)).unwrap().is_some()).unwrap();
        assert_eq!(app.plan_settled(id, true), Some(true));
        assert!(!app.agents[0].planning && !marker.exists() && !kept_planning(&app.paths, &app.hub, "alice"));
    }
}

#[test]
fn a_restart_between_the_plan_mode_call_and_the_plan_post_keeps_plan_mode() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    paths.make_data().unwrap();
    let db = stoolap::Database::open(&paths.dsn).unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(crate::store::Session::new(db).unwrap()).unwrap());
    let mut ann = crate::runtime::server::Local::join(hub.clone(), &paths, "ann").unwrap();
    let (text, err) = ann.call("plan_mode", None, "c1", &std::sync::atomic::AtomicBool::new(false));
    assert!(!err, "{text}");
    drop(ann);
    // collab stops before the screen sees the call: the next start finds
    // ann in plan mode, though no plan of hers waits
    assert!(!hub.write(|s| s.planning("ann")).unwrap());
    assert!(kept_planning(&paths, &hub, "ann"));
    // a rename takes the mode with it
    paths.rename_kept("ann", "bea").unwrap();
    assert!(!kept_planning(&paths, &hub, "ann") && kept_planning(&paths, &hub, "bea"));
    // her plan approved, the next start finds her out of it
    let mut app = App::offline(&["bea"]);
    app.hub = hub.clone();
    app.paths = paths;
    crate::runtime::server::plan(&app.hub, "bea", "1. split the parser").unwrap();
    let last = app.hub.write(|s| s.last_ids()).unwrap().0;
    let id = (1..=last).rev().find(|&id| app.hub.write(|s| s.plan(id)).unwrap().is_some()).expect("no plan posted");
    // a marker that cannot be removed keeps the plan waiting: no approval
    // is kept that the next start would not see
    let marker = crate::platform::paths::planning_file(&app.paths.data, "bea");
    // a directory in its place: no remove_file takes it, on any platform
    std::fs::remove_file(&marker).unwrap();
    std::fs::create_dir(&marker).unwrap();
    assert_eq!(app.plan_settled(id, true), None);
    assert!(app.hub.write(|s| s.planning("bea")).unwrap());
    std::fs::remove_dir(&marker).unwrap();
    // a stop after the marker went and before the approval was kept: the
    // plan still waits, so the next start finds her in plan mode
    assert!(kept_planning(&app.paths, &app.hub, "bea"));
    assert_eq!(app.plan_settled(id, true), Some(true));
    assert!(!kept_planning(&app.paths, &app.hub, "bea"));
}

#[test]
fn the_terminal_does_not_delegate_plan_approval_to_a_lone_member() {
    let mut app = App::offline(&["alice"]);
    app.hub.set_person("robin");
    let root = app.hub.add_task("Parser", "robin", None, &[], i64::MAX, &mut String::new()).unwrap().unwrap();
    app.submit(&format!("/plan-delegate {root}"));
    assert!(!app.hub.read(|s| s.plan_delegation(root)).unwrap());
    assert!(app.entries.iter().any(|e| e.text.contains("Delegation does not replace user approval in a one-member group.")));
}

#[test]
fn a_member_verdict_uses_the_common_plan_exit_live_and_after_restart() {
    use crate::runtime::hub::MemberPlanVerdict;

    for provider in [harness::Kind::Claude, harness::Kind::OpenAi, harness::Kind::Antigravity] {
        for recover in [false, true] {
            let mut app = App::offline(&["alice", "bob"]);
            app.hub.set_person("robin");
            let task = app.hub.add_task("Parser", "robin", None, &[], i64::MAX, &mut String::new()).unwrap().unwrap();
            app.hub.write(|s| assert!(s.claim(task, "alice", &mut String::new()).unwrap().is_none()));
            app.submit(&format!("/plan-delegate {task}"));
            assert!(app.hub.read(|s| s.plan_scope(task, "alice")).unwrap().is_some());

            let about = crate::store::About { task: Some(task), step: Some("plan.review".into()), whom: Some("bob".into()), ..Default::default() };
            let post = app.hub.post_about("alice", "plan", &format!("Task: {task}\n\nSplit the parser."), &about).unwrap();
            let marker = crate::platform::paths::planning_file(&app.paths.data, "alice");
            if provider == harness::Kind::Antigravity {
                std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
                std::fs::write(&marker, "").unwrap();
            }
            app.agents[0].harness = provider;
            app.agents[0].planning = true;
            app.paused = true;
            let (tx, rx) = mpsc::channel();
            app.hub.set_listener(tx);
            assert!(matches!(app.hub.approve_member_plan(post, "bob", ": Checks pass.", || false).unwrap(), MemberPlanVerdict::Approved));
            assert!(app.agents[0].planning);
            let notice = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut told = Vec::new();
            if recover {
                // The approval was committed before Collab could dispatch it.
                app.agents[0].planning = kept_planning(&app.paths, &app.hub, "alice");
                app.recover_member_plans(&mut told);
                assert_eq!(told.len(), 1);
            } else {
                app.posted(notice);
                assert!(app.held.iter().any(|(name, _, text)| name == "alice" && text.contains("Collab took you out of plan mode.")));
            }
            assert!(app.unread.is_empty());
            assert!(!app.agents[0].planning && !marker.exists() && !kept_planning(&app.paths, &app.hub, "alice"), "{provider:?}");
            let count = told.len();
            app.recover_member_plans(&mut told);
            assert_eq!(told.len(), count);
        }
    }
}

#[test]
fn a_plan_mode_exit_is_a_plan_post_and_the_persons_approval_ends_plan_mode() {
    let mut app = App::offline(&["alice", "bob"]);
    app.hub.set_person("robin");
    // no plan in it: refused, and no plan mode held for it
    let input = serde_json::json!({ "plan": " " });
    app.agent_event(
        0,
        AgentEvent::Ask { request_id: "r".into(), tool: "ExitPlanMode".into(), input, suggestions: serde_json::Value::Null, why: String::new() },
    );
    assert!(!app.agents[0].planning);
    let input = serde_json::json!({ "plan": "1. split the parser" });
    app.agent_event(
        0,
        AgentEvent::Ask { request_id: "r".into(), tool: "ExitPlanMode".into(), input, suggestions: serde_json::Value::Null, why: String::new() },
    );
    // no card: the plan went to the group, and alice waits in plan mode
    assert!(app.asks.is_empty());
    assert!(app.agents[0].planning);
    let last = app.hub.write(|s| s.last_ids()).unwrap().0;
    let id = (1..=last).rev().find(|&id| app.hub.write(|s| s.plan(id)).unwrap().is_some()).expect("no plan posted");
    // no group joined here, so no reviewer: it waits for the person;
    // collab notes it, and no member posts them a second message
    assert_eq!(app.hub.write(|s| s.plan(id)).unwrap(), Some(("alice".into(), "plan.user".into(), None)));
    let mut told = Vec::new();
    app.hub.write(|s| s.recent(1, &mut told)).unwrap();
    let body = format!("@alice's plan #{id} waits for the user's approval; its author stays in plan mode until then.");
    assert_eq!((told[0].author.as_str(), told[0].body.as_str(), told[0].about.step.as_deref()), (SYSTEM, &*body, Some("plan.user")));
    // that notice makes the plan itself the person's:
    // replayed, it is in My messages; posted, unread too
    let plan = app.entry("alice", None, Kind::Post { to_me: false }, "[plan] 1. split the parser".into(), "1. split the parser".into());
    app.entries[plan].post = id;
    let notice = told.pop().unwrap();
    let about = notice.about.clone();
    app.replayed(notice);
    assert!(app.entries[plan].kind == Kind::Post { to_me: true } && !app.unread.contains(&plan));
    assert!(app.inbox().iter().any(|r| r.0 == plan));
    app.entries[plan].kind = Kind::Post { to_me: false };
    let posted = crate::runtime::hub::Posted { id: id + 1, author: SYSTEM.into(), kind: "review".into(), body, mentions: Vec::new(), about };
    app.posted(posted);
    assert!(app.entries[plan].kind == Kind::Post { to_me: true } && app.unread.contains(&plan));
    // a reviewer's approval of it does the same; its send-back does not
    app.entries[plan].kind = Kind::Post { to_me: false };
    let waits = crate::store::About { step: Some("plan.user".into()), ..Default::default() };
    assert_eq!(app.plan_waits(&format!("@bob sent back plan #{id} by @alice: no"), &Default::default()), None);
    assert_eq!(app.plan_waits(&format!("@bob approved plan #{id} by @alice: sound"), &waits), Some(plan));
    // sent back she stays in it; approved she leaves it, once
    assert_eq!(app.plan_settled(id, false), Some(false));
    assert!(app.agents[0].planning && app.hub.write(|s| s.planning("alice")).unwrap());
    assert_eq!(app.plan_settled(id, true), Some(true));
    assert!(!app.agents[0].planning && !app.hub.write(|s| s.planning("alice")).unwrap());
    assert_eq!(app.plan_settled(id, true), None);
    assert_eq!(app.plan_settled(id - 1, true), None, "not a plan");
}

#[test]
fn review_answers_a_plan_waiting_for_the_person_and_its_notice_opens_it() {
    let mut app = App::offline(&["alice", "bob"]);
    app.hub.set_person("robin");
    let input = serde_json::json!({ "plan": "1. split the parser" });
    app.agent_event(
        0,
        AgentEvent::Ask { request_id: "r".into(), tool: "ExitPlanMode".into(), input, suggestions: serde_json::Value::Null, why: String::new() },
    );
    let last = app.hub.write(|s| s.last_ids()).unwrap().0;
    let id = (1..=last).rev().find(|&id| app.hub.write(|s| s.plan(id)).unwrap().is_some()).expect("no plan posted");
    // the notice opens the plan, as its own card does
    let plan = app.entry("alice", None, Kind::Post { to_me: false }, "[plan] 1. split the parser".into(), "1. split the parser".into());
    app.entries[plan].post = id;
    app.review.formal_plans.insert(id, true);
    let text = format!("[review] @robin re://{id} alice's plan #{id} waits for your approval: Approve on it, Review to note its rows");
    let notice = app.entry("alice", None, Kind::Post { to_me: true }, text.clone(), text);
    assert_eq!(app.approval_plan(&app.entries[notice]), Some(plan));
    // it answers the plan, so Ctrl+R on it in My messages opens it too
    app.entries[notice].post = id + 100;
    assert_eq!(app.plan_in(notice), Some(plan));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    assert_eq!(s.matches(" Review   approve it, or send it back").count(), 2, "{s}");
    app.sel = Some(notice);
    app.key(KeyEvent::from(KeyCode::Enter));
    assert!(app.panel == Some((Panel::Plan, 0)) && app.plan.as_ref().is_some_and(|p| p.0 == plan));
    app.panel = None;
    // sent back by number, '#' or not, a note needed; then approved
    app.submit(&format!("/review #{id} back"));
    assert!(app.agents[0].planning);
    app.submit(&format!("/review #{id} back tests first"));
    let mut recent = Vec::new();
    app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
    assert!(recent[0].body.starts_with(&format!("@alice re://{id} sent back: tests first\n\nYou stay in plan mode")), "{}", recent[0].body);
    assert!(app.agents[0].planning);
    // one sent back no longer waits: its number is a task's again
    app.submit(&format!("/review {id} ok go"));
    assert!(app.agents[0].planning);
    // the plan changed is a new one, approved by its number
    let input = serde_json::json!({ "plan": "1. tests first\n2. split the parser" });
    app.agent_event(
        0,
        AgentEvent::Ask { request_id: "r2".into(), tool: "ExitPlanMode".into(), input, suggestions: serde_json::Value::Null, why: String::new() },
    );
    let last = app.hub.write(|s| s.last_ids()).unwrap().0;
    let id = (1..=last).rev().find(|&id| app.hub.write(|s| s.plan(id)).unwrap().is_some()).expect("no plan posted");
    app.submit(&format!("/review {id} ok go"));
    recent.clear();
    app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
    assert!(recent[0].body.starts_with(&format!("@alice re://{id} approved: go\n\ncollab took you out")), "{}", recent[0].body);
    assert!(!app.agents[0].planning);
}

/// A restart cut a Claude member's MCP call: the word about it is kept as
/// told only once it was written to the member. A turn that runs, or a
/// write that fails, leaves it to tell; a second flush tells nothing.
#[cfg(unix)]
#[test]
fn a_cut_mcp_call_is_told_once_written() {
    use std::process::{Command, Stdio};
    const FULL: &str = "fixture__fixture_echo";
    let mut app = App::offline(&["alice"]);
    let session = crate::store::mcp_calls("alice");
    app.hub.write(|s| s.call_started(&session, "toolu_1", FULL)).unwrap();
    let state = |app: &App| app.hub.read(|s| s.call_of(&session, "toolu_1")).unwrap();
    app.forwarded_news(0);
    // in a turn: it waits, and is no queued message
    app.agents[0].status = Status::Working;
    app.flush_member(0);
    assert!(app.agents[0].queue.is_empty());
    // no process: the write fails
    app.agents[0].status = Status::Idle;
    app.flush_member(0);
    assert!(matches!(state(&app), Some(crate::store::Call::Started(_))), "not told yet");
    // a process that reads nothing: the word waits behind more than a pipe
    // holds, then its process is killed and the write fails
    let mut child = Command::new("sleep").arg("30").stdin(Stdio::piped()).spawn().unwrap();
    let stdin = child.stdin.take().unwrap();
    app.agents[0].run_on(Box::new(crate::harness::claude::Claude::new(child, stdin, "alice").unwrap()));
    app.agents[0].status = Status::Idle;
    app.agents[0].queue.push((0, "x".repeat(1 << 20)));
    app.flush_member(0);
    thread::sleep(Duration::from_millis(100));
    assert!(matches!(state(&app), Some(crate::store::Call::Started(_))), "queued is not told");
    app.agents[0].kill();
    thread::sleep(Duration::from_millis(100));
    assert!(matches!(state(&app), Some(crate::store::Call::Started(_))), "a failed write is not told");
    app.agents[0].on_exit();
    // the next process's start finds it open again, and is told
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("stdin");
    let mut child = Command::new("sh").args(["-c", "cat > \"$1\"", "sh"]).arg(&file).stdin(Stdio::piped()).spawn().unwrap();
    let stdin = child.stdin.take().unwrap();
    app.agents[0].run_on(Box::new(crate::harness::claude::Claude::new(child, stdin, "alice").unwrap()));
    app.forwarded_news(0);
    app.agents[0].status = Status::Idle;
    app.flush_member(0);
    let told = crate::runtime::forward::unknown(FULL);
    let start = Instant::now();
    while state(&app) != Some(crate::store::Call::Done { text: told.clone(), is_error: true }) {
        assert!(start.elapsed() < Duration::from_secs(5), "a written word was not kept as told: {:?}", state(&app));
        thread::sleep(Duration::from_millis(5));
    }
    app.agents[0].status = Status::Idle;
    app.flush_member(0);
    // a last message after the second flush: once the reader wrote it,
    // all before it is in the file too
    app.agents[0].queue.push((0, "the end".into()));
    app.agents[0].status = Status::Idle;
    app.flush_member(0);
    let start = Instant::now();
    let sent = loop {
        let sent = std::fs::read_to_string(&file).unwrap_or_default();
        if sent.contains("the end") {
            break sent;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "the reader did not write the last message: {sent}");
        thread::sleep(Duration::from_millis(5));
    };
    app.agents[0].kill();
    assert_eq!(sent.lines().count(), 2, "{sent}");
    let words = serde_json::to_string(&format!("[collab] {told}")).unwrap();
    assert_eq!(sent.matches(words.trim_matches('"')).count(), 1, "{sent}");
}

#[test]
fn widths_count_cells_and_a_long_path_keeps_its_file_name() {
    // A wide character takes two cells
    assert_eq!((cut("abcdef", 3), cut("abc", 3), cut("長い題名です", 5)), ("abc…".to_owned(), "abc".to_owned(), "長い…".to_owned()));
    let mut app = app();
    let patch = "diff --git a/x b/x\n@@ -1 +1 @@\n-a\n+b\n";
    let path = "src/a/very/long/directory/for/the/test/lexer_tokens.rs";
    app.diff = Some((None, "h1".into(), vec![(path.into(), patch.into(), "+1 −1".into())], 0));
    app.panel = Some((Panel::Diff, 0));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    assert!(s.lines().any(|l| l.contains("│…") && l.contains("lexer_tokens.rs +1 −1│")), "{s}");
}

#[test]
fn a_plan_post_opens_to_note_its_rows_and_answer_in_one_post() {
    let mut app = app();
    let body = "Two parts:\n\n1. the lexer\n2. the parser";
    let plan = app.entry("bob", None, Kind::Post { to_me: true }, format!("[plan] @robin {body}"), body.into());
    app.entries[plan].post = 7;
    app.review.formal_plans.insert(7, true);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    let now = Instant::now();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw_at(f, now)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let press = |app: &mut App, code| app.key_at(KeyEvent::from(code), now + Duration::from_millis(300));
    assert!(draw(&mut app).contains(" Review   approve it, or send it back and say why"));
    app.sel = Some(plan);
    app.key(KeyEvent::from(KeyCode::Enter));
    assert!(app.panel == Some((Panel::Plan, 0)) && app.detail.is_none());
    // a draft written meanwhile comes back after the note
    app.input.set("my draft".into());
    let s = draw(&mut app);
    assert!(
        s.contains("Plan · @bob · #7") && s.contains("1. the lexer") && s.contains("↑↓  Line    Enter  Add note    a  Approve    b  Send back    Esc  Close"),
        "{s}"
    );
    // b opens the field for why; empty, Enter sends nothing; Esc gives up
    press(&mut app, KeyCode::Char('b'));
    let s = draw(&mut app);
    assert!(s.contains("✎ why it goes back: ▏") && s.contains("└ Enter  Send back    Esc  Cancel ─"), "{s}");
    press(&mut app, KeyCode::Char('$'));
    assert_eq!(app.input.text(), "$");
    press(&mut app, KeyCode::Backspace);
    press(&mut app, KeyCode::Enter);
    assert!(app.panel.is_some() && app.plan.is_some() && app.noting.is_some());
    app.key(KeyEvent::from(KeyCode::Esc));
    assert_eq!((app.input.text(), app.noting.is_none()), ("my draft", true));
    // ↓ to a row, Enter writes a note on it, Enter adds it
    app.key(KeyEvent::from(KeyCode::Down));
    app.key(KeyEvent::from(KeyCode::Down));
    app.key(KeyEvent::from(KeyCode::Enter));
    for c in "tests first".chars() {
        app.key(KeyEvent::from(KeyCode::Char(c)));
    }
    assert!(draw(&mut app).contains("✎ line 3: tests first"));
    app.key(KeyEvent::from(KeyCode::Enter));
    let s = draw(&mut app);
    assert!(s.contains("✎ tests first") && s.contains("Plan · @bob · #7 · 1 note ─"), "{s}");
    // b, why typed, Enter: one post, the why before the lines' notes
    press(&mut app, KeyCode::Char('b'));
    for c in "smaller".chars() {
        app.key(KeyEvent::from(KeyCode::Char(c)));
    }
    // the why shows once, in the field: the composer sends nothing to the
    // group meanwhile, and Esc is not said to close the panel
    let s = draw(&mut app);
    assert_eq!(s.matches("smaller").count(), 1, "{s}");
    assert!(!s.contains("⏎ Send") && !s.contains("everyone") && !s.contains("Esc  Close"), "{s}");
    press(&mut app, KeyCode::Enter);
    let mut recent = Vec::new();
    app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
    assert_eq!(recent[0].body, "@bob re://7\n\nsmaller\n\n> 2. the parser\ntests first");
    assert!(app.panel.is_none() && app.input.text() == "my draft");
    // rows that wrap: the picked one is still on screen, whole
    let long = (1..=12).map(|n| format!("{n}. {}", "word ".repeat(40))).collect::<Vec<_>>().join("\n");
    let plan = app.entry("bob", None, Kind::Post { to_me: false }, format!("[plan] {long}"), long.clone());
    app.entries[plan].post = 8;
    app.open_plan(plan);
    for _ in 0..10 {
        app.key(KeyEvent::from(KeyCode::Down));
    }
    let s = draw(&mut app);
    assert!(s.contains("11. word") && !s.contains(" 1. word"), "{s}");
}

#[test]
fn a_poll_not_voted_on_stands_in_the_composers_place_and_votes_at_once() {
    let mut app = app();
    app.submit("/poll Sub-agents? | yes | no");
    app.submit("/poll Tabs? | two | four");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    let now = Instant::now();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw_at(f, now)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let open = |app: &App, id| {
        let mut options = Vec::new();
        app.hub.ballot(id, &app.opts.human, &mut options).unwrap()
    };
    // as Claude Code's question, in the composer's place: the polls as
    // tabs, the question, the options and the keys
    let s = draw(&mut app);
    assert!(
            s.contains(
                "  ☐ poll 1  0/0 voted   ☐ poll 2\n Sub-agents?\n\n ❯ 1. yes\n   2. no\n   3. None of these\n\n ↑↓  Pick    Enter/1–3  Vote    ←→  Poll    Esc  Write a message"
            ),
            "{s}"
        );
    assert!(!s.contains("\n> "), "{s}");
    // under a panel, which has the keys, only a click is named
    app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    let s = draw(&mut app);
    assert!(app.panel.is_some() && s.contains(" Click  Vote    Its keys work after Esc") && !s.contains("Enter/1–3"), "{s}");
    app.key(KeyEvent::from(KeyCode::Esc));
    assert!(app.panel.is_none());
    draw(&mut app);
    // ↓ moves the ❯; a letter goes nowhere; ↑ moves it back, not
    // recalling what was sent, as the terminal's keys go recall first
    app.sent.push("sent before".into());
    let press = |app: &mut App, code| {
        let k = KeyEvent::from(code);
        if !app.recall(&k) {
            app.key_at(k, now + Duration::from_millis(300))
        }
    };
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Char('x'));
    assert!(app.input.is_empty() && draw(&mut app).contains(" ❯ 2. no"));
    press(&mut app, KeyCode::Up);
    assert!(app.input.is_empty() && draw(&mut app).contains(" ❯ 1. yes"));
    press(&mut app, KeyCode::Down);
    // → the next poll, ← back
    press(&mut app, KeyCode::Right);
    assert!(draw(&mut app).contains(" Tabs?\n\n ❯ 1. two"));
    press(&mut app, KeyCode::Left);
    assert!(draw(&mut app).contains(" Sub-agents?"));
    // a member's ask does not hide it: the poll is under the ask
    app.agent_event(
        0,
        AgentEvent::Ask {
            request_id: "r1".into(),
            tool: "Bash".into(),
            input: serde_json::json!({ "command": "ls" }),
            suggestions: Value::Null,
            why: String::new(),
        },
    );
    let s = draw(&mut app);
    assert!(s.contains("3. Deny") && s.contains(" Sub-agents?") && s.contains(" Click  Vote    Its keys work after the answer above"), "{s}");
    // the ask takes the keys first: ↓ moves its ❯, not the poll's, and
    // Esc denies it; answered, the poll's are the poll's again
    press(&mut app, KeyCode::Down);
    assert!(draw(&mut app).contains(" ❯ 2. Always allow") && app.input.is_empty());
    press(&mut app, KeyCode::Up);
    assert!(draw(&mut app).contains(" ❯ 1. Allow") && app.input.is_empty());
    // a letter the ask leaves starts a message, the poll under it not
    // swallowing it
    press(&mut app, KeyCode::Char('h'));
    assert_eq!(app.input.text(), "h");
    press(&mut app, KeyCode::Backspace);
    press(&mut app, KeyCode::Esc);
    assert!(app.asks.is_empty() && draw(&mut app).contains(" Sub-agents?"));
    // None of these takes its why in its row, and votes only with one
    press(&mut app, KeyCode::Char('3'));
    let s = draw(&mut app);
    assert!(s.contains(" ❯ 3. None of these · why?\n\n Enter  Vote    Esc  Back\n"), "{s}");
    press(&mut app, KeyCode::Enter);
    assert!(open(&app, 1));
    for c in "later?".chars() {
        press(&mut app, KeyCode::Char(c));
    }
    press(&mut app, KeyCode::Backspace);
    assert!(draw(&mut app).contains("None of these · why? later\n") && app.input.is_empty());
    // Esc, the options again
    press(&mut app, KeyCode::Esc);
    assert!(draw(&mut app).contains(" ❯ 3. None of these\n\n ↑↓  Pick    Enter/1–3  Vote"));
    // Enter votes the one the ❯ is on, at once, no why asked
    press(&mut app, KeyCode::Up);
    press(&mut app, KeyCode::Enter);
    assert!(!open(&app, 1) && app.input.is_empty());
    // voted, the other shows, alone
    let s = draw(&mut app);
    assert!(s.contains("  ☐ poll 2  0/0 voted\n Tabs?") && !s.contains("←→"), "{s}");
    // Esc puts it off; /vote alone, or with its id, brings it back from
    // the keyboard
    press(&mut app, KeyCode::Esc);
    assert!(!draw(&mut app).contains("0/0 voted"));
    app.submit("/vote");
    assert!(draw(&mut app).contains("☐ poll 2  0/0 voted\n Tabs?"));
    press(&mut app, KeyCode::Esc);
    app.submit("/vote 2");
    assert!(draw(&mut app).contains("☐ poll 2  0/0 voted\n Tabs?"));
    // and a message sent, what Esc was for, brings it back too
    press(&mut app, KeyCode::Esc);
    app.submit("@claude hi");
    assert!(draw(&mut app).contains("☐ poll 2  0/0 voted\n Tabs?"));
    // Esc again, and the composer is the person's; its seg on the dock
    // brings it back
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Char('h'));
    assert_eq!(app.input.text(), "h");
    let s = draw(&mut app);
    assert!(!s.contains("0/0 voted"), "{s}");
    let (y, line) = s.lines().enumerate().find(|(_, l)| l.contains(" poll 2 ")).unwrap_or_else(|| panic!("{s}"));
    app.click(Position::new(line[..line.find(" poll 2 ").unwrap()].chars().count() as u16 + 2, y as u16));
    // with something written the card is over the composer, a click
    // on an option votes it
    let s = draw(&mut app);
    assert!(s.contains("☐ poll 2  0/0 voted\n Tabs?") && s.contains(" Click  Vote    Its keys work with an empty message") && s.contains("\n> h"), "{s}");
    let y = s.lines().position(|l| l.contains("2. four")).unwrap_or_else(|| panic!("{s}"));
    app.click(Position::new(40, y as u16));
    assert!(!open(&app, 2) && app.input.text() == "h");
}

#[test]
fn a_replaced_poll_or_plan_does_not_take_the_previous_cards_keys() {
    let mut app = app();
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    let now = Instant::now();
    app.submit("/poll First? | yes | no");
    app.submit("/poll Second? | yes | no");
    term.draw(|f| app.draw_at(f, now)).unwrap();
    app.submit("/poll close 1");
    let second = now + Duration::from_secs(1);
    let enter = KeyEvent::from(KeyCode::Enter);
    let has_poll = |app: &App| app.hub.ballot(2, &app.opts.human, &mut Vec::new()).unwrap();
    app.key_at(enter, second);
    assert!(has_poll(&app));
    term.draw(|f| app.draw_at(f, second)).unwrap();
    app.key_at(enter, second + Duration::from_millis(299));
    assert!(has_poll(&app));
    app.key_at(KeyEvent::from(KeyCode::Down), second + Duration::from_millis(299));
    assert_eq!(app.poll_at, (2, 1));
    assert!(has_poll(&app));
    app.key_at(enter, second + Duration::from_millis(300));
    assert!(!has_poll(&app));

    let plan = |app: &mut App, id| {
        let i = app.entry("bob", None, Kind::Post { to_me: true }, "[plan] @robin a change".into(), "a change".into());
        app.entries[i].post = id;
        app.review.formal_plans.insert(id, true);
        i
    };
    let a = plan(&mut app, 7);
    let b = plan(&mut app, 8);
    app.open_plan(a);
    term.draw(|f| app.draw_at(f, now)).unwrap();
    app.open_plan(b);
    let back = KeyEvent::from(KeyCode::Char('b'));
    app.key_at(back, second);
    assert!(app.noting.is_none());
    term.draw(|f| app.draw_at(f, second)).unwrap();
    app.key_at(back, second + Duration::from_millis(299));
    assert!(app.noting.is_none());
    app.key_at(back, second + Duration::from_millis(300));
    assert!(app.noting.as_ref().is_some_and(|note| note.0 == super::super::App::PLAN_BACK));
}

#[test]
fn a_reason_typed_after_a_too_early_b_answers_nothing() {
    // the app with plan 7 open, and when it was drawn
    let open = || {
        let mut app = app();
        let i = app.entry("bob", None, Kind::Post { to_me: true }, "[plan] @robin a change".into(), "a change".into());
        app.entries[i].post = 7;
        app.review.formal_plans.insert(7, true);
        app.review.cancellable_plans.insert(7);
        app.open_plan(i);
        let now = Instant::now();
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap().draw(|f| app.draw_at(f, now)).unwrap();
        (app, now)
    };
    let press = |app: &mut App, code, at| app.key_at(KeyEvent::from(code), at);
    let waits = |app: &App| app.plan.is_some() && app.plan_decision().is_some() && app.review.cancel_plan.is_none() && app.noting.is_none();
    let ms = Duration::from_millis;

    // slow typing too: each key half a second after the one before
    for step in [40, 500] {
        for reason in ["change", "a plan", "quick c", "send c", "change both"] {
            let (mut app, now) = open();
            let mut at = now + ms(100);
            press(&mut app, KeyCode::Char('b'), at);
            for code in reason.chars().map(KeyCode::Char).chain([KeyCode::Enter]) {
                at += ms(step);
                press(&mut app, code, at);
                assert!(waits(&app), "{reason}: {code:?}");
            }
            // a second without a key: the keys work again
            press(&mut app, KeyCode::Char('c'), at + ms(1000));
            assert_eq!(app.review.cancel_plan, Some(7));
        }
    }
    // a letter taken back is still typing
    for edit in [KeyCode::Backspace, KeyCode::Delete, KeyCode::Left] {
        let (mut app, now) = open();
        for (code, at) in [(KeyCode::Char('b'), 100), (KeyCode::Char('x'), 200), (edit, 250), (KeyCode::Char('c'), 350), (KeyCode::Enter, 400)] {
            press(&mut app, code, now + ms(at));
            assert!(waits(&app), "{edit:?}: {code:?}");
        }
    }
    // a key that scrolls the plan ends the typing
    let (mut app, now) = open();
    for (code, at) in [(KeyCode::Char('b'), 100), (KeyCode::Char('x'), 200), (KeyCode::Down, 250), (KeyCode::Char('c'), 350)] {
        press(&mut app, code, now + ms(at));
    }
    assert_eq!(app.review.cancel_plan, Some(7));
    // b pressed again in time opens the field, and the reason goes in it
    let (mut app, now) = open();
    for (code, at) in [('b', 100), ('b', 299), ('b', 300), ('c', 340)] {
        press(&mut app, KeyCode::Char(code), now + ms(at));
    }
    assert!(app.noting.is_some() && app.review.cancel_plan.is_none());
    assert_eq!(app.input.text(), "c");
    // a too early holds no key back
    let (mut app, now) = open();
    press(&mut app, KeyCode::Char('a'), now + ms(299));
    assert!(waits(&app));
    press(&mut app, KeyCode::Char('a'), now + ms(300));
    assert!(app.plan_decision().is_none());
}

#[test]
fn a_poll_with_long_options_has_each_written_whole() {
    let mut app = app();
    let long = "the top line counts only the members, ".repeat(4);
    app.submit(&format!("/poll {long}? | {long}end | short"));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 30)).unwrap();
    let now = Instant::now();
    term.draw(|f| app.draw_at(f, now)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    // the option wrapped under its label, not cut
    assert!(s.contains(" ❯ 1. the top line") && s.contains("\n      members, the top") && s.contains("\n      the members, end\n   2. short"), "{s}");
    // on a short terminal its keys stay, the options cut around the ❯
    let mut short = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 15)).unwrap();
    short.draw(|f| app.draw(f)).unwrap();
    let cut = buffer_text(short.backend().buffer(), false);
    assert!(cut.contains(" ❯ 1. the top line") && cut.contains("more rows below, ↑↓ to see them") && cut.contains("Enter/1–3  Vote"), "{cut}");
    app.key_at(KeyEvent::from(KeyCode::Down), now + Duration::from_millis(300));
    short.draw(|f| app.draw(f)).unwrap();
    let cut = buffer_text(short.backend().buffer(), false);
    assert!(cut.contains(" ❯ 2. short") && !cut.contains("1. the top line") && cut.contains("Enter/1–3  Vote"), "{cut}");
    assert!(cut.contains("3 more rows above, 1 below"), "{cut}");
    // on the last, the cut rows are all above the ❯, and the row says so
    // over it
    app.key_at(KeyEvent::from(KeyCode::Down), now + Duration::from_millis(300));
    short.draw(|f| app.draw(f)).unwrap();
    let cut = buffer_text(short.backend().buffer(), false);
    let above = cut.find("4 more rows above").unwrap_or_else(|| panic!("{cut}"));
    assert!(above < cut.find(" ❯ 3. None of these").unwrap(), "{cut}");
    app.key_at(KeyEvent::from(KeyCode::Up), now + Duration::from_millis(300));
    // at 10 rows the blank rows, the question's later row and the rule
    // go; its head, ❯, "… more" and keys stay
    let mut tiny = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 10)).unwrap();
    tiny.draw(|f| app.draw(f)).unwrap();
    let cut = buffer_text(tiny.backend().buffer(), false);
    assert!(cut.contains("☐ poll 1") && cut.contains(" ❯ 2. short\n") && cut.contains("more rows") && cut.contains("Enter/1–3  Vote"), "{cut}");
    // its tab's hit is on the head's row, the first now
    let y = cut.lines().position(|l| l.contains("☐ poll 1")).unwrap() as u16;
    assert!(app.layout.hits.borrow().iter().any(|(r, m)| r.y == y && matches!(m, tsp::Msg::Ballot(1))));
    term.draw(|f| app.draw(f)).unwrap();
    let y = s.lines().position(|l| l.contains("2. short")).unwrap_or_else(|| panic!("{s}"));
    app.click(Position::new(3, y as u16));
    let mut options = Vec::new();
    assert!(!app.hub.ballot(1, &app.opts.human, &mut options).unwrap());
}

#[test]
fn the_branch_panel_lists_branches_commits_and_prs_and_shows_the_picked_change() {
    let mut app = app();
    let now = chrono::Utc::now().timestamp();
    let commits = (1..=6)
        .rev()
        .map(|n| Commit {
            full: format!("{n:040x}"),
            short: format!("h{n}"),
            who: "@bob".into(),
            when: (now - 300).to_string(),
            subject: format!("Cards (bob #9, task 5{n}): change {n}"),
        })
        .collect();
    app.log = Some((commits, HashMap::from([("alice".to_owned(), 2)]), "main · even with origin/main".into()));
    let rows = app.branch_rows();
    let (_, first) = rows.iter().find(|(id, _)| id.as_deref() == Some("c:h6")).unwrap();
    assert_eq!(first.spans[0].content, "h6  ");
    app.branches.insert("alice".into(), (1, 0));
    app.review.prs = vec![["12".into(), "alice".into(), "https://github.com/o/r/pull/12".into(), now.to_string()]];
    app.review.pr_seen.insert("https://github.com/o/r/pull/12".into(), ("Lexer (alice)".into(), "OPEN".into()));
    app.panel = Some((Panel::Branch, 0));
    app.branch_pick = "m:alice".into();
    let patch = "diff --git a/src/lex.rs b/src/lex.rs\n@@ -1 +1 @@\n-let a = 1;\n+let a = 2;\n";
    app.diff = Some((None, "m:alice".into(), vec![("src/lex.rs".into(), patch.into(), "+1 −1".into())], 0));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 30)).unwrap();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let s = draw(&mut app);
    for want in [
        "main · even with origin/main",
        "Members (1)",
        "@alice  no task  ↑1  2 edited",
        "Recent commits (6)",
        "Cards: change 6  @bob · task 56  5m",
        "1 more",
        "Pull requests (1)",
        "#12 Lexer  open  @alice  now",
        "src/lex.rs  +1 −1",
        // each line its number, as the Diff panel's
        "1 - let a = 1;",
        "1 + let a = 2;",
    ] {
        assert!(s.contains(want), "{want:?} missing:\n{s}");
    }
    // a click picks a row, the change from its top
    app.panel = Some((Panel::Branch, 5));
    let y = s.lines().position(|l| l.contains("Cards: change 4")).unwrap();
    app.click(Position::new(4, y as u16));
    assert!(app.branch_pick == "c:h4" && app.panel == Some((Panel::Branch, 0)), "{}", app.branch_pick);
    app.click(Position::new(4, s.lines().position(|l| l.contains("@alice  no task")).unwrap() as u16));
    assert_eq!(app.branch_pick, "m:alice");
    draw(&mut app);
    // ↓ the first commit; down to "N more", Enter lists the rest and
    // picks the first of them
    app.key(KeyEvent::from(KeyCode::Down));
    assert_eq!(app.branch_pick, "c:h6");
    app.key(KeyEvent::from(KeyCode::Up));
    assert_eq!(app.branch_pick, "m:alice");
    app.key(KeyEvent::from(KeyCode::Down));
    assert_eq!(app.branch_pick, "c:h6");
    for _ in 0..5 {
        app.key(KeyEvent::from(KeyCode::Down));
    }
    assert_eq!(app.branch_pick, "c:more");
    app.key(KeyEvent::from(KeyCode::Enter));
    assert!(app.review.branch_all && app.branch_pick == "c:h1");
    assert!(draw(&mut app).contains("Cards: change 1"));
    // a title too long for the column ends in "…": who and when stay
    app.log.as_mut().unwrap().0[0].subject = format!("Cards (bob #9, task 56): {}", "a long title ".repeat(8));
    let s = draw(&mut app);
    let row = s.lines().find(|l| l.contains("a long title")).unwrap();
    assert!(row.contains("…  @bob · task 56  5m"), "{s}");
    // wide characters too: the row keeps to its column
    app.log.as_mut().unwrap().0[0].subject = format!("Cards (bob #9, task 56): {}", "長い題名".repeat(12));
    let s = draw(&mut app);
    let row = s.lines().find(|l| l.contains('長')).unwrap();
    assert!(row.contains("…  @bob · task 56  5m"), "{s}");
    // the pull request's summary
    app.key(KeyEvent::from(KeyCode::Down));
    assert_eq!(app.branch_pick, "p:12");
    assert!(draw(&mut app).contains("https://github.com/o/r/pull/12"));
    app.key(KeyEvent::from(KeyCode::Up));
    assert_eq!(app.branch_pick, "c:h1");
    // m merges only a branch that waits; Ctrl+B closes it, as Esc does
    app.key(KeyEvent::from(KeyCode::Char('m')));
    assert!(app.panel.is_some());
    app.key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL));
    assert!(app.panel.is_none());
    app.key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL));
    assert!(app.panel == Some((Panel::Branch, 0)));
}
