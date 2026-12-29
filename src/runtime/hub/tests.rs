use super::*;

#[test]
fn person_task_change_survives_restart_and_is_read_once() {
    use crate::runtime::server::read_for;
    use crate::store::TaskWait;
    use PersonTaskChange::*;

    let dir = tempfile::tempdir().unwrap();
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
    hub.write(|s| {
        s.join("ann")?;
        s.add_task(1, "Old", "ann", None, None)?;
        s.claim(1, "ann", &mut String::new())?;
        s.add_waiting_task(2, "After", "robin", None, None, TaskWait::Task(1), None)?;
        s.add_task(3, "Review", "ann", None, None)?;
        s.claim(3, "ann", &mut String::new())?;
        s.done_as(3, "ann", Some("done"), Some("bob"), true, None, &mut String::new())?;
        s.add_task(4, "Done", "ann", None, None)?;
        s.claim(4, "ann", &mut String::new())?;
        s.done_as(4, "ann", Some("done"), None, true, None, &mut String::new())?;
        Ok::<_, stoolap::Error>(())
    })
    .unwrap();
    for change in [Edit { title: Some("New"), accept: None }, Drop("not now"), Reopen("next")] {
        assert!(hub.person_task_change(3, "robin", change).unwrap().unwrap_err().contains("review"));
    }
    for change in [Edit { title: Some("New"), accept: None }, Drop("not now"), Reopen("next")] {
        assert!(hub.person_task_change(4, "robin", change).unwrap().unwrap_err().contains("done"));
    }
    hub.person_task_change(1, "robin", Edit { title: Some("New"), accept: Some("check it") }).unwrap().unwrap();
    hub.person_task_change(1, "robin", Drop("not now")).unwrap().unwrap();
    assert!(matches!(hub.write(|s| s.done_as(1, "ann", None, None, true, None, &mut String::new())).unwrap(),
        Some(crate::store::Refusal::Held { status, .. }) if status == "dropped"));
    assert!(hub.person_task_change(1, "robin", Edit { title: Some("Other"), accept: None }).unwrap().unwrap_err().contains("dropped"));
    drop(hub);

    let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    hub.set_person("robin");
    crate::runtime::server::recover_task_waits(&hub, dir.path()).unwrap();
    assert_eq!(hub.read(|s| s.task_wait(2)).unwrap(), None);
    let (_, seen) = hub.write(|s| s.join("ann")).unwrap();
    let slot = hub.join("ann").unwrap();
    hub.start_seen(slot, seen);
    let (text, mark) = read_for(&hub, "ann", false).unwrap();
    assert_eq!(text.matches("@robin edited the title and acceptance criteria").count(), 1, "{text}");
    assert_eq!(text.matches("@robin dropped task 1").count(), 1, "{text}");
    assert!(text.contains("Criteria after:\ncheck it"), "{text}");
    mark.written(true);
    let (text, _) = read_for(&hub, "ann", false).unwrap();
    assert!(!text.contains("@robin edited") && !text.contains("@robin dropped"), "{text}");
}

#[test]
fn the_persons_effort_line_changes_only_the_effort_and_wakes_nobody() {
    use PersonTaskChange::*;

    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db).unwrap()).unwrap();
    hub.set_person("robin");
    let (tx, posts) = std::sync::mpsc::channel();
    hub.set_listener(tx);
    hub.write(|s| s.add_task(1, "Parser", "ann", None, Some("one\ntwo"))).unwrap();
    hub.write(|s| s.claim(1, "ann", &mut String::new())).unwrap();
    let edit = |accept| hub.person_task_change(1, "robin", Edit { title: None, accept: Some(accept) }).unwrap();
    let accept = || hub.read(|s| s.accept(1)).unwrap();

    assert_eq!(edit("effort: high").unwrap(), "Edited task 1. Effort: default → high.");
    assert_eq!(accept(), "effort: high\none\ntwo");
    let post = posts.try_recv().unwrap();
    assert_eq!(post.body, "@robin edited the effort of task 1.\nEffort: default → high\nOwner: @ann.");
    assert_eq!((post.about.step.as_deref(), post.about.actor.as_deref(), post.mentions.len()), (Some("task.effort"), Some("robin"), 0));
    assert!(edit("effort: max").unwrap_err().contains("Only the user can give a member `max`"));

    // New criteria keep the effort. In the form, where the line shows, its absence removes it.
    edit("three").unwrap();
    assert_eq!(accept(), "effort: high\nthree");
    let post = posts.try_recv().unwrap();
    assert_eq!((post.about.step.as_deref(), &post.mentions[..]), (Some("task.accept"), &["ann".to_owned()][..]));
    assert!(!post.body.contains("effort"), "{}", post.body);
    let stored = accept();
    let form = |accept| hub.person_task_change_from(1, "robin", Edit { title: Some("Lexer"), accept: Some(accept) }, (None, Some(&stored))).unwrap();
    form("four").unwrap();
    assert_eq!(accept(), "four");
    let post = posts.try_recv().unwrap();
    assert_eq!(post.body.lines().nth(1), Some("Effort: high → default"), "{}", post.body);

    // In review only the effort can change.
    hub.write(|s| s.done_as(1, "ann", Some("done"), Some("bob"), true, None, &mut String::new())).unwrap();
    assert!(edit("five").unwrap_err().contains("review"));
    edit("effort: low").unwrap();
    assert_eq!(accept(), "effort: low\nfour");
    hub.write(|s| s.review(1, true, "ok")).unwrap();
    assert!(edit("effort: high").unwrap_err().contains("done"));
}

#[test]
fn person_task_change_rolls_back_if_its_notice_does_not_save() {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
    hub.write(|s| s.add_task(1, "Old", "ann", None, Some("old"))).unwrap();
    db.execute("INSERT INTO messages (id, author, kind, body) VALUES (1, 'ann', 'say', 'taken')", ()).unwrap();
    for change in [PersonTaskChange::Edit { title: Some("New"), accept: Some("new") }, PersonTaskChange::Drop("reason")] {
        assert!(hub.person_task_change(1, "robin", change).is_err());
    }
    let task = hub.read(|s| s.task(1)).unwrap().unwrap();
    assert_eq!((task.0.as_str(), task.2.as_str(), hub.read(|s| s.accept(1)).unwrap().as_str()), ("open", "Old", "old"));
}

#[test]
fn poll_cards_keep_votes_when_a_member_is_renamed_or_the_hub_reopens() {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let checks = |hub: &Hub, voter: &str| {
        hub.set_roster(vec![voter.into(), "bob".into()]);
        let mut options = Vec::new();
        assert!(!hub.ballot(1, voter, &mut options).unwrap());
        assert!(hub.ballot(2, voter, &mut options).unwrap());
        assert_eq!(options, ["yes", NONE]);
        let mut board = String::new();
        hub.board(&mut board).unwrap();
        assert_eq!(board, "poll 1 (open, 1 of 2 voted) First?\npoll 2 (open, 0 of 2 voted) Second?\n");
    };
    let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
    hub.set_roster(vec!["ann".into(), "bob".into()]);
    let mut text = String::new();
    hub.open_poll("ann", "First?", &["yes"], i64::MAX, &mut text).unwrap();
    hub.open_poll("ann", "Second?", &["yes"], i64::MAX, &mut text).unwrap();
    hub.vote(1, "ann", "1", "", &mut text).unwrap();
    checks(&hub, "ann");
    hub.rename_member("ann", "amy").unwrap();
    checks(&hub, "amy");
    drop(hub);
    let reopened = Hub::new(Session::new(db).unwrap()).unwrap();
    checks(&reopened, "amy");
    reopened.close_poll(1, "amy", true, &mut text).unwrap();
    assert!(!reopened.ballot(1, "bob", &mut Vec::new()).unwrap());
}

