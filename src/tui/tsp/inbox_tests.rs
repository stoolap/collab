// Copyright 2026 Stoolap Contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! My messages: its categories and tabs, what settles a row, the sidebar.

use std::rc::Rc;

use super::inbox::Category;
use super::*;
use crate::runtime::hub::Posted;

/// A member's post to the person, given to the screen as the hub would.
fn post(app: &mut App, who: &str, kind: &str, body: &str) -> usize {
    let id = app.hub.post(who, kind, body).unwrap();
    app.posted(Posted { id, author: who.into(), kind: kind.into(), body: body.into(), mentions: vec!["robin".into()], about: Default::default() });
    at(app, id)
}

/// The entry of post `id`.
fn at(app: &App, id: i64) -> usize {
    app.entries.iter().rposition(|e| e.post == id).unwrap()
}

/// The person's own post, as the hub gives it back.
fn say(app: &mut App, body: &str) -> usize {
    let id = app.hub.post("robin", "say", body).unwrap();
    app.posted(Posted { id, author: "robin".into(), kind: "say".into(), body: body.into(), mentions: Vec::new(), about: Default::default() });
    at(app, id)
}

/// A plan of alice's that waits for the person's verdict, bob having
/// approved it.
pub(super) fn waiting_plan(app: &mut App) -> usize {
    let about = crate::store::About { step: Some("plan.review".into()), whom: Some("bob".into()), ..Default::default() };
    let id = app.hub.post_about("alice", "plan", "1. Test the lexer.\n2. Split the parser.", &about).unwrap();
    assert!(crate::runtime::server::review_plan(&app.hub, "bob", id, true, false, "Both paths tested.", &[], &[], None, &mut String::new()).unwrap());
    let mut recent = Vec::new();
    app.hub.write(|s| s.recent(2, &mut recent)).unwrap();
    for p in recent {
        app.posted(Posted { id: p.id, author: p.author, kind: p.kind, body: p.body, mentions: Vec::new(), about: p.about });
    }
    app.entries.iter().position(|e| e.post == id).unwrap()
}

/// bob's poll, open, that the person has not voted on.
fn poll(app: &mut App) -> (i64, usize) {
    let mut body = String::new();
    let id = app.hub.open_poll("bob", "Tabs or spaces?", &["tabs", "spaces"], i64::MAX, &mut body).unwrap().unwrap();
    let mut recent = Vec::new();
    app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
    let post = recent[0].id;
    app.posted(Posted { id: post, author: "bob".into(), kind: "poll".into(), body, mentions: vec!["all".into()], about: Default::default() });
    (id, at(app, post))
}

/// A member's failed turn, as the screen keeps it.
fn failure(app: &mut App) -> usize {
    let i = app.entry("alice", Some(0), Kind::Info, "@alice's turn failed".into(), "The provider was overloaded.".into());
    app.surface.unseen_failures.insert(0, (i, "The provider was overloaded."));
    app.inbox_changed();
    i
}

fn row(app: &App, i: usize) -> Option<Row> {
    app.inbox().iter().find(|r| r.i == i).cloned()
}

fn waits(app: &App, i: usize) -> bool {
    row(app, i).is_some_and(|r| r.waiting)
}

fn app() -> App {
    let mut app = App::offline(&["alice", "bob"]);
    app.hub.set_person("robin");
    app.tern = true;
    app.preview.quiet = true;
    app
}

#[test]
fn what_waits_on_the_person_is_one_tab_by_urgency_and_the_rest_another() {
    let mut app = app();
    let answer = post(&mut app, "bob", "answer", "@robin it is in next_char");
    let finding = post(&mut app, "alice", "finding", "@robin the lexer stops one byte early");
    let question = post(&mut app, "bob", "question", "@robin tabs or spaces in the docs?");
    let (_, ballot) = poll(&mut app);
    let plan = waiting_plan(&mut app);
    let failed = failure(&mut app);
    let rows = app.inbox();
    let waiting: Vec<(usize, Category)> = rows.iter().filter(|r| r.waiting).map(|r| (r.i, r.category)).collect();
    // the most urgent first: a failure, a plan, a question, a poll
    assert_eq!(waiting, [(failed, Category::Failed), (plan, Category::Plan), (question, Category::Question), (ballot, Category::Poll)]);
    let info: Vec<(usize, Category)> = rows.iter().filter(|r| !r.waiting).map(|r| (r.i, r.category)).collect();
    assert_eq!(info, [(answer, Category::Answer), (finding, Category::Finding)]);
    // it opens on what waits; the seg counts only that
    assert!(app.inbox_waiting_tab());
    assert_eq!(app.inbox_seg(), "4 waiting");
    // with nothing waiting it opens on the rest, and the seg says what is new
    for i in [failed, plan, question, ballot] {
        app.inbox_done(i);
    }
    assert!(!app.inbox_waiting_tab());
    assert_eq!(app.inbox_seg(), "messages · 2 new");
}

