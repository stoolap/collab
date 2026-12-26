//! What came while the page was hidden is read only when the person gets to
//! see it, whichever way they come back.

use super::*;
use crate::app::Kind;
use crate::app::news::Seen;
use crate::runtime::hub::Posted;

impl SlowPage {
    fn say(&mut self, id: i64, body: &str) -> usize {
        let Ev::Post(post) = post_to_person(id, body) else { unreachable!() };
        self.app.posted(post);
        self.app.entries.len() - 1
    }

    fn visible(&mut self, visible: bool) {
        self.tab.event(json!({"ev":"visible","sf":"s1","visible":visible}));
        self.taken();
    }

    /// The system notice clicked, for the entry `ix` if it named one.
    fn notice(&mut self, covered: bool, ix: Option<usize>) {
        let entry = ix.map(|ix| self.app.entries[ix].serial);
        self.tab.event(json!({"ev":"returned","covered":covered,"entry":entry}));
        self.taken();
    }

    /// Draws, whether or not that changes what the page shows.
    fn redraw(&mut self) {
        wake_loop(&mut self.browser, &mut self.app, &self.events, |b, _| b.wants_ticks());
        assert!(self.browser.draw(&mut self.app, true, Instant::now()));
    }

    fn status(&mut self) {
        self.app.program_status(&mut String::new(), &mut Default::default());
    }

    /// The posts that are read though their conversation does not show.
    fn lost(&self, posts: &[usize]) -> Vec<usize> {
        let shown = self.app.reply_index().map_or_else(Vec::new, |i| self.app.thread(i));
        posts.iter().copied().filter(|ix| !self.app.unread.contains(ix) && !shown.contains(ix)).collect()
    }
}

#[test]
fn no_way_back_reads_a_message_that_does_not_show() {
    let mut lost = Vec::new();
    for left in ["nothing", "draft", "panel", "conversation"] {
        for way in ["tab", "notice", "tab, then notice", "input"] {
            for posts in 1..=2 {
                let mut page = SlowPage::new(if left == "draft" { "half a draft" } else { "" });
                match left {
                    "panel" => page.app.panel = Some((Panel::Tasks, 0)),
                    "conversation" => {
                        let other = page.say(1, "Another matter.");
                        page.app.open_message(other);
                    }
                    _ => {}
                }
                page.redraw();
                page.visible(false);
                let came: Vec<_> = (0..posts).map(|n| page.say(10 + n, "While hidden.")).collect();
                page.status();
                match way {
                    "tab" => page.visible(true),
                    "input" => page.click("dock.line.bar.extras.keys"),
                    "notice" => {
                        page.visible(true);
                        page.notice(false, None);
                    }
                    _ => {
                        page.visible(true);
                        page.redraw();
                        page.notice(false, None);
                    }
                }
                page.redraw();
                if !page.lost(&came).is_empty() {
                    lost.push(format!("{left}, {way}, {posts}"));
                }
            }
        }
    }
    assert!(lost.is_empty(), "read but not shown: {lost:#?}");
}

/// The page opened the message, and a click or a key from before it showed
/// arrives after that.
#[test]
fn an_input_from_before_the_message_showed_does_not_lose_it() {
    for input in ["escape", "inbox", "tasks"] {
        let mut page = SlowPage::new("");
        page.visible(false);
        let came = page.say(10, "While hidden.");
        page.visible(true);
        let opened = page.draw();
        assert_eq!(page.app.reading, Some(came));
        match input {
            "escape" => page.escape(),
            "inbox" => page.click("dock.line.bar.extras.unread"),
            _ => page.click("dock.line.bar.extras.tasks"),
        }
        assert!(page.lost(&[came]).is_empty(), "{input}");
        assert_eq!(page.panel() == Some(Panel::Tasks), input == "tasks");

        // once it showed, the same input leaves it, read
        page.ack(&opened);
        page.app.panel = None;
        page.app.open_message(came);
        page.show();
        page.escape();
        assert!(page.app.reply_index().is_none() && page.app.unread.is_empty(), "{input}");
    }
}

/// The click on the notice opened the message, before or after the page did,
/// and a click or a key from before it showed arrives after that.
#[test]
fn an_input_from_before_the_notice_showed_its_message_does_not_lose_it() {
    for way in ["tab, then notice", "tab, notice", "notice", "notice twice", "tab, another message, notice"] {
        for input in ["escape", "inbox", "tasks"] {
            let mut page = SlowPage::new("");
            page.visible(false);
            let mut came = vec![page.say(10, "While hidden.")];
            page.status();
            if way.starts_with("tab") {
                page.visible(true);
            }
            if way == "tab, then notice" {
                page.draw();
            }
            if way == "tab, another message, notice" {
                came.push(page.say(11, "One more."));
                page.status();
            }
            page.notice(false, came.last().copied());
            if way == "notice twice" {
                page.notice(false, came.last().copied());
            }
            assert_eq!(page.app.reading, came.last().copied(), "{way}");
            assert!(page.lost(&came).is_empty(), "{way}");
            match input {
                "escape" => page.escape(),
                "inbox" => page.click("dock.line.bar.extras.unread"),
                _ => page.click("dock.line.bar.extras.tasks"),
            }
            assert!(page.lost(&came).is_empty(), "{way}, {input}");
            assert_eq!(page.panel() == Some(Panel::Tasks), input == "tasks", "{way}");
        }
    }

    // once it showed, the same click leaves it, read
    let mut page = SlowPage::new("");
    page.visible(false);
    let came = page.say(10, "While hidden.");
    page.status();
    page.visible(true);
    page.notice(false, Some(came));
    page.show();
    page.click("dock.line.bar.extras.tasks");
    assert!(page.panel() == Some(Panel::Tasks) && page.app.unread.is_empty());
}