#[test]
fn member_day_live_notice_uses_its_stored_timestamp() {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
    let (send, receive) = std::sync::mpsc::channel();
    hub.set_listener(send);
    for (kind, step) in [("merge", "merge.ok"), ("review", "review.back")] {
        let id = hub.post_about(SYSTEM, kind, "Synthetic notice", &About::of("ann", Some(1), Some(step))).unwrap();
        let notice = receive.recv_timeout(Duration::from_secs(2)).unwrap();
        let mut row = db.query("SELECT at FROM messages WHERE id = $1", (id,)).unwrap();
        assert!(row.advance());
        assert_eq!(row.current_row().get(0).and_then(stoolap::Value::as_timestamp), notice.about.recorded_at);
        assert!(notice.about.recorded_at.is_some());
    }
}

#[test]
fn task_accept_stops_while_waiting_for_the_writer() {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db).unwrap()).unwrap();
    hub.write(|s| s.add_task(1, "parser", "ann", None, Some("old"))).unwrap();
    let writer = hub.lock();
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let (waiting, started) = std::sync::mpsc::channel();
        let (reply, result) = std::sync::mpsc::channel();
        let stopped = &stop;
        let hub = &hub;
        scope.spawn(move || {
            let text = hub.task_accept(1, "ann", "new", || {
                let _ = waiting.send(());
                stopped.load(Ordering::Acquire)
            });
            reply.send(text).unwrap();
        });
        let started = started.recv_timeout(Duration::from_secs(2));
        stop.store(true, Ordering::Release);
        let stopped = result.recv_timeout(Duration::from_secs(2));
        drop(writer);
        started.unwrap();
        assert!(stopped.unwrap().unwrap().unwrap_err().contains("stopped"));
    });
    assert_eq!(hub.write(|s| s.accept(1)).unwrap(), "old");
}

#[test]
fn what_a_message_answers_and_the_tasks_it_names() {
    assert_eq!(refs("@robin re #12 (\"x\"): see task 4 and Task 5"), (Some(12), vec![4, 5]));
    assert_eq!(refs("@alice added task 9 (part of 3): y (from #40)"), (Some(40), vec![9, 3]));
    assert_eq!(refs("@alice added task 9 (part of 3) (follows 7): y (from #40)"), (Some(40), vec![9, 3, 7]));
    // as a word of its own
    assert_eq!(refs("more #5, subtask 6"), (None, vec![]));
}

#[test]
fn a_task_follows_one_in_any_state_and_leaves_it_as_it_is() {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
    let mut text = String::new();
    for (id, title) in [(1, "Open"), (2, "Claimed"), (3, "Done"), (4, "Dropped")] {
        assert_eq!(hub.add_task(title, "ann", None, &[], i64::MAX, &mut text).unwrap(), Some(id));
        if id > 1 {
            hub.write(|s| s.claim(id, "ann", &mut text)).unwrap();
        }
    }
    hub.write(|s| {
        s.done_as(3, "ann", Some("done"), None, true, None, &mut text).unwrap();
        s.drop_task(4, "ann", "not now", &mut text).unwrap();
    });
    let rows = || (1..=4).map(|id| hub.read(|s| s.task(id)).unwrap().unwrap()).collect::<Vec<_>>();
    let before = rows();
    let mut body = String::new();
    let mut add = |title, parent, follows, seen, wait| {
        let id = hub.add_task_wait(title, "bob", parent, Some(follows), &[], seen, None, None, &mut body, wait, || false).unwrap();
        (id, body.clone())
    };
    for follows in 1..=4 {
        let (id, body) = add("More", None, follows, i64::MAX, None);
        assert_eq!((id, body), (Ok(Some(follows + 4)), format!("@bob added task {} (follows {follows}): More", follows + 4)));
    }
    // with a parent and the message it comes from, and with a wait
    let (id, body) = add("Rest (from #1)", Some(1), 3, i64::MAX, Some(TaskWait::Task(2)));
    assert_eq!((id, body.as_str()), (Ok(Some(9)), "@bob added task 9 (part of 1) (follows 3): Rest (from #1)"));
    // no such task, and the new one itself
    for missing in [0, 10, 99] {
        assert_eq!(add("None", None, missing, i64::MAX, None).0, Err(format!("There is no task {missing}.")));
    }
    // someone else followed the same task meanwhile
    hub.post("ann", "say", "hello").unwrap();
    hub.add_task_wait("Mine", "ann", None, Some(4), &[], i64::MAX, None, None, &mut String::new(), None, || false).unwrap().unwrap();
    assert_eq!(add("Same", None, 4, 0, None).0, Ok(None));

    assert_eq!(rows(), before);
    let mut parts = Vec::new();
    hub.read(|s| s.all_parts(3, &mut parts)).unwrap();
    assert!(parts.is_empty());
    let mut board = String::new();
    hub.board(&mut board).unwrap();
    assert!(board.contains("task 7 (open) [follows 3] More\n"), "{board}");
    assert!(board.contains("task 9 (open) [part of 1] [follows 3] Rest (from #1) · "), "{board}");
    let mut stored = String::new();
    hub.read(|s| s.query("SELECT id, follows FROM tasks WHERE id IN (1, 9) ORDER BY id", 100, &mut stored)).unwrap();
    assert_eq!(stored, "id | follows\n1 | NULL\n9 | 3");
}

#[test]
fn a_stopped_group_shows_follows_and_a_board_from_before_it() {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let s = Session::new(db.clone()).unwrap();
    s.add_task(1, "Parser", "ann", None, None).unwrap();
    s.add_waiting_task(2, "Lexer", "ann", None, None, TaskWait::HeldReply { question: 17, reply: None }, Some(1)).unwrap();
    db.execute("UPDATE task_waits SET reply = 18 WHERE task = 2", ()).unwrap();
    drop(s);
    let board = || {
        let mut out = String::new();
        Session::offline_board(&db, &mut out).unwrap();
        out
    };
    let now = board();
    assert!(now.starts_with("task 1 (open) Parser\ntask 2 (open) [follows 1] Lexer · Reply #18 received"), "{now}");
    db.execute("ALTER TABLE tasks DROP COLUMN follows", ()).unwrap();
    assert_eq!(board(), now.replace("[follows 1] ", ""));
}

fn mentions(body: &str) -> Vec<String> {
    let mut v = Vec::new();
    for_each_mention(body, |n| v.push(n.to_owned()));
    v
}

#[test]
fn parses_mentions() {
    assert_eq!(mentions("@bob can you look? cc @all"), ["bob", "all"]);
    assert_eq!(mentions("mail a@b.com, @ alone, (@carol-2)."), ["carol-2"]);
    assert!(mentions("no mentions").is_empty());
}