#[test]
fn a_waiting_row_leaves_on_the_person_s_action_not_on_opening_it() {
    let mut app = app();
    // a question: opened, it still waits; answered, it is info
    let question = post(&mut app, "bob", "question", "@robin tabs or spaces?");
    app.panel = Some((Panel::Inbox, 0));
    app.read(Some(question));
    assert!(waits(&app, question) && !row(&app, question).unwrap().unread);
    let post_id = app.entries[question].post;
    say(&mut app, &format!("@bob re #{post_id}: spaces"));
    assert!(!waits(&app, question));
    app.read(None);
    // a plan: its approval settles it
    let plan = waiting_plan(&mut app);
    assert!(waits(&app, plan));
    app.on_msg(Msg::PlanApprove(plan));
    assert!(!waits(&app, plan));
    // a poll: the person's vote
    let (id, ballot) = poll(&mut app);
    assert!(waits(&app, ballot));
    app.vote_now(id, 2, "");
    assert!(!waits(&app, ballot));
    // a failure: Retry, or Done
    let failed = failure(&mut app);
    app.read(Some(failed));
    assert!(waits(&app, failed));
    app.on_msg(Msg::InboxDone(failed));
    assert!(row(&app, failed).is_none());
    // Done on a question that needs no answer
    let other = post(&mut app, "alice", "question", "@robin did you see the CI?");
    app.on_msg(Msg::InboxDone(other));
    assert!(!waits(&app, other) && !row(&app, other).unwrap().unread);
    // a new question in a conversation marked Done waits again
    let other_id = app.entries[other].post;
    let again = post(&mut app, "alice", "question", &format!("@robin re #{other_id}: and now?"));
    assert!(waits(&app, again));
}

#[test]
fn the_picked_conversation_stays_picked_through_a_reply_and_a_cut_stream() {
    let mut app = app();
    post(&mut app, "bob", "question", "@robin tabs or spaces?");
    let second = post(&mut app, "alice", "question", "@robin which branch?");
    let picked = row(&app, second).unwrap().id;
    app.inbox_pick(second);
    let shown = |app: &App| {
        let (tab, at) = app.side_tab();
        at.map(|n| tab[n].id)
    };
    assert_eq!(shown(&app), Some(picked));
    // a reply in it moves its newest post; the pick stays on it
    let id = app.entries[second].post;
    let reply = post(&mut app, "alice", "question", &format!("@robin re #{id}: and which commit?"));
    assert!(row(&app, reply).is_some_and(|r| r.id == picked));
    assert_eq!(shown(&app), Some(picked));
    // the stream's oldest entries cut: the entries move, the pick stays
    app.drop_oldest(1);
    assert_eq!(shown(&app), Some(picked));
}

#[test]
fn a_reply_to_a_waiting_plan_leaves_its_buttons_on_the_plan() {
    let mut app = app();
    let plan = waiting_plan(&mut app);
    let id = app.entries[plan].post;
    // a member answers the plan: the row's newest post is the answer
    let answer = post(&mut app, "bob", "answer", &format!("@robin re #{id}: the lexer part is done"));
    let r = row(&app, answer).expect("the plan's conversation");
    assert_eq!((r.category, r.cause), (Category::Plan, Some(plan)));
    // the open row shows the plan and its author, and Approve approves it
    let (body, acts) = app.open_row(&r);
    assert!(body.starts_with("**@alice** · plan") && body.contains("Test the lexer") && !body.contains("lexer part is done"), "{body}");
    let approve = acts.iter().find(|(label, _)| *label == "Approve").map(|(_, m)| m.clone()).expect("Approve");
    assert!(matches!(approve, Msg::PlanApprove(p) if p == plan));
    app.on_msg(approve);
    assert!(!waits(&app, answer));
}

