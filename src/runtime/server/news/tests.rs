use super::*;

fn session() -> Session {
    let db = Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    Session::new(db).unwrap()
}

fn fill(s: &Session, from: i64, to: i64) {
    for id in from..=to {
        s.post(id, "bob", "finding", "ordinary news", &About::default()).unwrap();
    }
}

fn check_idle_task_notices(fill_count: i64) {
    let s = session();
    fill(&s, 1, fill_count);
    let last = fill_count + 3;
    for (id, whom, step, body) in [
        (last - 2, Some("ann"), store::IDLE_TASK_WAKE, "For Ann only"),
        (last - 1, Some("cara"), store::IDLE_TASK_ADVISOR, "For Cara only"),
        (last, None, store::IDLE_TASK_WAKE, "Legacy unaddressed notice"),
    ] {
        s.post(id, SYSTEM, "task", body, &About { whom: whom.map(str::to_owned), ..About::of(SYSTEM, None, Some(step)) }).unwrap();
    }
    for (reader, theirs, other) in [("ann", "For Ann only", "For Cara only"), ("cara", "For Cara only", "For Ann only")] {
        let mut out = String::new();
        assert_eq!(news(&s, reader, None, &[], 0, &mut out).unwrap(), last);
        assert_eq!(out.contains("The latest, from"), fill_count > 0);
        assert!(out.contains(theirs) && !out.contains(other), "{out}");
        assert!(out.contains("Legacy unaddressed notice"), "{out}");
    }
    let mut history = Vec::new();
    s.messages_before(last + 1, 3, &mut history).unwrap();
    assert_eq!(history.into_iter().map(|m| m.body).collect::<Vec<_>>(), ["For Ann only", "For Cara only", "Legacy unaddressed notice"]);
}

#[test]
fn normal_read_filters_idle_task_notices_by_recipient() {
    check_idle_task_notices(0);
}

#[test]
fn catch_up_read_filters_idle_task_notices_by_recipient() {
    check_idle_task_notices(READ_LIMIT);
}

fn check_replaced_plan_read(fill_count: i64) {
    let s = session();
    fill(&s, 1, fill_count);
    let old = fill_count + 1;
    let next = old + 1;
    let about = About::of("author", None, Some("plan.review"));
    let original = "Original heading\nOriginal plan body";
    let revised = format!("Revised heading\n{}\nRevised end", "details ".repeat(1500));
    s.post_plan(old, "author", original, &about).unwrap();
    s.post_plan(next, "author", &revised, &about).unwrap();
    s.post_plan(next + 1, "another", "Separate heading\nSeparate details", &about).unwrap();
    let mut out = String::new();
    assert_eq!(news(&s, "ann", None, &[], 0, &mut out).unwrap(), next + 1);
    assert_eq!(out.contains("The latest, from"), fill_count > 0);
    assert!(out.contains(&format!("#{old} author [plan] Replaced by plan #{next}.\n")) && !out.contains(original), "{out}");
    assert!(out.contains(&revised) && out.contains("Separate heading\nSeparate details"), "{out}");
    let mut before = Vec::new();
    s.messages_before(next, 1, &mut before).unwrap();
    assert_eq!(before[0].body, original);
}

#[test]
fn a_normal_read_gives_a_replaced_plan_as_one_line() {
    check_replaced_plan_read(0);
}

#[test]
fn a_catch_up_read_gives_a_replaced_plan_as_one_line() {
    check_replaced_plan_read(READ_LIMIT);
}

#[test]
fn a_read_can_see_the_replacement_step_before_the_replacement_body() {
    let s = session();
    let about = About::of("author", None, Some("plan.review"));
    s.post_plan(1, "author", "Original body", &about).unwrap();
    s.set_plan(1, "plan.replaced:2").unwrap();
    let mut out = String::new();
    assert_eq!(news(&s, "ann", None, &[], 0, &mut out).unwrap(), 1);
    assert_eq!(out, "#1 author [plan] Replaced by plan #2.\n");
    s.post_plan(2, "author", "New heading\nNew body", &about).unwrap();
    out.clear();
    assert_eq!(news(&s, "ann", None, &[], 1, &mut out).unwrap(), 2);
    assert_eq!(out, "#2 author [plan] New heading\nNew body\n");
}