#[test]
fn a_quoted_name_addresses_no_one() {
    // the scan that copies nothing reads the same names
    let to = |body: &str| {
        let mut slices = Vec::new();
        for_each_addressed(body, |m| slices.push(m.to_owned()));
        let names = mentions(&unquoted(body));
        assert_eq!(slices, names, "{body}");
        names
    };
    assert_eq!(unquoted("a `b` c \"d"), "a   c \"d");
    // a message that names bob only as an example
    assert_eq!(to("@robin re #4556: kalıyor (\"@robin @bob re #4:\"), kime gittiğini"), ["robin"]);
    assert_eq!(to("`@bob` and “@carol” and ```\n@alice\n``` cc @all"), ["all"]);
    // a reply's quote names its post's author, the reply goes to the person
    assert_eq!(to("@robin re #4 (\"@bob said\"): ok"), ["robin"]);
    // a quote that never closes hides nothing
    assert_eq!(to("a 5\" screen, @bob?"), ["bob"]);
}

#[test]
fn a_members_reply_names_its_post_and_wakes_its_author() {
    // GitHub #1: bob answers the person's post to him, as the person answers one
    let r = reply("robin", 12, "@bob, can you look at @carol's lexer?\nmore", "bob", "done");
    assert_eq!(r, "@robin re #12 (\"can you look at carol's lexer?\"): done");
    assert_eq!(mentions(&unquoted(&r)), ["robin"]);
    // the quote is cut, and an @ the reply's own words write still wakes
    let r = reply("alice", 3, &"x".repeat(80), "bob", "ok, @carol too");
    assert!(r.starts_with(&format!("@alice re #3 (\"{}…\"): ok", "x".repeat(60))), "{r}");
    assert_eq!(mentions(&unquoted(&r)), ["alice", "carol"]);
}

#[test]
fn a_reply_to_a_reply_quotes_its_own_words() {
    // The quotes nested, "re #1074 ("re #1073 ("…
    let first = reply("bob", 1, "hello there", "alice", "first words");
    assert_eq!(reply("alice", 2, &first, "bob", "next"), "@alice re #2 (\"first words\"): next");
    // one written before, its quote nested already
    let old = "@alex re #1075 (\"re #1074 (\"re #1073 (\"re #1072 (\"re #1071 (\"re #1070 (\"claud…\"): Robin, PR is fine";
    assert_eq!(reply("alex", 1076, old, "claude", "ok"), "@alex re #1076 (\"Robin, PR is fine\"): ok");
    // an answer's re://N and its @name go too
    assert_eq!(reply("bob", 7, "re://6 @robin Evet, done", "alice", "ok"), "@bob re #7 (\"Evet, done\"): ok");
    // a post that is only a head is quoted as it is
    assert_eq!(reply("bob", 8, "re #3", "alice", "ok"), "@bob re #8 (\"re #3\"): ok");
}

#[test]
fn a_quoted_name_wakes_no_one() {
    // its own database: memory:// is one the process's tests share
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db).unwrap()).unwrap();
    hub.join("alice");
    hub.join("bob");
    hub.post("alice", "answer", "@robin it keeps \"@robin @bob re #4:\"").unwrap();
    assert!(hub.lock().agents.iter().all(|s| s.mentioned == 0));
    hub.post("alice", "answer", "@bob \"x\"").unwrap();
    assert!(hub.lock().agents.iter().any(|s| s.name == "bob" && s.mentioned > 0));
}

#[test]
fn a_notice_wakes_only_whom_it_is_for() {
    // a done names who sent the task back: its new reviewer alone is
    // woken
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db).unwrap()).unwrap();
    for name in ["alice", "bob", "carol"] {
        hub.join(name);
    }
    let body = "@alice finished task 1; @carol reviews it (it was sent back at abc1234 by @bob: read #5 for the findings)";
    hub.notice_to("done", body, Some("carol"), About::of("alice", Some(1), Some("done.check"))).unwrap();
    assert!(hub.lock().agents.iter().all(|s| (s.name == "carol") == (s.mentioned > 0)));
}

/// A local MCP server's process is kept by the member's name: a rename
/// ends it, so no process is left with the old name.
#[cfg(unix)]
#[test]
fn a_rename_ends_the_members_mcp_processes() {
    use crate::mcp::fake::{ANSWER, gone, local};
    let f = local("", ANSWER);
    let full = "mcp__local__peek";
    let schema = serde_json::json!({"type": "object"});
    let pinned = crate::mcp_tools::pin(&f.dir, "ann", crate::mcp_tools::OPENAI, full, "Look", &schema, &serde_json::json!({})).unwrap();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db).unwrap()).unwrap();
    let pool = &hub.personal_mcp.pool;
    crate::mcp_tools::run(pool, &f.dir, full, &pinned, &stop, || Ok(()), &|| false);
    assert_eq!(pool.running("ann"), 1);
    hub.join("ann").unwrap();
    hub.rename_member("ann", "bea").unwrap();
    assert_eq!(pool.running("ann"), 0);
    assert!(gone(&f.pids()[0]));
}

#[test]
fn a_renamed_member_keeps_its_tasks_read_and_session_its_posts_stay_as_written() {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
    let ann = hub.join("ann").unwrap();
    hub.join("bob");
    hub.write(|s| s.join("ann")).unwrap();
    let mut body = String::new();
    let id = hub.add_task("parse", "ann", None, &[], i64::MAX, &mut body).unwrap().unwrap();
    hub.write(|s| s.claim(id, "ann", &mut String::new())).unwrap();
    let said = hub.post("ann", "finding", "a finding").unwrap();
    hub.set_seen(ann, said);
    hub.write(|s| s.save_session("ann", "s-1", None)).unwrap();
    hub.set_approved("ann", "abc").unwrap();
    // bob's name is taken
    assert!(hub.rename_member("ann", "bob").is_err());
    hub.rename_member("ann", "bea").unwrap();
    let mut board = String::new();
    hub.board(&mut board).unwrap();
    assert!(board.contains(&format!("task {id} (@bea) parse")), "{board}");
    assert_eq!(hub.seen("bea"), said);
    assert_eq!(hub.read(|s| s.seen_of("bea")).unwrap(), said);
    assert_eq!(hub.read(|s| s.saved_session("bea")).unwrap(), Some(("s-1".into(), None)));
    assert_eq!(hub.read(|s| s.saved_session("ann")).unwrap(), None);
    assert_eq!(hub.approved_at("bea").as_deref(), Some("abc"));
    let mut rows = db.query("SELECT author FROM messages WHERE id = $1", (said,)).unwrap();
    assert!(rows.advance());
    assert_eq!(rows.current_row().get(0).and_then(stoolap::Value::as_str), Some("ann"));
}

#[test]
fn the_persons_word_to_a_killed_member_is_to_all() {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db).unwrap()).unwrap();
    hub.join("alice");
    hub.join("carol");
    // /kill carol: its slot stays, the roster drops it
    hub.set_roster(vec!["alice".into()]);
    hub.post("robin", "say", "@carol's branch needs a rebase, who takes it?").unwrap();
    assert!(hub.lock().agents.iter().any(|s| s.name == "alice" && s.mentioned > 0));
}