#[test]
fn rows_are_built_once_per_change() {
    let mut app = app();
    post(&mut app, "bob", "question", "@robin which way?");
    let first = app.inbox();
    // frames with no change draw the same rows
    assert!(Rc::ptr_eq(&first, &app.inbox()));
    // a change builds them again
    post(&mut app, "bob", "answer", "@robin either way");
    assert!(!Rc::ptr_eq(&first, &app.inbox()));
    let second = app.inbox();
    app.read(Some(second[0].i));
    assert!(!Rc::ptr_eq(&second, &app.inbox()));
}

#[test]
fn done_marks_and_the_hidden_sidebar_are_kept_across_a_restart() {
    let mut app = app();
    let done = post(&mut app, "bob", "question", "@robin did the build pass?");
    let open = post(&mut app, "alice", "question", "@robin which branch?");
    app.inbox_done(done);
    app.keep().unwrap();
    let mut resumed = App::offline(&["alice", "bob"]);
    std::mem::swap(&mut app.paths, &mut resumed.paths);
    resumed.hub = app.hub.clone();
    assert!(resumed.replay());
    let waiting: Vec<i64> = resumed.inbox().iter().filter(|r| r.waiting).map(|r| resumed.entries[r.i].post).collect();
    assert_eq!(waiting, [app.entries[open].post]);
    // the sidebar's hiding is the person's own choice, kept in a file
    resumed.hide_side(true);
    assert!(Mailbox::load(&resumed.paths.data).hidden);
    resumed.hide_side(false);
    assert!(!Mailbox::load(&resumed.paths.data).hidden && !resumed.paths.data.join("inbox").exists());
}

#[test]
fn a_stream_line_with_a_field_its_reader_does_not_know_still_reads() {
    // 0.6.1's reader of the stream file takes a line with `done`: no field
    // it does not know is refused
    let line = r#"{"at":"10:00","who":"bob","agent":null,"kind":"Mine","text":"hi","detail":"hi","fold":false,"hidden":false,"run":0,"diff":[],"topic":"","took":null,"post":3,"done":true,"later":1}"#;
    let kept: crate::tui::Kept = serde_json::from_str(line).unwrap();
    assert!(kept.done && !kept.unread);
    // and a line from before it is not done
    let old = line.replace(r#""done":true,"#, "");
    assert!(!serde_json::from_str::<crate::tui::Kept>(&old).unwrap().done);
}

/// The terminal drawn `w` columns wide: its rows of text.
fn terminal(app: &App, w: u16) -> Vec<String> {
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, 30)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let buf = term.backend().buffer().clone();
    (0..buf.area.height).map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect()).collect()
}

#[test]
fn inbox_subjects_are_plain_and_age_has_priority_over_the_count() {
    let mut app = app();
    let i = post(&mut app, "alice", "plan", "@robin > ## - **Check C#** and `cargo fmt`");
    let parent = app.entries[i].post;
    let reply = post(&mut app, "alice", "plan", &format!("@robin re #{parent}: ## **Check C#** and `cargo fmt`"));
    app.entries[reply].timestamp = Some(700);
    let rows = app.inbox();
    let row = rows.iter().find(|r| r.i == reply).unwrap();
    assert_eq!(row.subject, "Check C# and cargo fmt");
    assert_eq!(row.count, 2);
    assert!(app.entries[reply].detail.contains("## **Check C#**"));
    let metadata = |app: &App, width| app.inbox_lines(row, width, false, 1000)[1].to_string();
    assert_eq!(metadata(&app, 43), "    @alice · plan · 5m · 2 messages");
    assert_eq!(metadata(&app, 24), "    @alice · plan · 5m");
    app.entries[reply].timestamp = None;
    assert_eq!(metadata(&app, 24), "    @alice · plan");
}

#[test]
fn inbox_tabs_explain_their_contents_without_taking_a_terminal_list_row() {
    let mut app = app();
    let i = post(&mut app, "alice", "plan", "@robin ## **A plan for C#**");
    app.entries[i].timestamp = Some(chrono::Utc::now().timestamp() - 300);
    app.tern = false;
    app.mailbox.tab = Some(true);
    let empty = terminal(&app, 160).join("\n");
    assert!(empty.contains("Needs you 0") && empty.contains("Nothing needs you"));
    assert!(empty.contains(inbox_empty_text(true).1));
    app.mailbox.tab = Some(false);
    let updates = terminal(&app, 160).join("\n");
    assert!(updates.contains("Updates 1") && updates.contains("A plan for C#") && updates.contains("@alice · plan · 5m"));
    assert!(!updates.contains(inbox_empty_text(false).1));
    app.tern = true;
    app.panel = Some((Panel::Inbox, 0));
    let region = app.view().regions()[2].unwrap().to_json();
    let json = region.to_string();
    assert!(json.contains("A plan for C#") && !json.contains("## **A plan for C#"));
    for waiting in [true, false] {
        assert!(json.contains(inbox_empty_text(waiting).1));
    }
    assert!(json.contains("\"aria\":\"Needs you 0.") && json.contains("\"aria\":\"Updates 1."), "{json}");
}

