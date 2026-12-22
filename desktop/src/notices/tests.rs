use super::*;

fn waiting(kind: WaitKind, key: i64) -> Waiting {
    Waiting { kind, key, member: "Ada".into(), text: "Private details".into() }
}

#[test]
fn an_update_notifies_once_per_version_only_without_a_visible_chooser() {
    let mut notices = Notices::default();
    assert!(notices.update_ready("1.2.0", true).show.is_empty());
    let first = notices.update_ready("1.2.0", false);
    let id = first.show[0].id;
    assert!(first.show[0].text.contains("1.2.0"));
    assert_eq!(first.badge, None);
    assert_eq!(notices.update, Some(id));
    assert_eq!(notices.target(id), None);
    assert!(notices.update_ready("1.2.0", false).show.is_empty());
    let next = notices.update_ready("1.2.1", false);
    assert_eq!(next.close, vec![id]);
    assert_eq!(notices.clear().close, vec![next.show[0].id]);
    assert_eq!(notices.update, None);
}

#[test]
fn notices_follow_two_projects_without_replaying_focused_or_answered_items() {
    let mut notices = Notices::default();
    let permission = waiting(WaitKind::Permission, 1);
    let question = waiting(WaitKind::Question, 1);
    let plan = waiting(WaitKind::Plan, 1);
    let poll = waiting(WaitKind::Poll, 1);
    let change = notices.change("a", 0, "Alpha", true, StatusEvent::Changed, std::slice::from_ref(&permission));
    assert!(change.show.is_empty());
    assert_eq!(change.badge, Some(1));
    let change = notices.change("b", 0, "Beta", false, StatusEvent::Changed, &[question.clone(), plan, poll]);
    assert_eq!(change.badge, Some(4));
    assert_eq!(change.show.len(), 3);
    assert!(change.show.iter().all(|n| n.project == "Beta" && !n.text.contains("Private details")));
    let ids: Vec<_> = change.show.iter().map(|n| n.id).collect();
    assert_eq!(notices.target(ids[0]), Some(("b", 0)));

    let change = notices.change("a", 0, "Alpha", false, StatusEvent::Changed, &[permission]);
    assert!(change.show.is_empty());
    assert_eq!(change.badge, None);
    let mut change = notices.change("b", 0, "Beta", false, StatusEvent::Changed, &[question]);
    assert!(change.show.is_empty());
    change.close.sort_unstable();
    assert_eq!(change.close, ids[1..]);
    assert_eq!(change.badge, Some(2));
    assert_eq!(notices.target(ids[2]), None);
    assert_eq!(notices.retire("a").badge, Some(1));
    let retired = notices.retire("b");
    assert_eq!(retired.close, vec![ids[0]]);
    assert_eq!(retired.badge, Some(0));
}

#[test]
fn tasks_do_not_count_toward_the_badge_and_old_generations_cannot_activate() {
    let mut notices = Notices::default();
    let event = StatusEvent::TaskFinished { id: 1, title: "Private task title".into() };
    let change = notices.change("a", 0, "Alpha", false, event.clone(), &[]);
    assert_eq!(change.badge, None);
    assert_eq!(change.show[0].text, "A task finished");
    let id = change.show[0].id;
    assert_eq!(notices.target(id), Some(("a", 0)));
    assert!(notices.change("a", 0, "Alpha", false, event.clone(), &[]).show.is_empty());
    let restarted = notices.change("a", 1, "Alpha", false, StatusEvent::Changed, &[]);
    assert_eq!(restarted.close, vec![id]);
    assert_eq!(notices.target(id), None);
    assert!(notices.change("a", 0, "Alpha", false, event, &[]).show.is_empty());
}

#[test]
fn quitting_retracts_waiting_and_finished_notices_for_all_projects() {
    let mut notices = Notices::default();
    let a = notices.change("a", 0, "Alpha", false, StatusEvent::Changed, &[waiting(WaitKind::Permission, 3)]);
    let b = notices.change("b", 1, "Beta", false, StatusEvent::TaskFinished { id: 7, title: String::new() }, &[]);
    let (a, b) = (a.show[0].id, b.show[0].id);
    let mut cleared = notices.clear();
    cleared.close.sort_unstable();
    assert_eq!(cleared.close, [a, b]);
    assert_eq!(cleared.badge, Some(0));
    assert_eq!(notices.target(a), None);
    assert_eq!(notices.target(b), None);
    assert!(notices.clear().close.is_empty());
}