#[test]
fn a_failed_scheduled_insert_leaves_the_next_task_id_free() {
    let dir = tempfile::tempdir().unwrap();
    let dsn = format!("file://{}?sync=full", dir.path().display());
    let db = stoolap::Database::open(&dsn).unwrap();
    crate::store::init_schema(&db).unwrap();
    db.execute("CREATE UNIQUE INDEX test_task_due ON tasks (due)", ()).unwrap();
    let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
    let mut body = String::new();
    let first = hub.add_task_due("first", "ann", None, &[], i64::MAX, Some((1000, None)), None, &mut body).unwrap().unwrap();
    let error = hub.add_task_due("duplicate time", "ann", None, &[], i64::MAX, Some((1000, None)), None, &mut body).unwrap_err();
    assert!(matches!(error, stoolap::Error::UniqueConstraint { .. }), "{error}");
    assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM tasks WHERE status = 'open'", ()).unwrap(), 0);
    let retry = hub.add_task_due("retry", "ann", None, &[], i64::MAX, Some((2000, None)), None, &mut body).unwrap().unwrap();
    assert_eq!(retry, first + 1);
    drop(hub);
    db.close().unwrap();
    let reopened = stoolap::Database::open(&dsn).unwrap();
    assert_eq!(reopened.query_one::<i64, _>("SELECT COUNT(*) FROM tasks WHERE status = 'scheduled'", ()).unwrap(), 2);
}

#[test]
fn a_scheduled_task_waits_off_the_board_then_wakes_its_owner() {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
    hub.join("alice");
    hub.join("bob");
    let mut body = String::new();
    let id = hub.add_task_due("measure the trial", "robin", None, &[], i64::MAX, Some((1000, Some("bob"))), None, &mut body).unwrap().unwrap();
    assert!(body.contains(", scheduled for ") && body.contains(" for @bob: measure the trial"), "{body}");
    let open = hub.add_task_due("look again", "alice", None, &[], i64::MAX, Some((2000, None)), None, &mut body).unwrap().unwrap();
    // a scheduled part keeps its parent from being finished
    let trial = hub.add_task("the trial", "bob", None, &[], i64::MAX, &mut body).unwrap().unwrap();
    let part = hub.add_task_due("decide", "bob", Some(trial), &[], i64::MAX, Some((9000, Some("bob"))), None, &mut body).unwrap().unwrap();
    let mut left = Vec::new();
    hub.write(|s| s.parts(trial, &mut left)).unwrap();
    assert_eq!(left, [part]);
    // and is not one of its settled parts, which the Tasks panel lists
    // as finished
    let mut settled = Vec::new();
    hub.settled_parts(trial, &mut settled).unwrap();
    assert!(settled.is_empty(), "{settled:?}");
    let mut board = String::new();
    hub.board(&mut board).unwrap();
    assert!(board.contains(&format!("task {id} (scheduled for {}, @bob) measure the trial", local_time(1000))), "{board}");
    // before its time it stays, and no one is woken; the notice of its
    // adding names bob but is collab's, so wakes no one either
    assert_eq!(hub.fire_due(999).unwrap(), 0);
    assert!(hub.lock().agents.iter().all(|s| s.mentioned == 0));
    let mut title = String::new();
    assert!(matches!(hub.write(|s| s.claim(id, "alice", &mut title)).unwrap(), Some(crate::store::Refusal::Held { .. })));
    // a wrong one is dropped before its time by its author or the
    // member it is held for, no one else
    let wrong = hub.add_task_due("wrong time", "robin", None, &[], i64::MAX, Some((1000, Some("bob"))), None, &mut body).unwrap().unwrap();
    let other = hub.add_task_due("wrong title", "robin", None, &[], i64::MAX, Some((1000, Some("bob"))), None, &mut body).unwrap().unwrap();
    assert!(hub.write(|s| s.drop_task(wrong, "alice", "no", &mut title)).unwrap().is_some());
    assert!(hub.write(|s| s.drop_task(wrong, "robin", "wrong time", &mut title)).unwrap().is_none());
    assert!(hub.write(|s| s.drop_task(other, "bob", "wrong title", &mut title)).unwrap().is_none());
    // at its time: claimed by bob, and bob alone woken
    assert_eq!(hub.fire_due(1500).unwrap(), 1);
    assert!(hub.lock().agents.iter().any(|s| s.name == "bob" && s.mentioned > 0));
    assert!(hub.lock().agents.iter().all(|s| s.name == "bob" || s.mentioned == 0));
    board.clear();
    hub.board(&mut board).unwrap();
    assert!(board.contains(&format!("task {id} (@bob) measure the trial")), "{board}");
    // one past its time when collab starts again comes on at once,
    // open, and wakes its author alone, a member; once only
    let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
    hub.join("alice");
    hub.join("carol");
    assert_eq!(hub.fire_due(5000).unwrap(), 1);
    assert_eq!(hub.fire_due(6000).unwrap(), 0);
    assert!(hub.lock().agents.iter().all(|s| (s.name == "alice") == (s.mentioned > 0)));
    board.clear();
    hub.board(&mut board).unwrap();
    assert!(board.contains(&format!("task {open} (open) look again")), "{board}");
    // one held for a member that left is no one's: it still waits, then
    // comes on open
    let mut ids = Vec::new();
    hub.write(|s| s.release("bob", &mut ids)).unwrap();
    board.clear();
    hub.board(&mut board).unwrap();
    assert!(board.contains(&format!("task {part} (scheduled for {}) [part of {trial}] decide", local_time(9000))), "{board}");
    assert_eq!(hub.fire_due(9500).unwrap(), 1);
    board.clear();
    hub.board(&mut board).unwrap();
    assert!(board.contains(&format!("task {part} (open) [part of {trial}] decide")), "{board}");
    // its author bob is no member here, so it wakes everyone
    assert!(hub.lock().agents.iter().all(|s| s.mentioned > 0));
    // and one the person added wakes everyone too
    let hub = Hub::new(Session::new(db).unwrap()).unwrap();
    hub.join("alice");
    hub.join("carol");
    hub.add_task_due("look later", "robin", None, &[], i64::MAX, Some((10_000, None)), None, &mut body).unwrap().unwrap();
    assert_eq!(hub.fire_due(10_500).unwrap(), 1);
    assert!(hub.lock().agents.iter().all(|s| s.mentioned > 0));
}

#[test]
fn times_a_task_is_scheduled_for() {
    use chrono::TimeZone;
    let now = chrono::Local.with_ymd_and_hms(2026, 12, 7, 20, 0, 0).unwrap();
    let at = |y, mo, d, h, mi| chrono::Local.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap().timestamp();
    assert_eq!(parse_due("+30m", now), Some(now.timestamp() + 1800));
    assert_eq!(parse_due("+2h", now), Some(now.timestamp() + 7200));
    assert_eq!(parse_due("+1d", now), Some(now.timestamp() + 86_400));
    // a time of day today, else tomorrow
    assert_eq!(parse_due("21:30", now), Some(at(2026, 12, 7, 21, 30)));
    assert_eq!(parse_due("18:00", now), Some(at(2026, 12, 8, 18, 0)));
    assert_eq!(parse_due("2026-12-08 09:15", now), Some(at(2026, 12, 8, 9, 15)));
    assert_eq!(parse_due("2026-12-08T09:15", now), Some(at(2026, 12, 8, 9, 15)));
    // past, or not a time
    for s in ["2026-12-01 10:00", "+0m", "+5s", "+5ş", "+1ğ", "+m", "tomorrow", "25:00", "", "+99999999999999d", "+9223372036854775807m"] {
        assert_eq!(parse_due(s, now), None, "{s}");
    }
}

#[test]
fn names() {
    assert!(valid_name("alice"));
    assert!(valid_name("rust-dev_2"));
    assert!(!valid_name(""));
    assert!(!valid_name("Alice"));
    assert!(!valid_name("all"));
    assert!(!valid_name(SYSTEM));
    assert!(!valid_name(&"a".repeat(33)));
}