#[test]
fn the_terminal_sidebar_takes_its_columns_from_the_stream_alone() {
    let mut app = app();
    app.tern = false;
    let plan = waiting_plan(&mut app);
    post(&mut app, "bob", "question", "@robin tabs or spaces?");
    // a wide terminal: the sidebar at the stream's right, its tabs and rows
    let rows = terminal(&app, 160);
    let side = SIDE_W as usize;
    assert!(rows.iter().any(|r| r.chars().skip(160 - side).collect::<String>().contains("My messages")), "{rows:#?}");
    assert!(rows.iter().any(|r| r.contains("Needs you 2")), "{rows:#?}");
    assert!(rows.iter().any(|r| r.contains("[Approve]") && r.contains("[Send back]")), "{rows:#?}");
    // the status line and the composer's rule keep the full width
    assert!(!rows[0].chars().skip(160 - side).collect::<String>().contains('│'));
    // a window with less than 80 columns left for the stream: no sidebar
    let narrow = terminal(&app, 123);
    assert!(!narrow.iter().any(|r| r.contains("Needs you 2")), "{narrow:#?}");
    // Ctrl+P gives it the keys; Enter on the plan opens its panel, where a
    // approves: two keys
    app.mailbox.width.set(160);
    let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
    app.key(ctrl('p'));
    assert!(app.mailbox.keys);
    app.key(KeyEvent::from(KeyCode::Enter));
    assert!(app.panel == Some((Panel::Plan, 0)));
    app.key(KeyEvent::from(KeyCode::Char('a')));
    assert!(!waits(&app, plan));
}

#[test]
fn the_sidebar_never_takes_what_is_typed() {
    let mut app = app();
    app.tern = false;
    app.mailbox.width.set(160);
    let q = post(&mut app, "bob", "question", "@robin tabs or spaces?");
    app.input.set("half a draft".into());
    // a new post keeps the draft and leaves the keys in the composer
    post(&mut app, "alice", "question", "@robin which branch?");
    assert_eq!(app.input.text(), "half a draft");
    // Ctrl+E in the composer marks nothing Done
    app.key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL));
    assert!(waits(&app, q));
    // with the keys, ↓ picks, Ctrl+E marks it Done
    app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    app.key(KeyEvent::from(KeyCode::Down));
    app.key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL));
    assert!(!waits(&app, q));
    // a letter goes to the composer and takes the keys back there
    app.key(KeyEvent::from(KeyCode::Char('!')));
    assert!(!app.mailbox.keys);
    assert!(app.input.text().ends_with('!'));
    // Ctrl+P twice hides it
    app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    assert!(app.mailbox.hidden && !app.inbox_side());
}

#[test]
fn tern_can_still_open_my_messages_as_a_popup_without_a_block() {
    let mut app = app();
    app.surface.cols = 200;
    waiting_plan(&mut app);
    // no sidebar: a sheet cannot end a panel at the dock's top
    assert!(!app.inbox_side() && app.view().regions()[2].is_none());
    // Ctrl+P opens the popup, with its tabs and its two-line rows
    app.inbox_key();
    assert!(matches!(app.panel, Some((Panel::Inbox, _))));
    let s = serde_json::to_string(&app.view().regions()[2].unwrap().to_json()).unwrap();
    assert!(s.contains("Needs you 1") && s.contains("@alice") && s.contains("plan"), "{s}");
    assert!(super::inbox::SHEET.contains(".sf-item-detail { grid-column: 2; grid-row: 2; }"));
}

