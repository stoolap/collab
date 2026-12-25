//! The one-time record that every member has finished its turn, as Tern and
//! the page get it.

use super::mentions::{attach, play, said, status_with};
use super::*;
use crate::agents::Status;
use crate::app::{AgentEvent, Kind};
use crate::runtime::member::TurnRetry;

const DONE: &str = "\x1b]7501;state=done:app=collab";

fn working() -> App {
    let mut app = app();
    app.agents[0].status = Status::Working;
    app.agents[0].begin_turn();
    app.events.context_auto.insert(app.agents[0].name.clone());
    app.idle.settle = Duration::from_millis(200);
    app
}

fn turn_end() -> Ev {
    Ev::Agent(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: TurnRetry::Never })
}

#[test]
fn idle_members_are_told_under_the_group_s_name_and_a_plan_that_waits_goes_first_on_the_page() {
    let mut app = working();
    app.opts.name = Some("Kite".into());
    let plan = app.entry("alice", None, Kind::Post { to_me: true }, "[plan] 1. the lexer".into(), "1. the lexer".into());
    app.entries[plan].post = 5;
    app.review.formal_plans.insert(5, true);
    let (tern, terminal, _) = Tab::new("tern", 128, 100);
    let inbox = WebScreenInbox::default();
    let web = attach(&inbox);
    play(&mut app, Some(terminal), inbox, move |tx| {
        let blocked = "\x1b]7501;state=blocked:kind=permission";
        tern.until(|s| s.starts_with(blocked));
        web.until(|s| s.starts_with(blocked));
        tx.send(turn_end()).unwrap();
        let record = tern.until(|s| s.starts_with(DONE));
        // Tern's tab has the group's name already
        assert_eq!((said(&record).as_str(), record.contains(":title=")), ("All members are idle", false), "{record:?}");
        // Tern shows what waits again
        tern.until(|s| s.starts_with(blocked));
        let page = web.until(|s| s.starts_with(DONE));
        assert!(page.contains(":title=S2l0ZQ==:msg="), "{page:?}");
        assert_eq!(said(&page), "@alice's plan #5 waits for your approval · All members are idle");
    });
}

/// The page tells collab only that its notice was clicked.
#[test]
fn a_click_on_the_idle_notice_opens_the_message_that_waits() {
    let mut app = working();
    let inbox = WebScreenInbox::default();
    let web = attach(&inbox);
    play(&mut app, None, inbox, move |tx| {
        web.until(status_with("working"));
        tx.send(post_to_person(8, "Ready?")).unwrap();
        tx.send(turn_end()).unwrap();
        assert_eq!(said(&web.until(|s| s.starts_with(DONE))), "@alice: Ready? · All members are idle");
        web.event(json!({"ev":"returned","covered":false}));
        web.until(|s| s.starts_with("\x1b]7501;state=idle"));
    });
    assert!(app.unread.is_empty());
}

/// The page shows 120 UTF-16 units of a notice: a long message leaves room
/// for the idle text, is not cut inside an emoji, and is what a click opens.
#[test]
fn a_long_message_that_waits_leaves_room_for_the_idle_text() {
    const FAMILY: &str = "👩‍👩‍👧‍👦";
    let mut app = working();
    let inbox = WebScreenInbox::default();
    let web = attach(&inbox);
    play(&mut app, None, inbox, move |tx| {
        web.until(status_with("working"));
        tx.send(post_to_person(8, &FAMILY.repeat(17))).unwrap();
        tx.send(turn_end()).unwrap();
        let text = said(&web.until(|s| s.starts_with(DONE)));
        // 120 - 23 for the idle text - 1 for the … - 8 for the name: 88 units, 11 to an emoji
        assert_eq!(text, format!("@alice: {}… · All members are idle", FAMILY.repeat(8)));
        assert_eq!(text.encode_utf16().count(), 120);
        web.event(json!({"ev":"returned","covered":false}));
        web.until(|s| s.starts_with("\x1b]7501;state=idle"));
    });
    assert!(app.unread.is_empty());
}

#[test]
fn quitting_ends_the_wait_for_the_group_to_settle() {
    let mut app = working();
    app.idle.settle = Duration::from_secs(3600);
    let inbox = WebScreenInbox::default();
    let web = attach(&inbox);
    let start = Instant::now();
    play(&mut app, None, inbox, move |tx| {
        web.until(status_with("working"));
        tx.send(turn_end()).unwrap();
        web.until(|s| s.starts_with("\x1b]7501;state=idle"));
    });
    assert!(start.elapsed() < Duration::from_secs(20));
}

/// A name that makes the record too long for the page is left out of it.
#[test]
fn a_long_name_is_left_out_of_the_page_s_record() {
    let mut app = working();
    app.opts.name = Some("k".repeat(1600));
    let inbox = WebScreenInbox::default();
    let web = attach(&inbox);
    play(&mut app, None, inbox, move |tx| {
        web.until(|s| s.starts_with("\x1b]7501;state=working"));
        tx.send(turn_end()).unwrap();
        let record = web.until(|s| s.starts_with(DONE));
        assert!(!record.contains(":title="), "{} bytes", record.len());
        assert_eq!(said(&record), "All members are idle");
    });
}
