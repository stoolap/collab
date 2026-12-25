//! Each thing that comes for the person is one event of the status, and one
//! notification in Tern.

use super::*;
use crate::app::base64;
use crate::app::news::Seen;
use crate::app::startup::StatusMsg;

const IDLE: &str = "\x1b]7501;state=idle:app=collab\x1b\\";

/// The status part of the screen loop.
struct Status {
    app: App,
    msg: StatusMsg,
    reported: String,
}

impl Status {
    fn new() -> Self {
        let mut status = Self { app: app(), msg: StatusMsg::default(), reported: String::new() };
        status.app.tern = true;
        assert!(status.pass().unwrap().starts_with("\x1b]7501;state=idle:"));
        status
    }

    /// One pass: what Tern gets, if anything.
    fn pass(&mut self) -> Option<String> {
        let mut out = String::new();
        self.app.program_status(&mut out, &mut self.msg);
        let record = self.app.tern_status(&out, &self.reported).map(|record| record.into_owned());
        if record.is_some() {
            self.reported = out;
        }
        record
    }

    /// The pass after something new: its state and text, told as a new event.
    #[track_caller]
    fn told(&mut self, state: &str, text: &str) {
        let (event, waited) = (self.app.news.event, self.reported.contains("state=blocked") || self.reported.contains("state=error"));
        let record = self.pass().expect("no record");
        let mut expected = if waited { IDLE.to_owned() } else { String::new() };
        expected.push_str(&format!("\x1b]7501;state={state}:app=collab:msg="));
        base64(text, &mut expected);
        expected.push_str("\x1b\\");
        assert_eq!((record.as_str(), self.msg.text.as_str()), (expected.as_str(), text));
        assert!(self.app.news.event > event, "{text}: not a new event");
        assert_eq!(self.pass(), None, "{text}: told twice");
    }

    /// A pass after something went: the state and text now, no new event.
    #[track_caller]
    fn back(&mut self, state: &str, text: &str) {
        let event = self.app.news.event;
        let record = self.pass().expect("no record");
        assert!(record.starts_with(&format!("\x1b]7501;state={state}:")), "{record:?}");
        assert_eq!(self.msg.text, text);
        assert_eq!(self.app.news.event, event, "{text}: told again");
        assert_eq!(self.pass(), None);
    }

    fn say(&mut self, id: i64, body: &str) -> usize {
        self.app.posted(crate::runtime::hub::Posted {
            id,
            author: "bob".into(),
            kind: "answer".into(),
            body: format!("@robin {body}"),
            mentions: vec!["robin".into()],
            about: Default::default(),
        });
        self.app.entries.len() - 1
    }

    fn fail(&mut self) -> usize {
        self.app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: "Local fixture.".into(), retry: Never });
        self.app.unseen_failures().next().unwrap().1
    }

    fn click(&mut self, entry: Option<u64>) -> Effect {
        let event = serde_json::json!({"ev":"returned","covered":false,"entry":entry});
        self.app.tsp_input(Input::Event(tern_sdk::Event::decode(event.as_object().unwrap().clone())), "s1", &mut true)
    }
}

const FAILED: &str = "@alice's turn failed: See the error in the transcript.";

#[test]
fn each_message_is_one_event_and_a_changed_count_is_none() {
    let mut status = Status::new();
    let first = status.say(1, "The report?");
    status.told("blocked:kind=question", "@bob: The report?");
    // the same words a moment later are a new message
    status.say(2, "The report?");
    status.told("blocked:kind=question", "@bob: The report? (+1 more)");
    // two in one pass are one event, with the count of the others
    status.say(3, "Third.");
    status.say(4, "Fourth.");
    status.told("blocked:kind=question", "@bob: Fourth. (+3 more)");
    status.app.unread.retain(|&ix| ix != first);
    status.back("blocked:kind=question", "@bob: Fourth. (+2 more)");
    // read before a pass: nothing to tell
    let event = status.app.news.event;
    let read = status.say(5, "Fifth.");
    status.app.read(Some(read));
    status.app.panel = None;
    status.app.on_msg(Msg::Read(None));
    status.pass();
    assert_eq!(status.app.news.event, event);
}

#[test]
fn an_ask_or_a_failure_that_was_told_is_not_told_again_after_the_message() {
    let mut status = Status::new();
    let _answer = decision_ask(&mut status.app, "ask");
    status.pass().unwrap();
    let ask = status.msg.text.clone();
    assert!(ask.starts_with("@alice asks: "), "{ask}");
    let message = status.say(1, "The report?");
    status.told("blocked:kind=permission", &format!("@bob: The report? · {ask}"));
    status.app.unread.retain(|&ix| ix != message);
    status.back("blocked:kind=permission", &ask);

    let mut status = Status::new();
    status.fail();
    status.told("error", FAILED);
    let message = status.say(1, "The report?");
    status.told("blocked:kind=question", &format!("@bob: The report? · {FAILED}"));
    status.app.unread.retain(|&ix| ix != message);
    status.back("error", FAILED);
}