#[test]
fn online_shows_what_each_member_does() {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db).unwrap()).unwrap();
    hub.join("alice");
    hub.join("bob");
    hub.join("carol");
    hub.set_doing("alice", "Bash cargo test", Some(Instant::now() - Duration::from_secs(125)));
    hub.set_doing("bob", "idle", None);
    let mut out = String::new();
    hub.online(&mut out);
    assert_eq!(out, "alice (Bash cargo test · 2m), bob (idle), carol");
    // a long command is cut: everyone reads this line in every read
    hub.set_doing("alice", &format!("Bash {}", "ü".repeat(100)), None);
    out.clear();
    hub.online(&mut out);
    assert!(out.starts_with(&format!("alice (Bash {}…), bob", "ü".repeat(35))), "{out}");
    // a member reads its role there
    hub.set_doing("alice", "Bash cargo test", Some(Instant::now() - Duration::from_secs(125)));
    hub.set_role("alice", Some(Role::Writer));
    hub.set_role("bob", Some(Role::Reviewer));
    hub.set_role("carol", Some(Role::Advisor));
    hub.set_role("bob", None);
    out.clear();
    hub.online(&mut out);
    assert_eq!(out, "alice (writer · Bash cargo test · 2m), bob (idle), carol (advisor)");
}

/// What one online line costs: every read writes one. `cargo test -q
/// online_cost -- --ignored --nocapture`, run alone for the allocations.
#[test]
#[ignore]
fn online_cost() {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db).unwrap()).unwrap();
    for (name, doing, role) in [("alice", "Bash cargo test", Some(Role::Writer)), ("bob", "idle", Some(Role::Reviewer)), ("carol", "", None)] {
        hub.join(name);
        hub.set_doing(name, doing, Some(Instant::now() - Duration::from_secs(125)));
        hub.set_role(name, role);
    }
    let mut out = String::with_capacity(256);
    let n = 100_000u32;
    let allocs = crate::ALLOCS.load(std::sync::atomic::Ordering::Relaxed);
    let start = Instant::now();
    for _ in 0..n {
        out.clear();
        hub.online(&mut out);
    }
    let took = start.elapsed() / n;
    let allocs = (crate::ALLOCS.load(std::sync::atomic::Ordering::Relaxed) - allocs) as f64 / f64::from(n);
    println!("{out}: {took:?}, {allocs} allocations per call");
}

#[test]
fn approvals_outlive_a_restart() {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
    hub.write(|s| s.add_task(1, "t", "alice", None, None)).unwrap();
    hub.set_done_at(1, "c1").unwrap();
    hub.set_approved("alice", "c1").unwrap();
    hub.set_approved("alice", "c2").unwrap();
    drop(hub);
    let hub = Hub::new(Session::new(db).unwrap()).unwrap();
    assert_eq!(hub.done_at(1).as_deref(), Some("c1"));
    assert_eq!(hub.approved_at("alice").as_deref(), Some("c2"));
    assert_eq!(hub.approved_at("bob"), None);
}

#[test]
fn the_measurements_kept_in_memory_are_the_table_s_before_and_after_a_restart() {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
    let rows = |all: &[Measured]| all.iter().map(|m| (m.task, m.name.clone(), m.first, m.last, m.unit.clone(), m.n, m.values.clone())).collect::<Vec<_>>();
    hub.add_metric(8, "alice", "q6", 12.5, Some("ms"), None, None).unwrap();
    // read once, then kept: a new name, a new task before the others
    // and a value after the first all land where the table has them
    let before = hub.measured(rows).unwrap();
    assert_eq!(before, vec![(8, "q6".into(), 12.5, 12.5, "ms".into(), 1, vec![12.5])]);
    assert_eq!(hub.add_metric(8, "alice", "q6", 9.0, Some("ms"), None, None).unwrap(), (12.5, 2));
    hub.add_metric(8, "alice", "cost", 1.5, Some("$"), None, None).unwrap();
    hub.add_metric(3, "bob", "rows", 40.0, None, None, None).unwrap();
    let kept = hub.measured(rows).unwrap();
    let mut table = Vec::new();
    hub.read(|s| s.metrics(&mut table)).unwrap();
    assert_eq!(kept, rows(&table));
    assert_eq!(kept.iter().map(|m| (m.0, m.1.as_str())).collect::<Vec<_>>(), [(3, "rows"), (8, "cost"), (8, "q6")]);
    assert_eq!(kept[2].6, vec![12.5, 9.0]);
    // a restart's first read has every one of them
    drop(hub);
    let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
    assert_eq!(hub.measured(rows).unwrap(), kept);
    // a write that fails may have landed in part: the kept copy goes,
    // and the next read is the table's
    db.execute("DROP TABLE metrics", ()).unwrap();
    assert!(hub.add_metric(8, "alice", "q6", 7.0, Some("ms"), None, None).is_err());
    assert!(hub.lock().measured.is_none());
    crate::store::init_schema(&db).unwrap();
    db.execute("INSERT INTO metrics (task, author, name, value) VALUES (5, 'bob', 'rows', 2.0)", ()).unwrap();
    assert_eq!(hub.measured(rows).unwrap(), vec![(5, "rows".into(), 2.0, 2.0, String::new(), 1, vec![2.0])]);
}

#[test]
fn a_members_spend_and_contexts_outlive_a_restart() {
    // its own: "memory://" is one database the whole process shares,
    // and another test's turns would be read with these
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
    let mut a = crate::agents::Agent::new("alice", std::env::temp_dir(), None, None);
    a.context = 40_000;
    a.on_turn_end(Some(1.5), 0);
    hub.write(|s| s.add_turn("alice", a.cost(), a.base(), a.context, [0; 4], None, None, None, false)).unwrap();
    // a turn with no context known yet adds no point to the line
    a.context = 0;
    a.on_turn_end(Some(2.25), 0);
    hub.write(|s| s.add_turn("alice", a.cost(), a.base(), a.context, [0; 4], None, None, None, false)).unwrap();
    hub.write(|s| s.add_turn("bob", 9.0, 0.0, 5_000, [0; 4], None, None, None, false)).unwrap();
    drop(hub);
    let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
    let mut a = crate::agents::Agent::new("alice", std::env::temp_dir(), None, None);
    let (base, _) = hub.write(|s| s.turn_cost("alice", None)).unwrap();
    a.carry(&hub.write(|s| s.turns("alice", crate::agents::CONTEXTS)).unwrap(), base);
    assert_eq!((a.cost(), a.base(), a.contexts.clone()), (2.25, 0.0, vec![40_000]));
    // its resumed session reports its spend from the session's start,
    // the $2.25 before the restart included: not added again
    a.on_turn_end(Some(2.75), 0);
    assert_eq!(a.cost(), 2.75);
    // a turn kept before the base was has none: all it spent counts as
    // sessions left
    db.execute("INSERT INTO turns (name, cost, context) VALUES ('carol', 4.0, 0)", ()).unwrap();
    assert_eq!(hub.write(|s| s.turn_cost("carol", None)).unwrap().0, None);
    let mut c = crate::agents::Agent::new("carol", std::env::temp_dir(), None, None);
    c.carry(&[(4.0, 0)], None);
    assert_eq!((c.cost(), c.base()), (4.0, 4.0));
    // its session's first report holds that $4 again, and adds nothing
    c.on_turn_end(Some(4.25), 0);
    assert_eq!(c.cost(), 4.0);
    c.on_turn_end(Some(4.5), 0);
    assert_eq!(c.cost(), 4.25);
    // only the last n are read
    assert_eq!(hub.write(|s| s.turns("alice", 1)).unwrap(), vec![(2.25, 0)]);
    assert_eq!(hub.write(|s| s.turns("dave", 5)).unwrap(), vec![]);
    assert_eq!(hub.write(|s| s.turn_cost("dave", None)).unwrap().0, None);
}

