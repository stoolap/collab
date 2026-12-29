//! A message for the person reaches Tern and the page whatever else waits,
//! and is read only where the person is.

use super::*;
use crate::app::{AskState, Kind};
use crate::runtime::hub::Posted;

/// Runs the screen loop with fake terminals while `script` plays the person
/// and the members.
pub(super) fn play(
    app: &mut App,
    tern: Option<Memory>,
    inbox: WebScreenInbox,
    script: impl FnOnce(&mpsc::Sender<Ev>) + Send + std::panic::UnwindSafe + 'static,
) {
    let (hub, server) = crate::runtime::server::start(&app.paths).unwrap();
    app.hub = hub;
    app.tern = true;
    let session = tern.map(|terminal| {
        let counted = frames::Counted::new(terminal, app.surface.wire.clone());
        Session::with_terminal(counted, super::super::super::options().record(None)).unwrap().unwrap()
    });
    let (tx, rx) = mpsc::channel();
    let driver = thread::spawn(move || {
        let events = tx.clone();
        let played = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| script(&events)));
        // not `/quit`: a hidden page or an open reply does not take it
        let _ = tx.send(Ev::Stop);
        played
    });
    let run = app.run_tsp_screens(session, Some(inbox), rx, &mut Some(server), &mut false, None);
    driver.join().unwrap().unwrap();
    run.unwrap();
}

pub(super) fn attach(inbox: &WebScreenInbox) -> Tab {
    let (web, terminal, wake) = Tab::new("collab-web", 128, 70);
    assert!(inbox.attach(inbox.reserve(), Box::new(terminal), wake));
    web
}

/// The text of a status record.
pub(super) fn said(record: &str) -> String {
    let msg = record.rsplit_once(":msg=").map_or("", |(_, rest)| rest.split([':', '\x1b']).next().unwrap());
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (mut bytes, mut bits, mut held) = (Vec::new(), 0, 0_u32);
    for c in msg.bytes().take_while(|&c| c != b'=') {
        held = held << 6 | alphabet.iter().position(|&a| a == c).unwrap() as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((held >> bits) as u8);
        }
    }
    String::from_utf8(bytes).unwrap()
}

pub(super) fn status_with(text: &str) -> impl Fn(&str) -> bool + '_ {
    move |s| s.contains("\x1b]7501;state=") && said(s).contains(text)
}

/// Someone's question that the person opened in My messages, bob's answer
/// in the same conversation to come.
fn open_conversation(app: &mut App) {
    app.posted(Posted {
        id: 7,
        author: "alice".into(),
        kind: "question".into(),
        body: "@robin which lexer?".into(),
        mentions: vec!["robin".into()],
        about: Default::default(),
    });
    let first = app.entries.len() - 1;
    app.panel = Some((Panel::Inbox, 0));
    app.read(Some(first));
    app.surface.held = None;
}

fn answer(id: i64, body: &str) -> Ev {
    post_to_person(id, &format!("re://7 {body}"))
}

/// The number of the event in the page's record.
fn event(record: &str) -> u64 {
    record.split(":event=").nth(1).unwrap().split(':').next().unwrap().parse().unwrap()
}

/// Two messages a second apart are two events on the page and two
/// notifications in Tern; an ask that comes after them is one more.
#[test]
fn each_mention_is_a_new_event_on_the_page_and_in_tern() {
    let mut app = app();
    let (tern, terminal, _) = Tab::new("tern", 128, 100);
    let inbox = WebScreenInbox::default();
    let web = attach(&inbox);
    play(&mut app, Some(terminal), inbox, move |tx| {
        let idle = "\x1b]7501;state=idle:app=collab\x1b\\";
        tern.until(|s| s.starts_with("\x1b]7501;state=idle"));
        web.until(|s| s.starts_with("\x1b]7501;state=idle"));
        tx.send(post_to_person(8, "The report?")).unwrap();
        let first = event(&web.until(status_with("The report?")));
        assert!(tern.until(status_with("The report?")).starts_with(QUESTION), "nothing waited before");
        thread::sleep(Duration::from_secs(1));
        tx.send(post_to_person(9, "The report?")).unwrap();
        let record = web.until(status_with("(+1 more)"));
        assert!(event(&record) >= first + 1000 && !record.contains(idle));
        let second = tern.until(status_with("(+1 more)"));
        assert!(second.starts_with(&format!("{idle}{QUESTION}")) && !second.contains(":event="), "{second:?}");
    });
}