#[test]
fn whatever_comes_while_another_waits_is_told() {
    // an ask, a plan and a failed turn after a message
    let mut status = Status::new();
    status.say(1, "The report?");
    status.told("blocked:kind=question", "@bob: The report?");
    let _first = decision_ask(&mut status.app, "first");
    let event = status.app.news.event;
    let record = status.pass().unwrap();
    assert!(record.starts_with(&format!("{IDLE}\x1b]7501;state=blocked:kind=permission:")), "{record:?}");
    assert!(status.app.news.event > event && status.msg.text.starts_with("@alice asks: "), "{}", status.msg.text);
    // a second ask waits behind the first one, and is told
    let (event, first) = (status.app.news.event, status.msg.text.clone());
    let _second = decision_ask(&mut status.app, "second");
    assert!(status.pass().unwrap().starts_with(IDLE));
    assert!(status.app.news.event > event);
    assert_eq!(status.msg.text, format!("{first} · {first}"));

    let mut status = Status::new();
    status.say(1, "The report?");
    status.told("blocked:kind=question", "@bob: The report?");
    status.fail();
    status.told("error", FAILED);

    let mut status = Status::new();
    status.say(1, "The report?");
    status.told("blocked:kind=question", "@bob: The report?");
    let plan = status.app.entry("alice", None, Kind::Post { to_me: true }, "[plan] 1. the lexer".into(), "1. the lexer".into());
    status.app.entries[plan].post = 5;
    status.app.review.formal_plans.insert(5, true);
    status.app.unread.push(plan);
    status.app.arrived(plan);
    status.told("blocked:kind=permission", "@alice's plan #5 waits for your approval");
}

/// The click opens what the notification named, not what the state is of.
#[test]
fn a_click_opens_the_message_that_the_notification_named() {
    let mut status = Status::new();
    let _answer = decision_ask(&mut status.app, "ask");
    status.pass().unwrap();
    let older = status.say(1, "The report?");
    let newer = status.say(2, "And the plan?");
    status.pass().unwrap();
    assert!(status.click(None).caret.is_some());
    assert!(status.app.panel == Some((Panel::Inbox, 0)) && status.app.reading == Some(newer));

    // a local project's notice names its message by its serial
    let mut status = Status::new();
    let _answer = decision_ask(&mut status.app, "ask");
    let message = status.say(1, "The report?");
    let failed = status.fail();
    status.pass().unwrap();
    let serial = |status: &Status, ix: usize| Some(status.app.entries[ix].serial);
    let line = serial(&status, failed);
    assert_eq!(status.click(line).reveal, line);
    assert!(status.app.reading.is_none());
    status.click(serial(&status, message));
    assert_eq!(status.app.reading, Some(message));
    // read since: the click opens what waits now, the ask in the dock
    status.app.on_msg(Msg::Read(None));
    status.app.on_msg(Msg::Inbox);
    status.click(serial(&status, message));
    assert!(status.app.reading.is_none() && older < newer);
}

/// Tern shows the pane, but not whether its window is in front: a message in
/// the open conversation is read, and Tern still gets it once.
#[test]
fn a_message_read_as_it_comes_in_tern_is_told_there_once() {
    let mut status = Status::new();
    let first = status.say(71, "Which lexer?");
    status.told("blocked:kind=question", "@bob: Which lexer?");
    status.app.open_message(first);
    status.app.seen_at(Seen::Tern);
    assert_eq!(status.pass(), None, "read, the conversation holds the same wait");
    status.say(72, "re://71 The new one.");
    assert!(status.app.unread.is_empty());
    status.told("blocked:kind=question", "@bob: The new one.");
    // the idle record ends nothing: the conversation stays open and held
    assert!(status.app.surface.held.is_some() && status.app.reading.is_some());
    status.app.on_msg(Msg::Read(None));
    status.app.on_msg(Msg::Inbox);
    assert!(status.pass().unwrap().starts_with("\x1b]7501;state=idle:"));
    assert_eq!(status.app.news.read_in_tern, None);
}

/// An event name that this collab does not know does nothing: a page of a
/// later version can send one.
#[test]
fn an_unknown_event_is_skipped() {
    let mut status = Status::new();
    status.say(1, "The report?");
    status.pass().unwrap();
    let mut visible = true;
    let event = serde_json::json!({"ev":"later","here":false});
    status.app.tsp_input(Input::Event(tern_sdk::Event::decode(event.as_object().unwrap().clone())), "s1", &mut visible);
    assert!(visible && status.app.unread.len() == 1 && status.pass().is_none());
}