/// Each click on a notice opens the message that waits, not the one that the
/// click before it opened.
#[test]
fn the_next_notice_click_goes_on_to_the_next_message() {
    let mut page = SlowPage::new("");
    page.visible(false);
    let came = [page.say(10, "While hidden."), page.say(11, "One more.")];
    page.status();
    page.visible(true);
    for ix in [came[1], came[0]] {
        page.notice(false, None);
        page.show();
        assert_eq!(page.app.reading, Some(ix));
    }
    assert!(page.app.unread.is_empty());
}

/// The person left the open conversation again before the page showed what
/// their first return read there.
#[test]
fn a_second_return_before_the_page_showed_the_first_loses_nothing() {
    let mut page = SlowPage::new("");
    let first = page.say(8, "Which lexer?");
    page.app.open_message(first);
    page.show();
    let came = [9, 10].map(|id| {
        page.app.seen_at(Seen::Away);
        let came = page.say(id, "re://8 This one.");
        page.app.seen_at(Seen::Here);
        came
    });
    assert!(page.app.unread.is_empty());
    page.click("dock.line.bar.extras.tasks");
    assert!(page.lost(&came).is_empty());
}

/// The notice was for a plan that came after the message. Its click takes the
/// message that opened by itself off the plan.
#[test]
fn a_notice_for_a_plan_does_not_lose_the_message_that_opened_first() {
    let mut page = SlowPage::new("");
    page.visible(false);
    let came = page.say(10, "While hidden.");
    page.status();
    let plan = page.app.entry("alice", None, Kind::Post { to_me: true }, "[plan] 1. the lexer".into(), "1. the lexer".into());
    page.app.entries[plan].post = 11;
    page.app.review.formal_plans.insert(11, true);
    page.app.arrived(plan);
    page.status();
    page.visible(true);
    page.draw();
    assert_eq!(page.app.reading, Some(came));
    page.notice(true, None);
    assert!(page.panel().is_none());
    assert_eq!(page.app.unread, [came]);
}

/// The page's focus reads what came in the conversation left open, before the
/// click on the notice for it arrives, or an `Esc` from before it showed.
#[test]
fn a_message_in_the_conversation_left_open_is_not_lost_either() {
    for way in ["notice", "named notice", "escape"] {
        let mut page = SlowPage::new("");
        let older = page.say(7, "Another matter.");
        let first = page.say(8, "Which lexer?");
        page.app.open_message(first);
        page.show();
        page.app.seen_at(Seen::Away);
        let came = page.say(9, "re://8 The first one.");
        page.status();
        page.app.seen_at(Seen::Here);
        assert_eq!(page.app.unread, [older], "{way}");
        match way {
            "notice" => page.notice(true, None),
            "named notice" => page.notice(true, Some(came)),
            _ => page.escape(),
        }
        if way == "escape" {
            assert_eq!((page.app.reading, page.app.unread.as_slice()), (None, [older, came].as_slice()));
        } else {
            assert_eq!((page.app.reading, page.app.unread.as_slice()), (Some(came), [older].as_slice()), "{way}");
        }
    }
}

/// What comes to a conversation opened from a search is under the match, out
/// of view: it stays unread.
#[test]
fn a_message_in_a_conversation_opened_from_a_search_stays_unread() {
    let mut page = SlowPage::new("");
    let first = page.say(8, "Which lexer?");
    page.app.open_message(first);
    page.app.surface.inbox_search.opened = Some((1, page.app.entries[first].serial));
    let live = page.say(9, "re://8 The first one.");
    page.app.seen_at(Seen::Away);
    let hidden = page.say(10, "re://8 The second one.");
    page.app.seen_at(Seen::Here);
    assert_eq!(page.app.unread, [live, hidden]);
}

/// A conversation left open does not follow its end where the person had
/// scrolled up, so the first message that came in it is brought to view.
#[test]
fn a_message_in_the_conversation_left_open_is_brought_to_view() {
    let mut app = app();
    app.posted(Posted {
        id: 7,
        author: "alice".into(),
        kind: "question".into(),
        body: "@robin which lexer?".into(),
        mentions: vec!["robin".into()],
        about: Default::default(),
    });
    let first = app.entries.len() - 1;
    let serial = app.entries[first].serial;
    app.open_message(first);
    let inbox = WebScreenInbox::default();
    let web = mentions::attach(&inbox);
    mentions::play(&mut app, None, inbox, move |tx| {
        web.event(json!({"ev":"here","here":true}));
        web.frame_with("which lexer?");
        web.event(json!({"ev":"visible","sf":"s1","visible":false}));
        web.event(json!({"ev":"here","here":false}));
        thread::sleep(Duration::from_millis(100));
        tx.send(post_to_person(8, "re://7 The first answer.")).unwrap();
        web.until(mentions::status_with("The first answer."));
        tx.send(post_to_person(9, "re://7 The second answer.")).unwrap();
        web.until(mentions::status_with("The second answer."));
        web.event(json!({"ev":"visible","sf":"s1","visible":true}));
        web.event(json!({"ev":"here","here":true}));
        web.frame_with(&format!(r#"["reveal","layer.inbox.thread.{}""#, serial + 1));
    });
}