/// Tern shows the pane, but the person last used a page that no longer has
/// the focus: they are at neither, so the message stays unread.
#[test]
fn a_shown_pane_does_not_read_for_a_person_who_last_used_the_page() {
    let mut app = app();
    open_conversation(&mut app);
    let (tern, terminal, _) = Tab::new("tern", 128, 100);
    let inbox = WebScreenInbox::default();
    let web = attach(&inbox);
    play(&mut app, Some(terminal), inbox, move |tx| {
        tern.until(|s| s.starts_with("\x1b]7501;state=idle"));
        web.until(|s| s.starts_with("\x1b]7501;state=idle"));
        web.ack(&web.frame_with(EDITOR));
        // a press that leaves the conversation open
        web.input.send(Some(b"q".to_vec())).unwrap();
        // The page's inputs keep their order: the frame with the number says
        // that the loop has the `here` before it.
        let here = |here: bool, n: u64| {
            web.event(json!({"ev":"here","here":here}));
            web.event(json!({"ev":"typed","n":n}));
            web.ack(&web.frame_with(&format!(r#""typed":{n}"#)));
        };
        here(true, 1);
        tx.send(answer(8, "Read here.")).unwrap();
        web.ack(&web.frame_with("Read here."));
        here(false, 2);
        tx.send(answer(9, "Not seen.")).unwrap();
        // the one read at the page is not in the count
        let record = web.until(status_with("Not seen."));
        assert!(record.starts_with(QUESTION) && !record.contains(":quiet=1") && !said(&record).contains("more"), "{}", said(&record));
        assert_eq!(said(&tern.until(status_with("Not seen."))), said(&record));
        web.event(json!({"ev":"here","here":true}));
        web.until(|s| s.starts_with("\x1b]7501;state=idle"));
    });
}

#[test]
fn a_mention_reaches_the_page_while_an_ask_a_plan_or_a_failed_turn_waits() {
    for waits in ["ask", "plan", "failure"] {
        let mut app = app();
        match waits {
            "ask" => {
                let ask = app.entry("alice", Some(0), Kind::Ask(AskState::Pending), "Bash ls".into(), String::new());
                app.asks.push_back(ask);
            }
            "plan" => {
                let plan = app.entry("alice", None, Kind::Post { to_me: true }, "[plan] 1. the lexer".into(), "1. the lexer".into());
                app.entries[plan].post = 5;
                app.review.formal_plans.insert(5, true);
            }
            _ => {
                let failed = app.entry("alice", Some(0), Kind::Info, "@alice's turn failed".into(), String::new());
                app.surface.unseen_failures.insert(0, (failed, "See the error in the transcript."));
            }
        }
        let inbox = WebScreenInbox::default();
        let web = attach(&inbox);
        play(&mut app, None, inbox, move |tx| {
            web.until(|s| s.starts_with("\x1b]7501;state=blocked:kind=permission") || s.starts_with("\x1b]7501;state=error"));
            web.event(json!({"ev":"visible","sf":"s1","visible":false}));
            tx.send(post_to_person(8, "Is the report ready?")).unwrap();
            let status = web.until(status_with("Is the report ready?"));
            assert!(said(&status).starts_with("@alice: Is the report ready?"), "{waits}: {}", said(&status));
        });
    }
}

/// The page's focus alone is no input that draws: the count must not wait
/// for the next one.
#[test]
fn a_message_read_as_the_page_gets_the_focus_leaves_the_count_at_once() {
    let mut app = app();
    open_conversation(&mut app);
    let inbox = WebScreenInbox::default();
    let web = attach(&inbox);
    play(&mut app, None, inbox, move |tx| {
        web.until(|s| s.starts_with("\x1b]7501;state=idle"));
        web.event(json!({"ev":"here","here":false}));
        thread::sleep(Duration::from_millis(100));
        tx.send(answer(8, "The new one.")).unwrap();
        web.frame_with("messages · 1 new");
        web.event(json!({"ev":"here","here":true}));
        web.until(|s| s.starts_with("\x1b_tsp;f;") && s.contains("messages") && !s.contains("messages · 1 new"));
    });
}

#[test]
fn a_message_in_the_open_conversation_stays_unread_while_the_page_is_hidden() {
    let mut app = app();
    open_conversation(&mut app);
    let inbox = WebScreenInbox::default();
    let web = attach(&inbox);
    play(&mut app, None, inbox, move |tx| {
        web.until(|s| s.starts_with("\x1b]7501;state=idle"));
        web.event(json!({"ev":"visible","sf":"s1","visible":false}));
        thread::sleep(Duration::from_millis(100));
        tx.send(answer(8, "The new one.")).unwrap();
        web.until(status_with("The new one."));
        // back on the tab, with no click
        web.event(json!({"ev":"visible","sf":"s1","visible":true}));
        web.until(|s| s.starts_with("\x1b]7501;state=idle"));
    });
}
