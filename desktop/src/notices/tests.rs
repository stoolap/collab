use std::time::Duration;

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

#[cfg(unix)]
#[test]
fn a_lost_protection_has_one_notice_that_is_the_apps_own() {
    let mut notices = Notices::default();
    let first = notices.unprotected("one", "kite");
    let notice = &first.show[0];
    assert_eq!((notice.project.as_str(), notice.text.as_str()), ("kite’s Git settings are not protected", "Restart kite in Collab to protect them again."));
    assert!(first.badge.is_none() && notices.is_own(notice.id) && notices.target(notice.id).is_none());
    let other = notices.unprotected("two", "website");
    assert!(other.close.is_empty());
    let next = notices.unprotected("one", "kite");
    assert_eq!(next.close, [notice.id]);
    let mut close = notices.clear().close;
    close.sort_unstable();
    assert_eq!(close, [other.show[0].id, next.show[0].id]);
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

/// Each new message to the person, or failed turn, gives one notice while
/// they are away, beside the waits, and counts nothing on the badge.
#[test]
fn a_message_gives_one_notice_while_the_person_is_away_and_none_in_front() {
    let message = |serial, text: &str| UnreadMessage { serial, text: text.into(), failed: false };
    let mut notices = Notices::default();
    let ask = waiting(WaitKind::Permission, 1);
    let told = notices.change("a", 0, "Alpha", false, StatusEvent::Changed, std::slice::from_ref(&ask)).show[0].id;
    let first = notices.message("a", 0, "Alpha", false, Some(&message(4, "@ada: Is the report ready?")));
    assert_eq!((first.show[0].project.as_str(), first.show[0].text.as_str()), ("Alpha", "@ada: Is the report ready?"));
    assert_eq!((first.badge, first.close.len(), notices.total()), (None, 0, 1));
    let id = first.show[0].id;
    assert_eq!((notices.target(id), notices.message_of(id), notices.message_of(told)), (Some(("a", 0)), Some(4), None));

    // the same message again, its count of the others changed: told already
    assert!(notices.message("a", 0, "Alpha", false, Some(&message(4, "@ada: Is the report ready? (+1 more)"))).show.is_empty());
    let next = notices.message("a", 0, "Alpha", false, Some(&message(5, "@ada: Is the report ready?")));
    assert_eq!((next.show.len(), next.close.as_slice()), (1, &[id][..]), "the same words are a new message");

    // read: its notice closes, and the ask that waits is not told again
    let read = notices.message("a", 0, "Alpha", false, None);
    assert_eq!((read.show.len(), read.close), (0, vec![next.show[0].id]));
    let still = notices.change("a", 0, "Alpha", false, StatusEvent::Changed, &[ask]);
    assert!(still.show.is_empty() && still.close.is_empty());

    // at the project none comes, nor later for the same message
    assert!(notices.message("a", 0, "Alpha", true, Some(&message(6, "@ada: Here."))).show.is_empty());
    assert!(notices.message("a", 0, "Alpha", false, Some(&message(6, "@ada: Here."))).show.is_empty());
    // one of an earlier run is not told, and a closed project takes its notice along
    assert!(notices.message("a", 1, "Alpha", false, Some(&message(7, "@ada: Old."))).show.is_empty());
    let open = notices.message("a", 0, "Alpha", false, Some(&message(8, "@ada: Last."))).show[0].id;
    let mut closed = notices.retire("a").close;
    closed.sort_unstable();
    assert_eq!(closed, [told, open]);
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

/// All members idle: told while the tab is not in front, in the place of the
/// project's finished tasks. What waits for the person keeps its notice.
#[test]
fn idle_members_have_one_notice_beside_what_waits_and_none_in_front() {
    let mut notices = Notices::default();
    let idle = |text: &str| StatusEvent::Idle { text: text.into() };
    assert!(notices.change("a", 0, "Alpha", true, idle("All members are idle"), &[]).show.is_empty());
    let ask = waiting(WaitKind::Permission, 1);
    let asked = notices.change("a", 0, "Alpha", false, StatusEvent::Changed, std::slice::from_ref(&ask)).show[0].id;
    let message = UnreadMessage { serial: 4, text: "@ada: Ready?".into(), failed: false };
    let told = notices.message("a", 0, "Alpha", false, Some(&message)).show[0].id;
    let task = |id| StatusEvent::TaskFinished { id, title: String::new() };
    let tasks = [1, 2].map(|id| notices.change("a", 0, "Alpha", false, task(id), &[]).show[0].id);
    let first = notices.change("a", 0, "Alpha", false, idle("All work finished · 2 tasks"), &[]);
    assert_eq!((first.show[0].project.as_str(), first.show[0].text.as_str()), ("Alpha", "All work finished · 2 tasks"));
    assert_eq!((first.close.as_slice(), first.badge), (&tasks[..], None));
    let next = notices.change("a", 0, "Alpha", false, idle("All members are idle"), &[]);
    assert_eq!((next.show[0].text.as_str(), next.close.as_slice()), ("All members are idle", &[first.show[0].id][..]));
    assert_eq!((notices.target(next.show[0].id), notices.message_of(next.show[0].id)), (Some(("a", 0)), None));
    let mut open = notices.retire("a").close;
    open.sort_unstable();
    assert_eq!(open, [asked, told, next.show[0].id]);
}

#[test]
fn an_address_window_has_one_notice_under_its_own_name_and_at_most_six_a_minute() {
    let mut notices = Notices::default();
    let start = Instant::now();
    let mut page = |at: u64, focused, request| notices.page("address-1", "127.0.0.1:8080", focused, start + Duration::from_secs(at), request);
    let show = |text: &str| Request::Show(text.into());
    let first = page(0, false, show("Another site"));
    assert_eq!((first.show[0].project.as_str(), first.show[0].text.as_str()), ("127.0.0.1:8080", "Another site"));
    assert_eq!(first.badge, None);
    let second = page(1, false, show("Next"));
    assert_eq!(second.close, [first.show[0].id]);
    let front = page(2, true, show("The person is here"));
    assert!(front.show.is_empty());
    assert_eq!(front.close, [second.show[0].id]);
    let sixth = (3..7).map(|at| page(at, false, show("More")).show[0].id).last().unwrap();
    let seventh = page(8, false, show("The seventh"));
    assert!(seventh.show.is_empty() && seventh.close.is_empty(), "over the limit the last notice stays");
    let later = page(61, false, show("A minute later"));
    assert_eq!(later.close, [sixth]);
    let id = later.show[0].id;
    assert_eq!(notices.page_of(id), Some("address-1"));
    assert_eq!(notices.target(id), None);
    assert_eq!(notices.page("address-1", "", false, start, Request::Close).close, [id]);
    assert_eq!(notices.page_of(id), None);
}

#[test]
fn an_address_window_that_closes_and_quitting_retract_its_notice() {
    let mut notices = Notices::default();
    let mut show = |label: &str| notices.page(label, "host", false, Instant::now(), Request::Show("Text".into())).show[0].id;
    let (a, b) = (show("address-1"), show("address-2"));
    let retired = notices.retire("address-1");
    assert_eq!((retired.close, retired.badge), (vec![a], None));
    let cleared = notices.clear();
    assert_eq!((cleared.close, cleared.badge), (vec![b], None));
}

#[test]
fn local_and_per_tab_waits_add_up_and_clear_without_new_notices() {
    let mut notices = Notices::default();
    let waits = [waiting(WaitKind::Permission, 1), waiting(WaitKind::Poll, 2)];
    assert_eq!(notices.change("local", 1, "Local", true, StatusEvent::Changed, &waits).badge, Some(2));
    let remote = notices.page_waiting("address-1", 3);
    assert_eq!((remote.badge, remote.show.len(), remote.close.len()), (Some(5), 0, 0));
    assert_eq!(notices.page_waiting("address-1", 3).badge, None);
    // The same group through another address has an independent count.
    assert_eq!(notices.page_waiting("address-2", 3).badge, Some(8));
    assert_eq!(notices.retire("address-2").badge, Some(5));
    assert_eq!(notices.page_waiting("address-1", 0).badge, Some(2));
    assert_eq!(notices.change("local", 1, "Local", true, StatusEvent::Changed, &[]).badge, Some(0));
}

#[test]
fn a_page_count_change_leaves_the_open_notice_alive() {
    let mut notices = Notices::default();
    let now = Instant::now();
    let id = notices.page("address-1", "site", false, now, Request::Show("Notice".into())).show[0].id;
    assert!(notices.page_waiting("address-1", 5).close.is_empty());
    assert_eq!(notices.page_of(id), Some("address-1"));
    assert_eq!(notices.page("address-1", "site", false, now, Request::Close).close, [id]);
    assert_eq!(notices.total(), 5);
}

#[test]
fn page_counts_do_not_spend_or_obey_the_notice_quota() {
    let mut notices = Notices::default();
    let now = Instant::now();
    for count in 1..=6 {
        assert_eq!(notices.page_waiting("address-1", count).badge, Some(count.into()));
        assert_eq!(notices.page("address-1", "site", false, now, Request::Show("Notice".into())).show.len(), 1);
    }
    assert!(notices.page("address-1", "site", false, now, Request::Show("Notice".into())).show.is_empty());
    assert_eq!(notices.page_waiting("address-1", 0).badge, Some(0));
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