#[test]
fn the_groups_spend_is_summed_by_day() {
    use chrono::{Days, Local, TimeZone};
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let noon = |back: u64| Local.from_local_datetime(&(Local::now().date_naive() - Days::new(back)).and_hms_opt(12, 0, 0).unwrap()).unwrap().to_utc();
    let turn = |name: &str, cost: f64, back: u64| {
        db.execute("INSERT INTO turns (name, cost, context, at) VALUES ($1, $2, 0, $3)", (name, cost, noon(back))).unwrap();
    };
    // alice's first turn, older than the days shown, counts none but
    // is what her next turn's spend is reckoned from
    turn("alice", 10.0, 20);
    turn("alice", 12.0, 1);
    turn("alice", 12.5, 0);
    // bob's first turn counts none: its cost is all he spent before
    turn("bob", 3.0, 1);
    turn("bob", 4.0, 0);
    // carol removed and added again starts at $0: that turn counts none,
    // as a first turn, not a negative day
    turn("carol", 5.0, 1);
    turn("carol", 0.25, 0);
    turn("carol", 1.0, 0);
    // dave's process, killed, resumes its session at a cost it saved
    // before: the drop is no day's spend, what it spends after is
    // (each restart counted a member's whole $90)
    turn("dave", 90.0, 1);
    turn("dave", 91.0, 0);
    turn("dave", 88.0, 0);
    turn("dave", 89.0, 0);
    let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
    assert_eq!(hub.write(|s| s.days(3)).unwrap(), vec![0.0, 2.0, 4.25]);
    // a turn kept now gives its spend as days counts it, which the
    // Spend sheet adds to today's
    let add = |name: &str, cost: f64| hub.write(|s| s.add_turn(name, cost, 0.0, 0, [0; 4], None, None, None, false)).unwrap().0;
    assert_eq!(add("dave", 90.5), 1.5);
    assert_eq!(add("carol", 0.5), 0.0);
    assert_eq!(add("erin", 7.0), 0.0);
    assert_eq!(hub.write(|s| s.days(3)).unwrap(), vec![0.0, 2.0, 5.75]);
}

#[test]
fn a_change_is_read_once_due_and_never_once_reviewed() {
    // its own database: memory:// is one the process's tests share
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db).unwrap()).unwrap();
    let bob = hub.join("bob").unwrap();
    hub.set_change(1, "bob", "d1".into(), "c1".into(), false);
    hub.set_change(2, "bob", "d2".into(), "c2".into(), false);
    // not due till its reviewer is woken
    assert!(hub.take_changes(bob).is_empty());
    hub.change_due(1, "bob");
    assert_eq!(hub.take_changes(bob), [(1, "bob".to_owned(), "d1".to_owned(), "c1".to_owned(), true)]);
    assert!(hub.take_changes(bob).is_empty());
    // reviewed (or dropped) before its wake: gone
    hub.forget_change(2);
    hub.change_due(2, "bob");
    assert!(hub.take_changes(bob).is_empty());
}

#[test]
fn a_pause_keeps_a_mentioned_wait_blocked_until_resume() {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = std::sync::Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    let slot = hub.join("alice").unwrap();
    hub.join("bob");
    hub.set_paused(true);
    let waiter = {
        let hub = hub.clone();
        std::thread::spawn(move || hub.wait(slot, 1, 0, Duration::from_secs(10)))
    };
    hub.post("bob", "say", "@alice look").unwrap();
    // mentioned, but paused: it does not return
    std::thread::sleep(Duration::from_millis(200));
    assert!(!waiter.is_finished());
    hub.set_paused(false);
    assert!(matches!(waiter.join().unwrap(), Woke::Mentioned));
}

#[test]
fn a_waiting_restart_ends_the_waits() {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = std::sync::Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    let slot = hub.join("alice").unwrap();
    let waiter = {
        let hub = hub.clone();
        std::thread::spawn(move || hub.wait(slot, 1, 0, Duration::from_secs(10)))
    };
    std::thread::sleep(Duration::from_millis(100));
    assert!(!waiter.is_finished());
    // the restart waits on her turn: her wait ends now, and one she
    // calls meanwhile does too
    hub.set_restarting(true);
    assert!(matches!(waiter.join().unwrap(), Woke::Restarting));
    // ... after a pause, so one that waits again does not spin
    let at = Instant::now();
    assert!(matches!(hub.wait(slot, 2, 0, Duration::from_millis(300)), Woke::Restarting));
    assert!(at.elapsed() >= Duration::from_millis(300));
    // given up, a wait waits again
    hub.set_restarting(false);
    assert!(matches!(hub.wait(slot, 3, 0, Duration::from_millis(50)), Woke::TimedOut));
}

#[test]
fn durations() {
    assert_eq!(elapsed(Duration::from_secs(42)), "42s");
    assert_eq!(elapsed(Duration::from_secs(185)), "3m");
    assert_eq!(elapsed(Duration::from_secs(3900)), "1h5m");
}

/// Each member answers a question to @all: another's answer holds back no
/// one's, but the asker's own word on it does, and so does another's
/// answer to a question to one member, or to @all past what `said` keeps.
#[test]
fn answers_to_a_question_to_all_hold_back_only_the_asker_s() {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db).unwrap()).unwrap();
    let post = |by: &str, body: &str, seen: i64| hub.post_unless_behind(by, "answer", body, seen, || false).unwrap();
    let q = hub.post("cem", "question", "@all what slows you down?").unwrap();
    assert!(post("bob", &format!("re #{q} the shots"), q).is_some());
    assert!(post("ann", &format!("re #{q} the builds"), q).is_some(), "another's answer to @all");
    let seen = hub.post("dan", "finding", "unrelated").unwrap();
    hub.post("cem", "answer", &format!("re #{q} only the slowest one, please")).unwrap();
    assert!(post("ann", &format!("re #{q} the builds again"), seen).is_none(), "the asker's word on it");
    let one = hub.post("cem", "question", "@bob what slows you down?").unwrap();
    hub.post("dan", "answer", &format!("re #{one} the shots")).unwrap();
    assert!(post("ann", &format!("re #{one} the shots too"), one).is_none(), "an answer to a question to one member");
    // the person's word with no name wakes each, but asks no @all
    let say = hub.post("robin", "say", "what slows you down?").unwrap();
    hub.post("dan", "answer", &format!("re #{say} the shots")).unwrap();
    assert!(post("ann", &format!("re #{say} the shots too"), say).is_none(), "an answer to the person's word without @all");
    // past `said`: as before, anything since holds it back
    let old = hub.post("cem", "question", "@all and now?").unwrap();
    for i in 0..SAID {
        hub.post("dan", "finding", &format!("filler {i}")).unwrap();
    }
    assert!(post("ann", &format!("re #{old} fine"), old).is_none(), "a question past said");
}