#[test]
fn opening_the_second_ask_from_my_messages_shows_that_ask() {
    let mut app = app();
    let (tx, rx) = mpsc::channel();
    app.hub.set_listener(tx);
    let mut questions = serde_json::from_str::<Vec<crate::store::questions::Question>>(include_str!("../question-example.json")).unwrap();
    app.hub.open_question("alice", &questions, || false).unwrap();
    let first = rx.try_recv().unwrap();
    let first_id = first.id;
    app.posted(first);
    questions[0].header = "Second member's question".into();
    app.hub.open_question("bob", &questions, || false).unwrap();
    let second = rx.try_recv().unwrap();
    let second_id = second.id;
    app.posted(second);
    assert_eq!(app.active_question().unwrap().id, first_id);

    let effect = app.on_msg(Msg::InboxAct(at(&app, second_id)));
    assert_eq!(effect.caret, Some(EDITOR));
    assert_eq!(app.active_question().unwrap().id, second_id);
    let shown = app.question_card().unwrap().to_json().to_string();
    assert!(shown.contains("@bob asks"), "{shown}");
    assert!(shown.contains("Second member's question"), "{shown}");

    let old_close = format!("\x1b_tsp;e;{{\"ev\":\"action\",\"sf\":\"s1\",\"id\":\"dock.question.foot-{first_id}.dismiss\",\"act\":\"click\"}}\x1b\\");
    let fake = super::tests::Fake(Default::default(), vec![old_close.into_bytes()]);
    let mut s = Session::with_terminal(fake, options().record(None)).unwrap().unwrap();
    let sf = s.open(SurfaceOptions::inline()).unwrap();
    s.render(sf, app.view()).unwrap();
    assert!(!matches!(s.next(Some(Duration::from_millis(20))).unwrap(), Some(Input::Msg(..))));
    assert_eq!(app.questions.len(), 2);
}

#[test]
fn a_reply_answers_the_waiting_question_it_shows_whoever_writes_after_it() {
    let mut app = app();
    let q = post(&mut app, "alice", "question", "@robin which branch?");
    let id = app.entries[q].post;
    let answer = post(&mut app, "bob", "answer", &format!("@robin re #{id}: main, I think"));
    let r = row(&app, answer).expect("the question's conversation");
    assert_eq!((r.category, r.cause, r.waiting), (Category::Question, Some(q), true));
    // Reply opens the conversation to answer alice's question, not bob
    let reply = app.open_row(&r).1.iter().find(|(label, _)| *label == "Reply").map(|(_, m)| m.clone()).expect("Reply");
    app.on_msg(reply);
    assert_eq!(app.replying().map(|e| e.post), Some(id));
    let (tx, rx) = std::sync::mpsc::channel();
    app.hub.set_listener(tx);
    for c in "dev".chars() {
        app.key(KeyEvent::from(KeyCode::Char(c)));
    }
    // another answer while the reply is written does not move it
    post(&mut app, "bob", "answer", &format!("@robin re #{id}: or dev"));
    assert_eq!(app.replying().map(|e| e.post), Some(id));
    app.key(KeyEvent::from(KeyCode::Enter));
    let sent: Vec<String> = rx.try_iter().filter(|p| p.author == "robin").map(|p| p.body).collect();
    assert!(sent.len() == 1 && sent[0].starts_with(&format!("@alice re #{id} ")) && sent[0].ends_with(": dev"), "{sent:?}");
}

#[test]
fn a_long_tab_draws_the_rows_in_sight_and_reaches_its_last() {
    let mut app = app();
    for n in 0..300 {
        post(&mut app, "bob", "question", &format!("@robin question {n}?"));
    }
    // tern: the popup gets the rows around the picked one, not all
    let list = |app: &App, row| app.inbox_list(row)[1].clone();
    assert_eq!(list(&app, 0).child_nodes().len(), 60);
    let last = list(&app, 299).to_json().to_string();
    assert!(last.contains("question 0?") && !last.contains("question 299?"), "{last}");
    // the terminal: PgDn to the last row shows it, the first out of sight
    app.tern = false;
    app.panel = Some((Panel::Inbox, 0));
    assert!(terminal(&app, 100).iter().any(|r| r.contains("question 299?")));
    for _ in 0..31 {
        app.key(KeyEvent::from(KeyCode::PageDown));
    }
    assert!(app.panel == Some((Panel::Inbox, 299)));
    let rows = terminal(&app, 100);
    assert!(rows.iter().any(|r| r.contains("question 0?")) && !rows.iter().any(|r| r.contains("question 299?")), "{rows:#?}");
    assert!(rows.iter().any(|r| r.contains("› ") && r.contains("question 0?")), "{rows:#?}");
}