#[test]
fn catch_up_keeps_the_latest_result_for_each_older_task() {
    let s = session();
    for id in 1..=8 {
        s.add_task(id, &format!("Title {id}"), "bob", None, None).unwrap();
    }
    s.add_task(9, &format!("{}\nnot part of the title", "字".repeat(100)), "bob", None, None).unwrap();
    let notice = |id, task, kind, step, actor, owner: Option<&str>, sha: Option<&str>, body| {
        let about = About { whom: owner.map(str::to_owned), sha: sha.map(str::to_owned), ..About::of(actor, Some(task), Some(step)) };
        s.post(id, SYSTEM, kind, body, &about).unwrap();
    };
    notice(1, 2, "review", "review.back", "bob", Some("ann"), Some("ab123456"), "send back");
    notice(2, 2, "merge", "merge.ok", "ann", None, Some("ff234567"), "merged later");
    notice(3, 2, "review", "review.approve", "bob", Some("ann"), Some("ff234567"), "approved after merge");
    notice(4, 1, "review", "review.approve", "bob", Some("ann"), None, NO_COMMIT_END);
    notice(5, 3, "review", "review.back", "bob", Some("alice"), None, "sent back without a commit");
    notice(6, 4, "drop", "drop.drop", "bob", None, None, "dropped");
    notice(7, 5, "review", "review.approve", "bob", Some("alice"), Some("abcd9876"), "approved, not merged");
    notice(8, 6, "drop", "drop.give", "alice", None, None, "gave back");
    notice(9, 7, "check", "check.alone", "alice", None, Some("c1234567"), "✓ passed: it made no commit, so nothing of it merges");
    notice(10, 8, "done", "done.alone", "alice", None, None, "finished");
    notice(11, 9, "drop", "drop.drop", "bob", None, None, "dropped long title");
    fill(&s, 12, 200);
    notice(201, 5, "merge", "merge.ok", "alice", None, Some("abcd9876"), "recent merge, already shown whole");
    let mut out = String::new();
    assert_eq!(news(&s, "ann", None, &[], 0, &mut out).unwrap(), 201);
    let results = out.split_once("Task results:\n").expect("results are lost from the older page").1.split_once("\nThe latest,").unwrap().0;
    let expected = format!(
        "- task 1 done, no commit: Title 1\n- task 2 merged ff23456: Title 2\n- task 9 dropped: {}\n- task 8 done, no commit: Title 8\n- task 7 done, no commit: Title 7\n- task 4 dropped: Title 4\n- task 3 sent back: Title 3\n",
        "字".repeat(40),
    );
    assert_eq!(results, expected);
    assert!(out.ends_with("#201 collab [merge] recent merge, already shown whole\n"));
}

#[test]
fn catch_up_without_results_keeps_its_previous_bytes() {
    let s = session();
    s.post(1, "reader", "say", "Look here.", &About::default()).unwrap();
    fill(&s, 2, 201);
    let mut out = String::new();
    assert_eq!(news(&s, "ann", None, &[], 0, &mut out).unwrap(), 201);
    let mut expected = "You missed 171 messages, #1 to #171. Of those, below are only the ones that mention you \
        and the user's, whole, and older plans and decisions, shortened if needed; `read` with before=N shows the messages before #N whole.\n\
        #1 reader [say] Look here.\n\nThe latest, from #172:\n"
        .to_owned();
    for id in 172..=201 {
        let _ = writeln!(expected, "#{id} bob [finding] ordinary news");
    }
    assert_eq!(out, expected);
}

#[test]
fn catch_up_reserves_space_for_the_user_and_points_to_results_that_do_not_fit() {
    for important in [false, true] {
        let s = session();
        if important {
            for id in 1..=4 {
                let body = format!("Keep {id} {}", "x".repeat(8085));
                s.post(id, "reader", "say", &body, &About::default()).unwrap();
            }
        }
        let first = if important { 5 } else { 1 };
        let title = "字".repeat(100);
        for id in first..=100 {
            let owner = if id == first { "ann" } else { "bob" };
            s.add_task(id, &title, owner, None, None).unwrap();
            s.post(id, SYSTEM, "merge", "merged", &About { sha: Some("ab123456".into()), ..About::of(owner, Some(id), Some("merge.ok")) }).unwrap();
        }
        fill(&s, 101, 230);
        let mut out = String::new();
        assert_eq!(news(&s, "ann", None, &[], 0, &mut out).unwrap(), 230);
        let older = out.split_once('\n').unwrap().1.split_once("\nThe latest,").unwrap().0;
        assert!(older.len() <= CATCH_UP_BYTES);
        if important {
            for id in 1..=4 {
                assert!(older.contains(&format!("#{id} reader [say] Keep {id} ")));
            }
            assert!(!older.contains("- task "), "task results may not displace the user's lines");
        } else {
            assert!(older.len() <= TASK_RESULTS_BYTES);
            assert!(older.starts_with("Task results:\n- task 1 merged ab12345"));
            assert!(!older.contains("- task 2 merged"), "at least one result must be omitted");
        }
        let footer = older.lines().last().unwrap();
        let predicate = footer.strip_prefix("More results: use `query` on messages with `").unwrap().strip_suffix("`.").unwrap();
        let mut found = String::new();
        s.query(&format!("SELECT COUNT(*) FROM messages WHERE {predicate}"), 1024, &mut found).unwrap();
        assert!(found.lines().any(|l| l == (101 - first).to_string()), "{found}");
    }
}