/// A hub with member ann joined as the server joins her, and the stored
/// read position of hers.
fn read_hub() -> (Arc<Hub>, usize, impl Fn(&Hub) -> i64) {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    let (_, seen) = hub.write(|s| s.join("ann")).unwrap();
    let slot = hub.join("ann").unwrap();
    hub.start_seen(slot, seen);
    (hub, slot, |hub: &Hub| hub.read(|s| s.seen_of("ann")).unwrap())
}

/// A wake's write that failed leaves its messages unread: the next wake's
/// read has them, and its write stores where that read ended.
#[test]
fn a_failed_wake_write_leaves_its_messages_for_the_next_read() {
    let (hub, slot, stored) = read_hub();
    let read = |hub| crate::runtime::server::read_for(hub, "ann", false).unwrap();
    let first = hub.post("bob", "say", "@ann first").unwrap();
    let (text, mark) = read(&hub);
    assert!(text.contains("@ann first"));
    mark.written(false);
    assert!(hub.seen_at(slot) < first && stored(&hub) < first);
    let second = hub.post("bob", "say", "@ann second").unwrap();
    let (text, mark) = read(&hub);
    assert!(text.contains("@ann first") && text.contains("@ann second"), "{text}");
    mark.written(true);
    assert_eq!((hub.seen_at(slot), stored(&hub)), (second, second));
}

/// A write that ends after a rewind or a new connection stores nothing and
/// sets nothing back: the position they set stays.
#[test]
fn a_stale_wake_write_keeps_the_rewound_position() {
    let (hub, slot, stored) = read_hub();
    let old = hub.post("bob", "say", "@ann old").unwrap();
    let mark = hub.mark_seen(slot, hub.seen_at(slot), old);
    mark.written(true);
    let new = hub.post("bob", "say", "@ann new").unwrap();
    for wrote in [true, false] {
        let mark = hub.mark_seen(slot, hub.seen_at(slot), new);
        hub.rewind_to("ann", old - 1);
        mark.written(wrote);
        assert_eq!((hub.seen_at(slot), stored(&hub)), (old - 1, old));
        // the next connection starts again where the rewind said
        hub.start_seen(slot, stored(&hub));
        let mark = hub.mark_seen(slot, hub.seen_at(slot), new);
        hub.start_seen(slot, stored(&hub));
        mark.written(true);
        assert_eq!(stored(&hub), old);
        hub.mark_seen(slot, hub.seen_at(slot), old).written(true);
    }
}

/// A write stores where its own read ended: a message that came after the
/// read stays unread.
#[test]
fn a_wake_write_stores_only_what_its_read_had() {
    let (hub, _, stored) = read_hub();
    let first = hub.post("bob", "say", "@ann first").unwrap();
    let (_, mark) = crate::runtime::server::read_for(&hub, "ann", false).unwrap();
    hub.post("bob", "say", "@ann later").unwrap();
    mark.written(true);
    assert_eq!(stored(&hub), first);
    let (text, _) = crate::runtime::server::read_for(&hub, "ann", false).unwrap();
    assert!(text.contains("@ann later") && !text.contains("@ann first"), "{text}");
}

/// A wake not written gives back what its read took: the change to review,
/// in front of one that came since and once, and the board whole. A change
/// whose task is no longer in review is not given back.
#[test]
fn a_wake_not_written_gives_back_its_change_and_board() {
    let (hub, _, _) = read_hub();
    hub.write(|s| {
        let mut title = String::new();
        for id in 1..=3 {
            s.add_task(id, &format!("t{id}"), "bob", None, None)?;
            s.claim(id, "bob", &mut title)?;
            // task 3 is done with no review
            s.done_as(id, "bob", None, (id < 3).then_some("ann"), false, Some("c"), &mut title)?;
        }
        stoolap::Result::Ok(())
    })
    .unwrap();
    hub.set_change(1, "ann", "diff one".into(), "c1".into(), true);
    hub.set_change(3, "ann", "diff three".into(), "c3".into(), true);
    hub.post("bob", "say", "@ann first").unwrap();
    let (text, mark) = crate::runtime::server::read_for(&hub, "ann", false).unwrap();
    assert!(text.contains("diff one") && text.contains("diff three") && text.contains("t1"), "{text}");
    drop(mark);
    hub.set_change(2, "ann", "diff two".into(), "c2".into(), true);
    let (text, mark) = crate::runtime::server::read_for(&hub, "ann", false).unwrap();
    mark.written(true);
    let (one, two) = (text.find("diff one").unwrap(), text.find("diff two").unwrap());
    assert!(one < two && text.matches("diff one").count() == 1 && !text.contains("diff three"), "{text}");
    assert!(text.contains("@ann first") && !text.contains(BOARD_UNCHANGED), "{text}");
}

/// A member's own read and a wake's read that overlap: whichever is written
/// stays stored, and a drop of the other sets back only what it alone read.
#[test]
fn overlapping_reads_keep_what_was_written() {
    let (hub, slot, stored) = read_hub();
    let both = |hub: &Arc<Hub>| {
        let first = hub.post("bob", "say", "@ann first").unwrap();
        let wake = hub.mark_seen(slot, hub.seen_at(slot), first);
        let second = hub.post("bob", "say", "@ann second").unwrap();
        // its own read has all since its last read: both
        let own = hub.mark_own_read(slot, second);
        (first, wake, second, own)
    };
    // the own read written, then the wake dropped
    let (_, wake, second, own) = both(&hub);
    own.written(true);
    drop(wake);
    assert_eq!((hub.seen_at(slot), hub.kept_at(slot), stored(&hub)), (second, second, second));
    // the wake dropped, then the own read written: it still had both
    let (_, wake, second, own) = both(&hub);
    drop(wake);
    own.written(true);
    assert_eq!((hub.seen_at(slot), hub.kept_at(slot), stored(&hub)), (second, second, second));
    // the own read dropped, the wake written: only the wake's is read
    let (first, wake, _, own) = both(&hub);
    drop(own);
    wake.written(true);
    assert_eq!((hub.seen_at(slot), hub.kept_at(slot), stored(&hub)), (first, first, first));
    // the own read first: the wake after it still reads its message
    let read = |hub| crate::runtime::server::read_for(hub, "ann", false).unwrap();
    let mine = hub.post("bob", "say", "@ann mine").unwrap();
    let own = hub.mark_own_read(slot, mine);
    let woke = hub.post("bob", "say", "@ann woke").unwrap();
    let (text, wake) = read(&hub);
    assert!(text.contains("@ann mine") && text.contains("@ann woke"), "{text}");
    // the wake written, the own read dropped
    wake.written(true);
    drop(own);
    assert_eq!((hub.seen_at(slot), hub.kept_at(slot), stored(&hub)), (woke, woke, woke));
    // the wake dropped, the own read written: the wake's message stays unread
    let mine = hub.post("bob", "say", "@ann mine again").unwrap();
    let own = hub.mark_own_read(slot, mine);
    hub.post("bob", "say", "@ann woke again").unwrap();
    let (_, wake) = read(&hub);
    drop(wake);
    own.written(true);
    assert_eq!((hub.seen_at(slot), hub.kept_at(slot), stored(&hub)), (mine, mine, mine));
    // two wakes: the second does not keep past the first that failed
    let before = hub.kept_at(slot);
    let first = hub.post("bob", "say", "@ann first").unwrap();
    let wake = hub.mark_seen(slot, hub.seen_at(slot), first);
    let second = hub.post("bob", "say", "@ann second").unwrap();
    let next = hub.mark_seen(slot, hub.seen_at(slot), second);
    drop(wake);
    next.written(true);
    assert_eq!((hub.kept_at(slot), stored(&hub)), (before, before));
}

/// Background job `id` of conversation `s1`, ended and not told.
fn ended_job(hub: &Hub, id: &str) {
    hub.read(|s| s.job_started("s1", id, "make", "/tmp/out").and_then(|()| s.job_done("s1", id, "ended", false, "{}"))).unwrap();
}

/// Native OpenAI keeps the user item and the read in one transaction: a
/// stale read keeps the item alone; a failed one keeps neither and leaves
/// the messages unread.
#[test]
fn a_native_wake_keeps_its_item_and_read_together() {
    let (hub, slot, stored) = read_hub();
    let item = serde_json::value::to_raw_value(&serde_json::json!({"type": "message"})).unwrap();
    let items = |hub: &Hub| {
        let mut out = Vec::new();
        hub.read(|s| s.items_of("s1", &mut out)).unwrap();
        out.len()
    };
    let first = hub.post("bob", "say", "@ann first").unwrap();
    assert!(hub.mark_seen(slot, hub.seen_at(slot), first).keep_native("s1", &item, &[], || false).unwrap());
    assert_eq!((items(&hub), stored(&hub)), (1, first));
    let second = hub.post("bob", "say", "@ann second").unwrap();
    let stale = hub.mark_seen(slot, hub.seen_at(slot), second);
    hub.rewind_to("ann", first);
    assert!(stale.keep_native("s1", &item, &[], || false).unwrap());
    assert_eq!((items(&hub), stored(&hub)), (2, first));
    // a background job's end it gives is told with it; one the store does
    // not know keeps nothing
    ended_job(&hub, "b1");
    assert!(hub.mark_seen(slot, hub.seen_at(slot), second).keep_native("s1", &item, &["b1", "b2"], || false).is_err());
    assert_eq!((items(&hub), stored(&hub), hub.read(|s| s.jobs_untold("s1")).unwrap().len()), (2, first, 1));
    let third = hub.post("bob", "say", "@ann third").unwrap();
    assert!(hub.mark_seen(slot, hub.seen_at(slot), third).keep_native("s1", &item, &["b1"], || false).unwrap());
    assert_eq!((items(&hub), stored(&hub), hub.read(|s| s.jobs_untold("s1")).unwrap().len()), (3, third, 0));
    let first = third;
    let second = hub.post("bob", "say", "@ann fourth").unwrap();
    hub.read(|s| s.exec("DROP TABLE openai_items")).unwrap();
    assert!(hub.mark_seen(slot, hub.seen_at(slot), second).keep_native("s1", &item, &[], || false).is_err());
    assert_eq!((hub.seen_at(slot), stored(&hub)), (first, first));
}

/// A native wake that carries a saved answer and ordinary news keeps the
/// user item, the answer's delivery and the read in one transaction. A
/// wake whose answer was kept before, or whose transaction fails, keeps
/// none of them: its news stays unread.
#[test]
fn a_native_answer_wake_keeps_its_read_in_the_same_transaction() {
    use crate::store::questions::{Answer, Question};
    let (hub, slot, stored) = read_hub();
    hub.set_person("robin");
    let questions: Vec<Question> =
        serde_json::from_str(r#"[{"header":"Pick","question":"Which?","options":[{"label":"A","description":"a"},{"label":"B","description":"b"}]}]"#).unwrap();
    let Ask::Sent(card) = hub.open_question("ann", &questions, || false).unwrap() else { panic!("not sent") };
    assert!(hub.answer_question(card, "robin", Some(&[Answer { selected: vec![0], other: String::new() }]), true).unwrap());
    let answer = hub.read(Session::question_deliveries).unwrap()[0].id;
    let item = serde_json::value::to_raw_value(&serde_json::json!({"type": "message"})).unwrap();
    let items = |hub: &Hub| {
        let mut out = Vec::new();
        hub.read(|s| s.items_of("s1", &mut out)).unwrap();
        out.len()
    };
    let news = hub.post("bob", "say", "@ann news").unwrap();
    // and the end of a background job
    ended_job(&hub, "b1");
    let untold = |hub: &Hub| hub.read(|s| s.jobs_untold("s1")).unwrap().len();
    // the transaction fails: nothing is kept
    hub.read(|s| s.exec("ALTER TABLE openai_items RENAME TO gone")).unwrap();
    let wake = QuestionWake::new(&hub, "ann", vec![answer]);
    assert!(wake.keep_native("s1", &item, &["b1"], Some(hub.mark_seen(slot, hub.seen_at(slot), news)), || false).is_err());
    assert_eq!(hub.read(Session::question_deliveries).unwrap().len(), 1);
    assert!(hub.seen_at(slot) < answer && stored(&hub) < answer);
    assert_eq!(untold(&hub), 1);
    hub.read(|s| s.exec("ALTER TABLE gone RENAME TO openai_items")).unwrap();
    // kept: the item, the delivery, the job's end and the read together
    assert!(wake.keep_native("s1", &item, &["b1"], Some(hub.mark_seen(slot, hub.seen_at(slot), news)), || false).unwrap());
    assert!(hub.read(Session::question_deliveries).unwrap().is_empty());
    assert_eq!((items(&hub), hub.seen_at(slot), stored(&hub), untold(&hub)), (1, news, news, 0));
    // the answer was kept before: the news after it stays unread
    let later = hub.post("bob", "say", "@ann later").unwrap();
    assert!(!wake.keep_native("s1", &item, &["b1"], Some(hub.mark_seen(slot, hub.seen_at(slot), later)), || false).unwrap());
    assert_eq!((items(&hub), hub.seen_at(slot), stored(&hub)), (1, news, news));
}

/// /stop while a native wake waits for the hub's lock ends the wait while
/// another still holds the lock, and keeps neither the user item nor the
/// read: the news stays unread.
#[test]
fn a_native_wake_stopped_while_the_lock_is_held_keeps_nothing() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (hub, slot, stored) = read_hub();
    let item = serde_json::value::to_raw_value(&serde_json::json!({"type": "message"})).unwrap();
    let news = hub.post("bob", "say", "@ann news").unwrap();
    let mark = hub.mark_seen(slot, hub.seen_at(slot), news);
    let stop = Arc::new(AtomicBool::new(false));
    let (held, release) = std::sync::mpsc::channel::<()>();
    let (locked, is_locked) = std::sync::mpsc::channel();
    let holder = {
        let hub = hub.clone();
        std::thread::spawn(move || {
            hub.read(|_| {
                locked.send(()).unwrap();
                release.recv().unwrap();
            })
        })
    };
    is_locked.recv().unwrap();
    let (kept, is_kept) = std::sync::mpsc::channel();
    let keeper = {
        let stop = stop.clone();
        std::thread::spawn(move || kept.send(mark.keep_native("s1", &item, &[], || stop.load(Ordering::Acquire)).unwrap()).unwrap())
    };
    std::thread::sleep(std::time::Duration::from_millis(50));
    stop.store(true, Ordering::Release);
    // it returns while the lock is still held
    assert!(!is_kept.recv_timeout(std::time::Duration::from_secs(5)).unwrap());
    keeper.join().unwrap();
    held.send(()).unwrap();
    holder.join().unwrap();
    let mut out = Vec::new();
    hub.read(|s| s.items_of("s1", &mut out)).unwrap();
    assert!(out.is_empty());
    assert!(hub.seen_at(slot) < news && stored(&hub) < news);
}
