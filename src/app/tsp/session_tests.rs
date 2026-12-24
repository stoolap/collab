use super::*;
use crate::app::tests::core_app as app;
use std::cell::RefCell;
use std::rc::Rc;
use tern_sdk::term::Terminal;

#[path = "tests/web_day.rs"]
mod web_day;
#[path = "tests/web_screens.rs"]
mod web_screens;

type Script = Vec<serde_json::Value>;

#[path = "tests/notice_probe.rs"]
mod notice_probe;

#[derive(Default)]
struct Peer {
    input: std::collections::VecDeque<Vec<u8>>,
    output: Vec<Vec<u8>>,
    writes: Vec<u8>,
    /// An event was given since the last read that found nothing.
    given: bool,
}

struct Fake(Rc<RefCell<Peer>>, mpsc::SyncSender<Ev>, Option<(usize, Ev)>);

impl Terminal for Fake {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.borrow_mut().writes.extend_from_slice(bytes);
        Ok(())
    }

    fn read(&mut self, buf: &mut [u8], timeout: Option<Duration>) -> io::Result<Option<usize>> {
        let mut peer = self.0.borrow_mut();
        // The SDK reads twice in a wake that is late, as on a slow machine:
        // one event a wake keeps each event's frame its own.
        if std::mem::take(&mut peer.given) && timeout == Some(Duration::ZERO) {
            return Ok(None);
        }
        let Some(next) = peer.input.pop_front() else { return Ok((timeout != Some(Duration::ZERO)).then_some(0)) };
        peer.given = true;
        let writes = std::mem::take(&mut peer.writes);
        peer.output.push(writes);
        if self.2.as_ref().is_some_and(|(at, _)| *at + 1 == peer.output.len()) {
            self.1.send(self.2.take().unwrap().1).unwrap();
            // The forwarder must have queued the first event before receiving this one.
            self.1.send(Ev::Redraw).unwrap();
        }
        buf[..next.len()].copy_from_slice(&next);
        Ok(Some(next.len()))
    }
}

fn run(app: &mut App, tray: bool, events: Script) -> Vec<String> {
    run_with_member_event(app, tray, events, None)
}

fn run_with_member_event(app: &mut App, tray: bool, mut events: Script, member: Option<(usize, Ev)>) -> Vec<String> {
    let (hub, server) = crate::runtime::server::start(&app.paths).unwrap();
    app.hub = hub;
    let features = if tray { serde_json::json!(["tray"]) } else { serde_json::json!([]) };
    let hello = serde_json::json!({"r":"hello","v":1,"term":"tern","apc":65536,"credits":1000000,"cols":100,"features":features});
    events.push(serde_json::json!({"ev":"gone","sf":"s1","ids":["s1"]}));
    let input = std::iter::once(format!("\x1b_tsp;r;{hello}\x1b\\").into_bytes())
        .chain(events.into_iter().map(|e| match e {
            serde_json::Value::String(raw) => raw.into_bytes(),
            e => format!("\x1b_tsp;e;{e}\x1b\\").into_bytes(),
        }))
        .collect();
    let peer = Rc::new(RefCell::new(Peer { input, ..Peer::default() }));
    let (tx, rx) = mpsc::sync_channel(0);
    // counted, as collab's own session is outside tmux
    app.surface.wire = Frames::default();
    let session =
        Session::with_terminal(super::frames::Counted::new(Fake(peer.clone(), tx, member), app.surface.wire.clone()), options().record(None)).unwrap().unwrap();
    app.run_tsp(session, rx, &mut Some(server), &mut false, None).unwrap();
    peer.borrow().output.iter().map(|bytes| String::from_utf8_lossy(bytes).into_owned()).collect()
}

fn conversation() -> App {
    let mut app = app();
    app.entry("alice", None, Kind::Text, "Before hiding the pane".into(), String::new());
    app
}

#[test]
fn tern_transcript_keeps_only_the_latest_300_rows() {
    let mut app = conversation();
    for _ in 1..300 {
        app.entry("alice", None, Kind::Text, "Fixture row".into(), String::new());
    }
    assert_eq!(app.tern_drawn(false).last(), Some(0));
    app.entry("alice", None, Kind::Text, "Newest row".into(), String::new());
    assert!(app.tern_drawn(false).eq((1..=300).rev()));
}

#[test]
fn tern_raw_key_cannot_answer_a_card_held_for_credit() {
    use super::frames::Counted;
    use crate::app::tsp::tests::decision_ask;
    use crate::mcp_tools::Approval;
    use crate::runtime::forward::Card;

    let hello = b"\x1b_tsp;r;{\"r\":\"hello\",\"v\":1,\"term\":\"tern\",\"apc\":65536,\"credits\":1,\"cols\":100}\x1b\\";
    let peer = Rc::new(RefCell::new(Peer { input: [hello.to_vec()].into(), ..Peer::default() }));
    let mut app = app();
    app.tern = true;
    let frames = app.surface.wire.clone();
    let (tx, _rx) = mpsc::sync_channel(0);
    let mut s = Session::with_terminal(Counted::new(Fake(peer.clone(), tx, None), frames.clone()), options().record(None)).unwrap().unwrap();
    let sf = s.open(SurfaceOptions::screen()).unwrap();
    let surface = s.surface_id(sf).to_owned();
    let first = decision_ask(&mut app, "first");
    let second = decision_ask(&mut app, "second");
    let draw = |app: &App, s: &mut Session<Msg>| {
        s.render(sf, app.view_for_tern(frames.seen(&surface), Instant::now())).unwrap();
    };
    // Read a raw Ctrl+Y, with an optional ack in the same read as the key.
    let read = |app: &App, s: &mut Session<Msg>, ack: Option<u64>| {
        let mut bytes = ack.map_or_else(Vec::new, |seq| format!("\x1b_tsp;e;{{\"ev\":\"ack\",\"sf\":\"{surface}\",\"s\":{seq}}}\x1b\\").into_bytes());
        bytes.push(0x19);
        {
            let mut peer = peer.borrow_mut();
            peer.input.push_back(bytes);
            peer.given = false;
        }
        let Some(Input::Key(key)) = s.next(Some(Duration::ZERO)).unwrap() else { panic!("expected raw key") };
        let seen = frames.seen(&surface).unwrap();
        if let Some(at) = seen.acked_at {
            app.ack_decisions(seen.acked, at);
        }
        (key_event(&key).unwrap(), seen)
    };
    draw(&app, &mut s);
    assert_eq!(frames.seen(&surface).unwrap().written, 1);
    let (key, _) = read(&app, &mut s, None);
    app.tern_key_at(key, Instant::now() + Duration::from_secs(1));
    assert_eq!(first.try_recv(), Err(mpsc::TryRecvError::Empty), "the first frame also needs an ack");
    app.handle(Ev::Forwarded("alice".into(), Card::Closed { request_id: "first".into(), expired: false }));
    assert_eq!(first.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    draw(&app, &mut s);
    assert_eq!(frames.seen(&surface).unwrap().written, 1, "B is still in the SDK");
    let (key, _) = read(&app, &mut s, None);
    app.tern_key_at(key, Instant::now() + Duration::from_secs(1));
    assert_eq!(second.try_recv(), Err(mpsc::TryRecvError::Empty));
    let (key, seen) = read(&app, &mut s, Some(1));
    assert_eq!((seen.written, seen.acked), (2, 1));
    app.tern_key_at(key, Instant::now() + Duration::from_secs(1));
    assert_eq!(second.try_recv(), Err(mpsc::TryRecvError::Empty));
    let (key, seen) = read(&app, &mut s, Some(2));
    let ack = seen.acked_at.unwrap();
    app.tern_key_at(key, ack + Duration::from_millis(299));
    assert_eq!(second.try_recv(), Err(mpsc::TryRecvError::Empty));
    app.tern_key_at(key, ack + Duration::from_millis(300));
    assert_eq!(second.try_recv(), Ok(Approval::Once));
}

/// A pane can close with inputs before it in the same read: they are
/// handled, and the loop ends as at any other close.
#[test]
fn a_pane_that_closes_in_the_read_of_another_input_is_no_error() {
    let gone = "\x1b_tsp;e;{\"ev\":\"gone\",\"sf\":\"s1\",\"ids\":[\"s1\"]}\x1b\\";
    let mut app = conversation();
    run(&mut app, false, vec![serde_json::json!(format!("a{gone}"))]);
    assert!(!app.quit);
    // Ctrl+D twice closes Collab: its closing screen has no pane either
    let mut app = conversation();
    run(&mut app, false, vec![serde_json::json!(format!("\u{4}\u{4}{gone}"))]);
    assert!(app.quit && app.close_screen.confirmed && !app.restart);
}

#[test]
fn terminal_features_control_the_tray_and_keep_the_members_panel() {
    let mut app = conversation();
    let output = run(
        &mut app,
        false,
        vec![
            serde_json::json!({"ev":"features","features":["tray"]}),
            serde_json::json!({"ev":"features","features":[7]}),
            serde_json::json!({"ev":"features","features":"tray"}),
            serde_json::json!({"ev":"features","features":[]}),
            serde_json::json!({"ev":"action","sf":"s1","id":"dock.line.bar.extras.crew","act":"click"}),
            serde_json::json!({"ev":"features","features":["tray"]}),
        ],
    );
    assert!(!output[1].contains("omp.tray.card"));
    assert!(!output[0].contains(r#""tray""#));
    assert!(output[2].contains("omp.tray.card"));
    assert!(!output[3].contains(r#"["del","dock.tray"]"#));
    assert!(!output[4].contains(r#"["del","dock.tray"]"#));
    assert!(output[5].contains(r#"["del","dock.tray"]"#));
    assert!(matches!(app.panel, Some((Panel::Members, _))));
    assert!(output[7].contains("omp.tray.card"));
}

#[test]
fn hidden_tern_session_skips_rendering_and_catches_up_when_shown() {
    let mut app = conversation();
    app.posted(crate::runtime::hub::Posted {
        id: 1,
        author: "bob".into(),
        kind: "question".into(),
        body: "@robin which way?".into(),
        mentions: vec!["robin".into()],
        about: Default::default(),
    });
    let output = run_with_member_event(
        &mut app,
        true,
        vec![
            serde_json::json!({"ev":"resize","sf":"s1","cols":100,"visible":false}),
            serde_json::json!({"ev":"edit","sf":"s1","id":EDITOR,"from":0,"to":0,"text":"draft while hidden","cursor":18,"len":0}),
            serde_json::json!({"ev":"visible","sf":"another","visible":true}),
            serde_json::json!({"ev":"focus","sf":"s1","id":EDITOR}),
            serde_json::json!("\u{7}"), // Ctrl+G reveals the unread question.
            serde_json::json!({"ev":"visible","sf":"s1","visible":false}),
            serde_json::json!({"ev":"visible","sf":"s1","visible":true}),
            serde_json::json!({"ev":"visible","sf":"s1","visible":true}),
        ],
        Some((
            6,
            Ev::Agent(
                0,
                crate::runtime::member::AgentEvent::Ask {
                    request_id: "1".into(),
                    tool: "Bash".into(),
                    input: serde_json::json!({"command":"fixture command"}),
                    suggestions: serde_json::Value::Null,
                    why: String::new(),
                },
            ),
        )),
    );
    assert!(output[1].contains("omp.tray.card"));
    assert!(output[1].contains(&format!(r#""id":"{EDITOR}","k":"editor""#)));
    // Ctrl+G is the person's key: only a shown window takes it, so it draws
    // what came while hidden; the next `visible:false` hides again
    let frames: Vec<_> = output.iter().map(|writes| writes.contains("\x1b_tsp;f;")).collect();
    assert_eq!(frames[2..], [false, false, false, false, true, false, true, false]);
    assert!(output[6].contains("draft while hidden"));
    let focus = format!(r#"["focus","{EDITOR}"]"#);
    assert_eq!(output[6].matches(&focus).count(), 1);
    assert_eq!(output[6].matches(r#"["reveal","main."#).count(), 1);
    assert!(output[7].contains("7501;state=blocked:kind=permission"));
    assert!(output[8].contains("fixture command"));
    assert!(!output[8].contains(&focus) && !output[8].contains(r#"["reveal","main."#));
}

#[test]
fn tern_focuses_the_editor_only_after_drawing_it() {
    // Tern refuses a focus on a node it has not drawn (`frame=1 op=0`).
    let output = run_with_member_event(&mut conversation(), false, vec![], None).concat();
    let editor = output.find(&format!(r#""id":"{EDITOR}","k":"editor""#)).expect("the first frame draws the editor");
    let focus = output.find(&format!(r#"["focus","{EDITOR}"]"#)).expect("the editor gets the keys");
    assert!(editor < focus, "{output}");
}

fn hidden_question(id: i64, author: &str, body: &str) -> Ev {
    Ev::Post(crate::runtime::hub::Posted {
        id,
        author: author.into(),
        kind: "question".into(),
        body: format!("@robin {body}"),
        mentions: vec!["robin".into()],
        about: Default::default(),
    })
}

/// Tern may bring a pane to the middle without reporting `visible:true`.
/// Its first frame there must already show the conversation.
#[test]
fn a_hidden_message_is_drawn_before_the_pane_is_shown() {
    use serde_json::json;
    let edit = || json!({"ev":"edit","sf":"s1","id":REPLY,"from":0,"to":0,"text":"reply draft","cursor":11,"len":0});
    for (ack, show) in [
        (false, None),
        (false, Some(json!({"ev":"visible","sf":"s1","visible":true}))),
        (false, Some(json!({"ev":"action","sf":"s1","id":"nothing","act":"click"}))),
        (false, Some(edit())),
        (false, Some(json!({"ev":"send","sf":"s1","id":REPLY,"text":"not to the group"}))),
        (true, Some(edit())),
    ] {
        let mut app = conversation();
        let visible = show.as_ref().is_some_and(|event| event["ev"] == "visible");
        let mut events = vec![json!({"ev":"visible","sf":"s1","visible":false}), json!({"ev":"focus","sf":"s1","id":EDITOR})];
        if ack {
            events.push(json!({"ev":"ack","sf":"s1","s":3}));
        }
        events.extend(show);
        let output = run_with_member_event(&mut app, true, events, Some((1, hidden_question(1, "bob", "which way?"))));
        let message = app.entries.iter().rposition(|e| e.kind == (Kind::Post { to_me: true })).unwrap();
        assert!(output[2].contains("layer.inbox") && output[2].contains("which way?"), "{}", output[2]);
        assert!(output.iter().any(|writes| writes.contains("7501;state=blocked:kind=question")));
        // The opened reply has the keys, once Tern has drawn it.
        let focus = format!(r#"["focus","{REPLY}"]"#);
        let all = output.concat();
        assert_eq!(all.matches(&focus).count(), usize::from(ack || visible), "{all}");
        if let Some(at) = all.find(&focus) {
            assert!(all[..at].contains(&format!(r#""id":"{REPLY}""#)), "{all}");
        }
        if ack || visible {
            assert_eq!(app.reading, Some(message));
            assert!(app.unread.is_empty());
            assert_eq!(app.surface.held, Some(app.entries[message].serial));
            assert_eq!(app.input.text(), if ack { "reply draft" } else { "" });
        } else {
            assert!(app.reading.is_none());
            assert_eq!(app.unread, [message]);
            assert!(app.input.is_empty());
            assert!(!app.entries.iter().any(|e| e.kind == Kind::Mine));
        }
    }
}

/// A click in the project check's command asks Tern for the keys:
/// collab gives them, and typing, a paste, Cmd+A and Esc go to the
/// command, not to the group's draft; Esc closes the card only, and the
/// main editor has the keys again.
#[test]
fn a_click_in_the_check_command_gives_it_the_keys() {
    use serde_json::json;
    let focus = json!({"ev":"focus","sf":"s1","id":CHECK_FIELD});
    let mut app = conversation();
    app.input.set("the group's draft".into());
    app.show_project_check("");
    // the bytes Tern writes for a paste, ←, Backspace and Enter (web/fixtures/keys.jsonl)
    let events = vec![
        focus.clone(),
        json!({"ev":"edit","sf":"s1","id":CHECK_FIELD,"from":0,"to":0,"text":"cargo","cursor":5,"len":0}),
        json!("\u{1b}[200~ test\u{1b}[201~"),
        json!("\u{1b}[D"),
        json!("\u{7f}"),
        json!("\r"),
    ];
    let output = run_with_member_event(&mut app, true, events, None).concat();
    assert!(output.contains(&format!(r#"["focus","{CHECK_FIELD}"]"#)), "{output}");
    assert_eq!(app.project_check_draft(), Some("cargo tet"), "Enter does not save");
    assert_eq!(app.input.text(), "the group's draft");

    // Cmd+A shows the whole command selected, then x replaces it
    let output = run_with_member_event(&mut app, true, vec![focus.clone(), json!("\u{1b}[97;9u")], None).concat();
    assert!(output.contains(r#""anchor":0"#), "the selection shows: {output}");
    assert!(!app.input.all());
    run_with_member_event(&mut app, true, vec![focus.clone(), json!("x")], None);
    assert_eq!(app.project_check_draft(), Some("x"), "Cmd+A selected the command");
    assert!(!app.input.all());

    // a click in the main editor takes the keys back
    let output =
        run_with_member_event(&mut app, true, vec![focus.clone(), json!({"ev":"focus","sf":"s1","id":EDITOR}), json!("\u{1b}[200~!\u{1b}[201~")], None)
            .concat();
    let last = output.rfind(r#"["focus","#).unwrap();
    assert!(output[last..].starts_with(&format!(r#"["focus","{EDITOR}"]"#)), "{}", &output[last..]);
    assert_eq!(app.input.text(), "the group's draft!");
    assert_eq!(app.project_check_draft(), Some("x"));

    let events = vec![focus, json!("\u{1b}[27u")];
    let output = run_with_member_event(&mut app, true, events, None).concat();
    assert_eq!(app.project_check_draft(), None, "Esc closes the card");
    assert_eq!(app.input.text(), "the group's draft!", "Esc leaves the group's draft");
    let check = output.rfind(&format!(r#"["focus","{CHECK_FIELD}"]"#)).expect("the command has the keys");
    let back = output.rfind(&format!(r#"["focus","{EDITOR}"]"#)).expect("the main editor has the keys again");
    assert!(check < back, "{output}");
}

/// A field that lost the keys to the check's command takes them back on a
/// click, as the main editor does: here the reply under a message.
#[test]
fn a_click_in_a_reply_takes_the_keys_from_the_check_command() {
    use serde_json::json;
    let mut app = conversation();
    app.tern = true;
    app.posted(crate::runtime::hub::Posted {
        id: 1,
        author: "bob".into(),
        kind: "question".into(),
        body: "@robin which way?".into(),
        mentions: vec!["robin".into()],
        about: Default::default(),
    });
    app.on_msg(Msg::Inbox);
    let i = app.inbox()[0].0;
    app.on_msg(Msg::Read(Some(i)));
    app.show_project_check("");
    let events = vec![json!({"ev":"focus","sf":"s1","id":CHECK_FIELD}), json!({"ev":"focus","sf":"s1","id":REPLY}), json!("\u{1b}[200~left\u{1b}[201~")];
    let output = run_with_member_event(&mut app, true, events, None).concat();
    let last = output.rfind(r#"["focus","#).unwrap();
    assert!(output[last..].starts_with(&format!(r#"["focus","{REPLY}"]"#)), "{}", &output[last..]);
    assert_eq!(app.input.text(), "left", "the paste went to the reply");
    assert_eq!(app.project_check_draft(), Some(""));
}

/// Back on the pane, the keys Tern still sends to the main editor before
/// it moves the caret go into the reply that opened itself, in order; the
/// main editor's Enter sends nothing to the group.
#[test]
fn keys_to_the_main_editor_go_into_the_reply_that_opened_itself() {
    use serde_json::json;
    let edit =
        |id: &str, at: usize, text: &str, len: usize| json!({"ev":"edit","sf":"s1","id":id,"from":at,"to":at,"text":text,"cursor":at + text.len(),"len":len});
    let mut app = conversation();
    let events = vec![
        json!({"ev":"visible","sf":"s1","visible":false}),
        json!({"ev":"focus","sf":"s1","id":EDITOR}),
        json!({"ev":"visible","sf":"s1","visible":true}),
        // Tern redrew the main editor empty between the two letters
        edit(EDITOR, 0, "o", 0),
        edit(EDITOR, 0, "k", 0),
        json!({"ev":"send","sf":"s1","id":EDITOR,"text":"ok"}),
        edit(REPLY, 2, "!", 2),
    ];
    let output = run_with_member_event(&mut app, true, events, Some((1, hidden_question(1, "bob", "which way?")))).concat();
    let message = app.entries.iter().rposition(|e| e.kind == (Kind::Post { to_me: true })).unwrap();
    assert_eq!(app.reading, Some(message));
    assert_eq!(app.input.text(), "ok!");
    assert!(!app.entries.iter().any(|e| e.kind == Kind::Mine), "nothing went to the group");
    assert!(output.matches(&format!(r#"["focus","{REPLY}"]"#)).count() >= 1);
    assert!(!app.surface.returned, "typing in the reply ends it");
}

/// An edit to the main editor keeps its selection, on the reply's text or on
/// what was typed since an empty redraw; a sign-in return address goes into
/// the reply by neither.
#[test]
fn edits_to_the_main_editor_of_a_returned_reply_keep_their_selection() {
    use serde_json::json;
    let edit = |from: usize, to: usize, text: &str, len: usize| json!({"ev":"edit","sf":"s1","id":EDITOR,"from":from,"to":to,"text":text,"cursor":from + text.encode_utf16().count(),"len":len});
    let address = "http://127.0.0.1:1455/auth/callback?code=c&state=s";
    let mut app = conversation();
    let events = vec![
        json!({"ev":"visible","sf":"s1","visible":false}),
        json!({"ev":"focus","sf":"s1","id":EDITOR}),
        json!({"ev":"visible","sf":"s1","visible":true}),
        edit(0, 0, "o", 0),
        edit(1, 1, "k", 1),
        // the selection [0,1) typed over before a redraw
        edit(0, 1, "a", 2),
        // after an empty redraw, then on the reply's text
        edit(0, 0, address, 0),
        edit(2, 2, address, 2),
        // a wide letter after an empty redraw, deleted on its own text
        edit(0, 0, "😀", 0),
        edit(0, 2, "", 2),
    ];
    run_with_member_event(&mut app, true, events, Some((1, hidden_question(1, "bob", "which way?"))));
    assert!(app.reading.is_some());
    assert_eq!(app.input.text(), "ak");
}

/// The Web page takes a send for an empty composer until `kept` says that the
/// draft stayed: what is typed before that frame goes to the draft's end, once.
#[test]
fn edits_typed_before_the_page_knows_its_send_was_refused_join_the_kept_draft() {
    use serde_json::json;
    let edit = |from: usize, to: usize, text: &str, len: usize| json!({"ev":"edit","sf":"s1","id":EDITOR,"from":from,"to":to,"text":text,"cursor":from + text.encode_utf16().count(),"len":len});
    let send = |text: &str| json!({"ev":"send","sf":"s1","id":EDITOR,"text":text});
    let after = |browser: bool, events: Script| {
        let mut app = conversation();
        app.tern = true;
        app.surface.browser = browser;
        let output = run(&mut app, true, events).concat();
        (app.input.text().to_owned(), app.input.cursor(), output)
    };
    let backspace = || json!("\u{7f}");
    let cases: [(&str, Script, &str); 9] = [
        ("two letters and a deletion", vec![send("/review"), edit(0, 0, "a", 0), edit(1, 1, "b", 1), edit(1, 2, "", 2)], "/reviewa"),
        ("a wide letter, then one after it", vec![send("/review 🧪"), edit(0, 0, "😀", 0), edit(2, 2, "x", 2)], "/review 🧪😀x"),
        ("then edits of the page that has the frame", vec![send("/review"), edit(0, 0, "a", 0), edit(8, 8, "b", 8), edit(9, 9, "c", 9)], "/reviewabc"),
        ("a normal edit ends it", vec![send("/review"), edit(7, 7, " ", 7), edit(0, 0, "x", 0)], "/review "),
        ("a draft changed by a key ends it", vec![send("/review"), backspace(), edit(0, 0, "x", 0)], "/revie"),
        ("the kept draft of a member command", vec![send("/role"), edit(0, 0, " ", 0)], "/role "),
        ("the kept draft of a skill with no such member", vec![send("/some-skill @nobody"), edit(0, 0, "!", 0)], "/some-skill @nobody!"),
        ("a shell prefix alone", vec![send("$   "), edit(0, 0, "l", 0), edit(1, 1, "s", 1)], "$   ls"),
        ("a send that goes through", vec![send("/review"), send("hello"), edit(0, 0, "a", 0), edit(1, 1, "b", 1)], "ab"),
    ];
    for (name, events, text) in cases {
        let (draft, cursor, output) = after(true, events);
        assert_eq!((draft.as_str(), cursor), (text, text.len()), "{name}");
        assert!(output.contains(r#""kept":1"#), "{name}");
    }
    let (draft, _, output) = after(true, vec![send("/review"), send("/review")]);
    assert_eq!(draft, "/review");
    assert!(output.contains(r#""kept":2"#), "each refusal is a new count");
    let (draft, _, output) = after(true, vec![send("/review"), edit(0, 0, " x", 0), send(" x"), edit(0, 0, "y", 0)]);
    assert_eq!(draft, "/review xy", "a second send takes the draft that it joined, and can stay too");
    assert!(output.contains(r#""kept":2"#));
    let mut app = conversation();
    app.tern = true;
    app.surface.browser = true;
    run(&mut app, true, vec![send("$ "), edit(0, 0, "tru", 0), edit(3, 3, "e", 3), send("true"), edit(0, 0, "a", 0)]);
    assert_eq!(app.input.text(), "a");
    let last = app.entries.last().unwrap();
    assert!(matches!(last.kind, Kind::Tool(_)) && last.text == "Bash true", "a shell command, not a message to the group: {}", last.text);
    let (draft, _, output) = after(false, vec![send("/review"), edit(0, 0, "x", 0)]);
    assert_eq!(draft, "/review", "Tern measures on the text it has");
    assert!(!output.contains(r#""kept""#), "Tern gets no count");
}

/// What a page or Tern sends once the hello declares `undo`: the `undo`
/// event, then Ctrl+Shift+Z as a key.
#[test]
fn undo_and_redo_from_a_page_and_from_tern() {
    use serde_json::json;
    let edit = |from: usize, to: usize, text: &str, len: usize| json!({"ev":"edit","sf":"s1","id":EDITOR,"from":from,"to":to,"text":text,"cursor":from + text.encode_utf16().count(),"len":len});
    let undo = |id: &str| json!({"ev":"undo","sf":"s1","id":id});
    let key = |data: &str| json!(data);
    let (redo, command_undo, command_redo) = ("\x1b[122;6u", "\x1b[122;9u", "\x1b[122;10u");
    for browser in [false, true] {
        let after = |events: Script| {
            let mut app = conversation();
            app.tern = true;
            app.surface.browser = browser;
            let output = run(&mut app, true, events).concat();
            assert!(output.contains(r#""features":["send","edit","undo"]"#));
            (app.input.text().to_owned(), app.input.cursor())
        };
        let typed = || vec![edit(0, 0, "one", 0), edit(3, 3, " ", 3), edit(4, 4, "t", 4), edit(5, 5, "w", 5)];
        let with = |more: Script| after(typed().into_iter().chain(more).collect());
        assert_eq!(with(vec![undo(EDITOR)]), ("one ".into(), 4));
        assert_eq!(with(vec![undo(EDITOR), key(redo)]), ("one tw".into(), 6));
        // edits still on their way when undo and redo are pressed
        assert_eq!(with(vec![undo(EDITOR), key(redo), edit(6, 6, "o", 6)]), ("one two".into(), 7));
        assert_eq!(with(vec![key(command_undo), key(command_redo), key(command_undo)]), ("one ".into(), 4));
        // a field that is not open
        assert_eq!(with(vec![undo(REPLY)]), ("one tw".into(), 6));
        // select all, then type
        assert_eq!(with(vec![key("\x1b[97;9u"), key("x"), undo(EDITOR)]), ("one tw".into(), 6));
        // sent
        assert_eq!(with(vec![json!({"ev":"send","sf":"s1","id":EDITOR,"text":"one tw"}), undo(EDITOR), key(redo)]), (String::new(), 0));
    }
}

/// A question to the person comes 5 s in, while tests/tern-returned-reply.sh
/// shows another tab; back on this one, its reply has the keys.
/// The project check card open on an empty command over a draft of the
/// person's own, for tests/tern-check-field.sh.
#[test]
#[ignore = "run in a Tern pane"]
fn check_field_fixture() {
    let mut app = conversation();
    let (hub, server) = crate::runtime::server::start(&app.paths).unwrap();
    app.hub = hub;
    app.input.set("a draft for the group".into());
    app.show_project_check("");
    let (session, frames) = connect_counted().expect("run in a Tern pane");
    app.surface.wire = frames;
    let (_tx, rx) = mpsc::sync_channel(0);
    app.run_tsp(session, rx, &mut Some(server), &mut false, None).unwrap();
}

#[test]
#[ignore = "run in a Tern pane"]
fn returned_reply_fixture() {
    let mut app = conversation();
    let (hub, server) = crate::runtime::server::start(&app.paths).unwrap();
    app.hub = hub;
    let log = std::env::var_os("RETURNED_LOG").map(|log| crate::platform::log::Target::open(std::path::Path::new(&log)).unwrap());
    let _scope = log.as_ref().map(|log| log.enter());
    let (session, frames) = connect_counted().expect("run in a Tern pane");
    app.surface.wire = frames;
    let (tx, rx) = mpsc::sync_channel(2);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(5));
        tx.send(hidden_question(1, "bob", "which way?")).ok();
        tx.send(Ev::Redraw).ok();
        std::thread::sleep(Duration::from_secs(600));
    });
    app.run_tsp(session, rx, &mut Some(server), &mut false, None).unwrap();
}

#[test]
fn hidden_frames_replace_a_message_but_do_not_draw_member_work() {
    use crate::runtime::member::AgentEvent;
    use serde_json::json;
    let mut app = working();
    let focus = || json!({"ev":"focus","sf":"s1","id":EDITOR});
    let output = run_reads(
        &mut app,
        vec![
            (json!({"ev":"visible","sf":"s1","visible":false}), vec![hidden_question(1, "bob", "the first question"), Ev::Redraw]),
            (focus(), vec![Ev::Agent(0, AgentEvent::Delta("unrelated progress".into())), Ev::Redraw]),
            (focus(), vec![hidden_question(2, "ann", "the newer question"), Ev::Redraw]),
            (json!({"ev":"visible","sf":"s1","visible":true}), Vec::new()),
        ],
    );
    let frames: Vec<_> = output.split("\x1b_tsp;f;").filter(|f| f.contains(REPLY) && !f.contains(r#""ops":[["focus""#)).collect();
    assert_eq!(frames.len(), 2);
    // shown again: the newer conversation's reply has the keys
    assert_eq!(output.matches(&format!(r#"["focus","{REPLY}"]"#)).count(), 1);
    assert!(frames[0].contains("Reply to @bob") && !frames[0].contains("unrelated progress"));
    assert!(frames[1].contains("Reply to @ann") && frames[1].contains("unrelated progress"));
    assert_eq!(app.reading.map(|i| app.entries[i].post), Some(2));
    assert_eq!(app.unread.iter().map(|&i| app.entries[i].post).collect::<Vec<_>>(), [1]);
}

#[test]
fn an_edit_of_the_main_draft_withdraws_the_hidden_conversation_frame() {
    use serde_json::json;
    let mut app = working();
    let output = run_reads(
        &mut app,
        vec![
            (json!({"ev":"visible","sf":"s1","visible":false}), vec![hidden_question(1, "bob", "which way?"), Ev::Redraw]),
            (json!({"ev":"edit","sf":"s1","id":EDITOR,"from":0,"to":0,"text":"group draft","cursor":11,"len":0}), Vec::new()),
        ],
    );
    let prepared = output.find("Reply to @bob").unwrap();
    assert!(output[prepared..].contains(r#"["del","layer"]"#));
    assert!(output[prepared..].contains("group draft"));
    assert_eq!(app.input.text(), "group draft");
    assert!(app.reading.is_none());
    assert_eq!(app.unread.len(), 1);
}

fn hidden_permission() -> Ev {
    use crate::runtime::member::AgentEvent;
    use serde_json::json;
    Ev::Agent(
        0,
        AgentEvent::Ask {
            request_id: "1".into(),
            tool: "Bash".into(),
            input: json!({"command":"review this command"}),
            suggestions: json!(null),
            why: String::new(),
        },
    )
}

#[test]
fn a_permission_ask_withdraws_the_hidden_conversation_frame() {
    use crate::app::decision::Decision;
    use serde_json::json;
    let mut app = working();
    let output = run_reads(
        &mut app,
        vec![
            (json!({"ev":"visible","sf":"s1","visible":false}), vec![hidden_question(1, "bob", "which way?"), Ev::Redraw]),
            (json!({"ev":"focus","sf":"s1","id":EDITOR}), vec![hidden_permission(), Ev::Redraw]),
        ],
    );
    let prepared = output.find("Reply to @bob").unwrap();
    assert!(output[prepared..].contains(r#"["del","layer"]"#));
    assert!(output[prepared..].contains("review this command"));
    assert!(app.reading.is_none());
    assert_eq!(app.unread.len(), 1);
    assert!(app.ask_serial().is_some_and(|serial| !app.decision_is_shown(Decision::Ask(serial))));
}

#[test]
fn withdrawing_a_permission_restores_the_same_hidden_conversation() {
    use crate::runtime::member::AgentEvent;
    use serde_json::json;
    let mut app = working();
    let focus = || json!({"ev":"focus","sf":"s1","id":EDITOR});
    let output = run_reads(
        &mut app,
        vec![
            (json!({"ev":"visible","sf":"s1","visible":false}), vec![hidden_question(1, "bob", "which way?"), Ev::Redraw]),
            (focus(), vec![hidden_permission(), Ev::Redraw]),
            (focus(), vec![Ev::Agent(0, AgentEvent::AskWithdrawn { request_id: "1".into() }), Ev::Redraw]),
            (json!({"ev":"ack","sf":"s1","s":5}), Vec::new()),
            (json!({"ev":"edit","sf":"s1","id":REPLY,"from":0,"to":0,"text":"reply draft","cursor":11,"len":0}), Vec::new()),
        ],
    );
    let (_, permission) = output.split_once("7501;state=blocked:kind=permission").unwrap();
    let (restored, _) = permission.split_once("7501;state=blocked:kind=question").unwrap();
    assert!(restored.contains("Reply to @bob"), "the conversation must return before its notice");
    let reading = app.reading.expect("open the acknowledged preview on the first input");
    assert_eq!(app.entries[reading].post, 1);
    assert_eq!(app.surface.held, Some(app.entries[reading].serial));
    assert!(app.unread.is_empty());
    assert_eq!(app.input.text(), "reply draft");
}

#[test]
fn a_recap_can_trim_the_stream_before_the_hidden_conversation_is_drawn() {
    use crate::app::MAX_ENTRIES;
    use crate::runtime::member::{AgentEvent, TurnRetry};
    use serde_json::json;
    let mut app = working();
    app.paused = true;
    app.agents[0].since = None;
    while app.entries.len() < MAX_ENTRIES - 1 {
        app.entry("collab", None, Kind::Info, "Older entry".into(), String::new());
    }
    app.recap.armed = true;
    app.recap.idle = Duration::ZERO;
    let end_turn = AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: TurnRetry::Never };
    let output = run_reads(
        &mut app,
        vec![(json!({"ev":"visible","sf":"s1","visible":false}), vec![hidden_question(1, "bob", "which way?"), Ev::Agent(0, end_turn), Ev::Redraw])],
    );
    assert_eq!(app.entries.len(), MAX_ENTRIES / 2 + 1);
    assert_eq!(app.entries.last().unwrap().topic, "recap");
    let (frame, _) = output.split_once("7501;state=blocked:kind=question").unwrap();
    assert!(frame.contains("Reply to @bob"));
    assert_eq!(app.unread.iter().map(|&i| app.entries[i].post).collect::<Vec<_>>(), [1]);
}

/// A freeze seen in use: Tern had said the surface was
/// hidden and sent no `visible:true`, then a click came. Only a shown
/// window takes a key or a click, so it is drawn, with what came while
/// hidden; a later `visible:false` hides it again.
#[test]
fn a_key_after_a_hidden_report_draws_the_frame() {
    let mut app = conversation();
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("collab.log");
    let target = crate::platform::log::Target::open(&log).unwrap();
    let _scope = target.enter();
    let ask = crate::runtime::member::AgentEvent::Ask {
        request_id: "1".into(),
        tool: "Bash".into(),
        input: serde_json::json!({"command":"fixture command"}),
        suggestions: serde_json::Value::Null,
        why: String::new(),
    };
    let output = run_with_member_event(
        &mut app,
        true,
        vec![
            serde_json::json!({"ev":"visible","sf":"s1","visible":false}),
            serde_json::json!({"ev":"edit","sf":"s1","id":EDITOR,"from":0,"to":0,"text":"a","cursor":1,"len":0}),
            serde_json::json!("\u{7}"), // Ctrl+G
            serde_json::json!({"ev":"visible","sf":"s1","visible":false}),
            serde_json::json!({"ev":"edit","sf":"s1","id":EDITOR,"from":1,"to":1,"text":"b","cursor":2,"len":1}),
        ],
        Some((2, Ev::Agent(0, ask))),
    );
    // output[n]: what was written before the n-th read
    let frames: Vec<_> = output.iter().map(|chunk| chunk.contains("\x1b_tsp;f;")).collect();
    assert_eq!(frames, [false, true, false, false, true, false, false], "a frame before each read");
    assert!(output[4].contains("fixture command"));
    // each change once, by its cause, and the notice by its state alone
    let text = std::fs::read_to_string(&log).unwrap();
    let lines: Vec<_> = text.lines().filter_map(|line| line.split_once(" Tern ").map(|(_, said)| said)).collect();
    assert_eq!(
        lines,
        [
            "visible=false via=visible",
            // the edit, routed to its handler: typing says nothing of the window
            "input while hidden: msg",
            "notice state=blocked:kind=permission",
            "visible=true via=input",
            "visible=false via=visible",
            "input while hidden: msg"
        ],
        "{text}"
    );
}

#[test]
fn a_hidden_turn_error_is_sent_once_until_opened_in_my_messages() {
    use crate::runtime::member::{AgentEvent, TurnRetry};
    let mut app = app();
    app.filter = Filter::Group;
    let output = run_with_member_event(
        &mut app,
        true,
        vec![
            serde_json::json!({"ev":"visible","sf":"s1","visible":false}),
            serde_json::json!({"ev":"visible","sf":"another","visible":true}),
            serde_json::json!({"ev":"visible","sf":"s1","visible":true}),
            serde_json::json!("\u{10}"), // Ctrl+P: list, not read yet.
            serde_json::json!("\r"),     // Open the error.
            serde_json::json!({"ev":"visible","sf":"s1","visible":true}),
        ],
        Some((
            2,
            Ev::Agent(
                0,
                AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: "Raw provider account: fixture-123".into(), retry: TurnRetry::Never },
            ),
        )),
    );
    assert_eq!(output.iter().map(|chunk| chunk.matches("7501;state=error:").count()).sum::<usize>(), 1);
    assert!(output[3].contains("7501;state=error:") && !output[3].contains("\x1b_tsp;f;"));
    assert!(output.iter().any(|chunk| chunk.contains("@alice · turn failed")));
    let opened = output.iter().position(|chunk| chunk.contains("Raw provider account: fixture-123")).unwrap();
    assert!(output[opened].contains("7501;state=idle:") && output[opened].contains(r#""aria":"Back""#));
    assert!(app.surface.unseen_failures.is_empty());
}

#[test]
fn a_done_shot_received_while_hidden_is_loaded_when_tern_returns() {
    use std::io::Write as _;
    // Exercise JSON-escaped paths on Unix too; Windows already has backslashes.
    let mut shot = tempfile::Builder::new().prefix(if cfg!(unix) { "shot\\" } else { "shot" }).tempfile().unwrap();
    // The fake terminal records the blob and does not decode its image.
    shot.write_all(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x40\0\0\0\x20").unwrap();
    let mut app = conversation();
    let output = run_with_member_event(
        &mut app,
        false,
        vec![
            serde_json::json!({"ev":"resize","sf":"s1","cols":100,"visible":false}),
            serde_json::json!({"ev":"edit","sf":"s1","id":EDITOR,"from":0,"to":0,"text":"draft while hidden","cursor":18,"len":0}),
            serde_json::json!({"ev":"visible","sf":"another","visible":true}),
            serde_json::json!({"ev":"focus","sf":"s1","id":EDITOR}),
            serde_json::json!("\u{7}"),
            serde_json::json!({"ev":"visible","sf":"s1","visible":false}),
            serde_json::json!({"ev":"visible","sf":"s1","visible":true}),
            serde_json::json!({"ev":"visible","sf":"s1","visible":true}),
        ],
        Some((
            6,
            Ev::Post(crate::runtime::hub::Posted {
                id: 7,
                author: "collab".into(),
                kind: "done".into(),
                body: format!("@alice finished task 90\nshot: {}", shot.path().display()),
                mentions: Vec::new(),
                about: Default::default(),
            }),
        )),
    );
    let path = serde_json::to_string(shot.path()).unwrap();
    let preview: Vec<_> = output.iter().map(|frame| frame.contains(&path)).collect();
    assert!(preview[..8].iter().all(|shown| !shown), "{preview:?}");
    assert!(preview[8], "{preview:?}");
    assert!(!preview[9], "{preview:?}");
}

#[test]
fn unanswered_tray_and_tape_actions_show_one_local_notice() {
    let mut app = conversation();
    let entries = app.entries.len();
    let next_post = app.hub.next_msg();
    let action = |id, act, value| serde_json::json!({"ev":"action","sf":"s1","id":id,"act":act,"value":value});
    let output = run(
        &mut app,
        true,
        vec![
            action("dock.tray", "tray.kill", "unknown-secret"),
            action("dock.tray", "tray.kill", "alice"),
            action("dock.tray", "tray.kill", "alice"),
            action("dock.tray", "tray.dismiss", "alice"),
            action("dock.tray", "fleet.tape", "on"),
            action("layer.tape.tape", "tray.retry", "alice"),
            action("layer.tape.tape", "tray.retry", ""),
        ],
    );
    assert_eq!(app.entries.len(), entries);
    assert_eq!(app.hub.next_msg(), next_post);
    assert!(app.agents[0].queue.is_empty());
    assert!(!output.iter().any(|writes| writes.contains("unknown-secret")));
    assert!(output[3].contains("/stop @alice"));
    assert!(!output[4].contains("/stop @alice"));
    assert!(output[5].contains("There is no finished job card"));
    assert!(output[7].contains("Use Retry on the failed turn"), "{}", output[7]);
    assert!(!output[8].contains("Use Retry on the failed turn"));
}

#[test]
fn terminal_error_logs_only_safe_diagnostics() {
    let mut app = conversation();
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("collab.log");
    let target = crate::platform::log::Target::open(&log).unwrap();
    let _scope = target.enter();
    run(
        &mut app,
        true,
        vec![
            serde_json::json!({"ev":"error","sf":"s1","s":4,"op":2,"msg":"private-value","id":"node-7"}),
            serde_json::json!({"ev":"error","sf":"s1","msg":format!("unknown property `gap-x` {}", "x".repeat(200)),"sheet":"collab"}),
        ],
    );
    let text = std::fs::read_to_string(log).unwrap();
    // a protocol error: where, not what the document said
    assert!(text.contains("Tern protocol error: frame=4 op=2 id=node-7"), "{text}");
    assert!(!text.contains("private-"));
    // a stylesheet's: the sheet and the start of what Tern said of collab's CSS
    let sheet = text.lines().find(|l| l.contains("Tern stylesheet error")).unwrap();
    assert!(sheet.contains("sheet=collab msg=unknown property `gap-x` x") && !sheet.contains(&"x".repeat(120)), "{sheet}");
    assert!(sheet.as_bytes()[2] == b':' && sheet.as_bytes()[5] == b':', "{sheet}");
}

#[test]
#[ignore = "measure on a quiet core"]
fn tern_session_event_cost() {
    use std::sync::atomic::Ordering::Relaxed;

    let mut app = conversation();
    let count = 3000;
    let visible = std::env::var_os("COLLAB_MEASURE_HIDDEN").is_none();
    let events = std::iter::once(serde_json::json!({"ev":"visible","sf":"s1","visible":visible}))
        .chain((0..count).map(|i| serde_json::json!({"ev":"edit","sf":"s1","id":EDITOR,"from":0,"to":usize::from(i > 0),"text":if i % 2 == 0 { "a" } else { "b" },"cursor":1,"len":usize::from(i > 0)})))
        .collect();
    let before = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let time = Instant::now();
    let output = run(&mut app, true, events);
    println!(
        "visible={visible}: {:?}, {:.2} allocations, {:.2} bytes per event (about {} wire bytes)",
        time.elapsed() / count,
        (crate::ALLOCS.load(Relaxed) - before.0) as f64 / f64::from(count),
        (crate::ALLOC_BYTES.load(Relaxed) - before.1) as f64 / f64::from(count),
        output.iter().map(String::len).sum::<usize>() / count as usize,
    );
}

/// Sends each read's member events as the read comes, so that they wake
/// the loop apart: a send returns only once the forwarder took the one
/// before it and woke the loop for it.
struct Ticks(Rc<RefCell<Peer>>, mpsc::SyncSender<Ev>, std::collections::VecDeque<Vec<Ev>>, tern_sdk::term::Waker);

impl Terminal for Ticks {
    fn waker(&self) -> Option<tern_sdk::term::Waker> {
        Some(self.3.clone())
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.borrow_mut().writes.extend_from_slice(bytes);
        Ok(())
    }

    fn read(&mut self, buf: &mut [u8], _: Option<Duration>) -> io::Result<Option<usize>> {
        let Some(next) = self.0.borrow_mut().input.pop_front() else { return Ok(Some(0)) };
        for ev in self.2.pop_front().unwrap_or_default() {
            self.1.send(ev).unwrap();
        }
        buf[..next.len()].copy_from_slice(&next);
        Ok(Some(next.len()))
    }
}

/// A terminal whose empty input times out: it waits the loop's whole
/// timeout, then gives nothing. A wait of a second or more stands for
/// the 30 s a real pane waits with nothing to do: the waits left are
/// skipped.
struct Waits(Rc<RefCell<Peer>>, tern_sdk::term::Waker);

impl Terminal for Waits {
    fn waker(&self) -> Option<tern_sdk::term::Waker> {
        Some(self.1.clone())
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.borrow_mut().writes.extend_from_slice(bytes);
        Ok(())
    }

    fn read(&mut self, buf: &mut [u8], timeout: Option<Duration>) -> io::Result<Option<usize>> {
        let mut peer = self.0.borrow_mut();
        let Some(mut next) = peer.input.pop_front() else { return Ok(Some(0)) };
        if next.is_empty() {
            let Some(timeout) = timeout.filter(|t| *t < Duration::from_secs(1)) else {
                while next.is_empty() {
                    next = peer.input.pop_front().unwrap_or_default();
                }
                buf[..next.len()].copy_from_slice(&next);
                return Ok(Some(next.len()));
            };
            std::thread::sleep(timeout);
            return Ok(None);
        }
        buf[..next.len()].copy_from_slice(&next);
        Ok(Some(next.len()))
    }
}

/// A Tern that sends each input after its delay, counted from the read
/// that took the one before, and is silent in between.
/// Its waker gives the loop its long wait.
struct Timed(std::collections::VecDeque<(Duration, Vec<u8>)>, Instant, tern_sdk::term::Waker);

impl Terminal for Timed {
    fn waker(&self) -> Option<tern_sdk::term::Waker> {
        Some(self.2.clone())
    }

    fn write(&mut self, _: &[u8]) -> io::Result<()> {
        Ok(())
    }

    fn read(&mut self, buf: &mut [u8], timeout: Option<Duration>) -> io::Result<Option<usize>> {
        let Some((delay, _)) = self.0.front() else { return Ok(Some(0)) };
        let left = (self.1 + *delay).saturating_duration_since(Instant::now());
        if timeout.is_some_and(|t| t < left) {
            std::thread::sleep(timeout.unwrap_or_default());
            return Ok(None);
        }
        std::thread::sleep(left);
        let (_, next) = self.0.pop_front().unwrap_or_default();
        self.1 = Instant::now();
        buf[..next.len()].copy_from_slice(&next);
        Ok(Some(next.len()))
    }
}

/// Tern acks nothing in a silent wait: the loop wakes to log the stall,
/// and an ack the SDK takes in its wait ends it, named by the input
/// before the ack, not by the input after it.
#[test]
fn a_silent_wait_logs_a_stall_and_the_input_before_the_ack_that_ends_it() {
    let mut app = conversation();
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("collab.log");
    let target = crate::platform::log::Target::open(&log).unwrap();
    let _scope = target.enter();
    let (hub, server) = crate::runtime::server::start(&app.paths).unwrap();
    app.hub = hub;
    let ev = |e: serde_json::Value| format!("\x1b_tsp;e;{e}\x1b\\").into_bytes();
    let hello = serde_json::json!({"r":"hello","v":1,"term":"tern","apc":65536,"credits":1,"cols":100,"features":[]});
    let ms = Duration::from_millis;
    let input = [
        (ms(0), format!("\x1b_tsp;r;{hello}\x1b\\").into_bytes()),
        // a key while the first frame waits, then silence past the stall
        (ms(50), ev(serde_json::json!({"ev":"edit","sf":"s1","id":EDITOR,"from":0,"to":0,"text":"a","cursor":1,"len":0}))),
        (ms(2500), ev(serde_json::json!({"ev":"ack","sf":"s1","s":1}))),
        (ms(100), ev(serde_json::json!({"ev":"theme","dark":true}))),
        (ms(50), ev(serde_json::json!({"ev":"gone","sf":"s1","ids":["s1"]}))),
    ]
    .into();
    app.surface.wire = Frames::default();
    let (_tx, rx) = mpsc::sync_channel(0);
    let session = Session::with_terminal(
        super::frames::Counted::new(Timed(input, Instant::now(), tern_sdk::term::Waker::new().unwrap()), app.surface.wire.clone()),
        options().record(None),
    )
    .unwrap()
    .unwrap();
    app.run_tsp(session, rx, &mut Some(server), &mut false, None).unwrap();
    let text = std::fs::read_to_string(log).unwrap();
    let lines: Vec<_> = text.lines().filter(|l| l.contains(" Tern ")).collect();
    // A slow machine can log another stall after these: nothing acks the frames that follow.
    assert!(lines.len() >= 2, "{text}");
    assert!(lines[0].contains("Tern frames wait for an ack: for=") && lines[0].contains("unacked=1") && lines[0].contains("visible=true"), "{text}");
    assert!(lines[1].contains("Tern acked again after") && lines[1].ends_with("input before the ack=msg"), "{text}");
}

/// `ready` runs after the group server and the session start, so a test's
/// deadline does not include their time (seconds on a slow Windows runner).
fn run_to_timeout(app: &mut App, ready: impl FnOnce(&mut App)) -> String {
    let (hub, server) = crate::runtime::server::start(&app.paths).unwrap();
    app.hub = hub;
    let features: &[&str] = if app.surface.pace { &["pace"] } else { &[] };
    let hello = serde_json::json!({"r":"hello","v":1,"term":"tern","apc":65536,"credits":1000000,"cols":100,"features":features});
    let gone = serde_json::json!({"ev":"gone","sf":"s1","ids":["s1"]});
    // the hello, waits that time out, then the pane goes
    let input = std::iter::once(format!("\x1b_tsp;r;{hello}\x1b\\").into_bytes())
        .chain(std::iter::repeat_n(Vec::new(), 10))
        .chain(std::iter::once(format!("\x1b_tsp;e;{gone}\x1b\\").into_bytes()))
        .collect();
    let peer = Rc::new(RefCell::new(Peer { input, ..Peer::default() }));
    let (_tx, rx) = mpsc::sync_channel(0);
    let session = Session::with_terminal(Waits(peer.clone(), tern_sdk::term::Waker::new().unwrap()), options().record(None)).unwrap().unwrap();
    ready(app);
    app.run_tsp(session, rx, &mut Some(server), &mut false, None).unwrap();
    String::from_utf8_lossy(&peer.borrow().writes).into_owned()
}

#[test]
fn the_tern_loop_draws_the_recap_when_its_wait_ends() {
    let mut app = conversation();
    app.recap.armed = true;
    app.recap.idle = Duration::from_millis(50);
    let output = run_to_timeout(&mut app, |_| {});
    assert_eq!(app.entries.iter().filter(|e| e.topic == "recap").count(), 1);
    assert!(output.contains("Recap while you were away"), "the recap row was not drawn");
}

#[test]
fn the_tern_loop_stops_pacing_a_reply_without_another_member_event() {
    use crate::runtime::member::AgentEvent;
    let mut app = conversation();
    app.tern = true;
    app.surface.pace = true;
    let output = run_to_timeout(&mut app, |app| app.agent_event(0, AgentEvent::Text("The reply arrived in one piece.".into())));
    let start = output.find(r#""stream":true"#).expect("the reply starts paced");
    assert!(output[start..].contains(r#""stream":null"#), "the reply never settled: {output}");
}

#[test]
fn the_tern_loop_redraws_when_suggestions_expire_without_input() {
    use crate::app::SUGGESTION_TTL;
    let mut app = conversation();
    let output = run_to_timeout(&mut app, |app| {
        let old = Instant::now() - (SUGGESTION_TTL - Duration::from_millis(500));
        app.remember_suggestion("alice", "first suggestion", old);
        app.remember_suggestion("bob", "newest suggestion", old);
    });
    let (_, expired) = output.split_once("@bob newest suggestion").expect("show the suggestion first");
    assert!(expired.contains("@name · / menu · $ shell"), "normal hint was not restored");
    assert!(expired.contains(r#"["del","dock.next"]"#), "the older suggestion was not removed");
    assert!(app.ghosts.is_empty());
}

/// An app whose member works, with no progress label shown yet. Its group
/// check is an hour ahead, so `elapsed()` stays 0: the loop's 15 s check,
/// which draws a frame in a wake the threads' order picks, does not come
/// in a count of frames however long the server and the run take.
fn working() -> App {
    let mut app = conversation();
    app.checked = Some(Instant::now() + Duration::from_secs(3600));
    app.agents[0].status = Status::Working;
    app.agents[0].since = Some(Instant::now());
    app.agents[0].request_state = Some((Instant::now(), crate::runtime::member::RequestState::Progress));
    app
}

/// Runs the Tern loop on `reads`, one at a time: each read's terminal
/// input, and the member events sent as it comes.
fn run_reads(app: &mut App, reads: Vec<(serde_json::Value, Vec<Ev>)>) -> String {
    let (hub, server) = crate::runtime::server::start(&app.paths).unwrap();
    app.hub = hub;
    let hello = serde_json::json!({"r":"hello","v":1,"term":"tern","apc":65536,"credits":1000000,"cols":100,"features":["tray"]});
    let gone = serde_json::json!({"ev":"gone","sf":"s1","ids":["s1"]});
    let input = std::iter::once(format!("\x1b_tsp;r;{hello}\x1b\\"))
        .chain(reads.iter().map(|(input, _)| format!("\x1b_tsp;e;{input}\x1b\\")))
        .chain(std::iter::once(format!("\x1b_tsp;e;{gone}\x1b\\")))
        .map(String::into_bytes)
        .collect();
    let peer = Rc::new(RefCell::new(Peer { input, ..Peer::default() }));
    let (tx, rx) = mpsc::sync_channel(0);
    let reads = std::iter::once(Vec::new()).chain(reads.into_iter().map(|(_, events)| events)).collect();
    let terminal = Ticks(peer.clone(), tx, reads, tern_sdk::term::Waker::new().unwrap());
    let wire = app.surface.wire.clone();
    let session = Session::with_terminal(super::frames::Counted::new(terminal, wire), options().record(None)).unwrap().unwrap();
    app.run_tsp(session, rx, &mut Some(server), &mut false, None).unwrap();
    String::from_utf8_lossy(&peer.borrow().writes).into_owned()
}

/// The frames the Tern loop draws for a working member's events, one read
/// of them at a time; each read's own input is an ack, which wakes nothing.
fn frames_for(reads: Vec<Vec<Ev>>) -> usize {
    let mut app = working();
    let ack = serde_json::json!({"ev":"ack","sf":"s1","s":1});
    run_reads(&mut app, reads.into_iter().map(|events| (ack.clone(), events)).collect());
    assert!(app.checked.is_some_and(|t| t > Instant::now()), "the group check ran and drew a frame of its own");
    app.surface.frames
}

#[test]
fn progress_ticks_that_change_no_label_draw_no_frame_and_the_next_text_draws_one() {
    use crate::runtime::member::{AgentEvent, RequestState};
    let tick = || vec![Ev::Agent(0, AgentEvent::RequestState(RequestState::Progress))];
    let text = || vec![Ev::Agent(0, AgentEvent::Delta("Checking the test".into()))];
    // the last tick makes sure the loop was woken for what came before it
    let quiet: Vec<_> = (0..50).map(|_| tick()).chain([tick()]).collect();
    let ticks_then_text: Vec<_> = (0..50).map(|_| tick()).chain([text(), tick()]).collect();
    let text_alone: Vec<_> = std::iter::once(tick()).chain((1..50).map(|_| Vec::new())).chain([text(), tick()]).collect();
    let (quiet, ticks_then_text, text_alone) = (frames_for(quiet), frames_for(ticks_then_text), frames_for(text_alone));
    let counts = format!("quiet {quiet}, ticks then text {ticks_then_text}, text alone {text_alone}");
    assert_eq!(ticks_then_text, text_alone, "{counts}");
    assert_eq!(ticks_then_text, quiet + 1, "{counts}");
}

#[test]
fn stop_is_taken_and_drawn_at_once_before_and_amid_quiet_progress_ticks() {
    use crate::runtime::member::{AgentEvent, RequestState};
    use std::sync::atomic::{AtomicBool, Ordering};
    let ack = || (serde_json::json!({"ev":"ack","sf":"s1","s":1}), vec![Ev::Agent(0, AgentEvent::RequestState(RequestState::Progress))]);
    let stop = || (serde_json::json!({"ev":"send","sf":"s1","id":EDITOR,"text":"/stop @all"}), Vec::new());
    let quiet = frames_for((0..51).map(|_| ack().1).collect());
    for (name, reads) in [
        ("before", std::iter::once(ack()).chain([stop()]).chain((0..50).map(|_| ack())).collect::<Vec<_>>()),
        ("amid", (0..25).map(|_| ack()).chain([stop()]).chain((0..26).map(|_| ack())).collect()),
    ] {
        let mut app = working();
        let flag = std::sync::Arc::new(AtomicBool::new(false));
        app.commands.side_runs.push(crate::app::SideWork { name: app.agents[0].name.clone(), stop: flag.clone(), thread: std::thread::spawn(|| ()) });
        run_reads(&mut app, reads);
        assert!(app.checked.is_some_and(|t| t > Instant::now()), "{name}: the group check ran and drew a frame of its own");
        assert!(flag.load(Ordering::Acquire), "{name}: /stop reached the member's work");
        // the read with /stop drew its frame; the ticks around it drew none.
        // Before them, /stop may come in the first wake's pass and share its frame.
        let frames = app.surface.frames;
        assert!(if name == "amid" { frames == quiet + 1 } else { frames <= quiet + 1 }, "{name}: {frames} frames, quiet {quiet}");
    }
}

#[test]
fn tern_stop_ignores_only_the_first_return_click() {
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, Ordering};

    let hidden = json!({"ev":"visible","sf":"s1","visible":false});
    let shown = json!({"ev":"visible","sf":"s1","visible":true});
    let click = json!({"ev":"action","sf":"s1","id":"dock.line.bar.stop","act":"click"});
    let command = json!({"ev":"send","sf":"s1","id":EDITOR,"text":"/stop @all"});
    let pasted_command = json!("\u{1b}[200~/stop @all\u{1b}[201~");
    let enter = json!("\r");
    for (events, working_now, warns, stops) in [
        (vec![click.clone()], true, false, true),
        (vec![hidden.clone(), click.clone()], true, true, false),
        (vec![hidden.clone(), shown.clone(), click.clone()], true, true, false),
        (vec![hidden.clone(), click.clone(), click.clone()], true, true, true),
        (vec![hidden.clone(), shown.clone(), click.clone(), click.clone()], true, true, true),
        (vec![hidden.clone(), click], false, false, false),
        (vec![command.clone()], true, false, true),
        (vec![hidden.clone(), command.clone()], true, false, true),
        (vec![hidden.clone(), shown.clone(), command], true, false, true),
        (vec![hidden, shown, pasted_command, enter], true, false, true),
    ] {
        let mut app = if working_now { working() } else { conversation() };
        let flag = std::sync::Arc::new(AtomicBool::new(false));
        app.commands.side_runs.push(crate::app::SideWork { name: app.agents[0].name.clone(), stop: flag.clone(), thread: std::thread::spawn(|| ()) });
        let output = run(&mut app, true, events.clone()).concat();
        assert_eq!(flag.load(Ordering::Acquire), stops, "{events:?}");
        assert_eq!(output.contains("Stop was not pressed: this window had just come back."), warns, "{events:?}");
        assert_eq!(output.contains("Click Stop again to stop everyone."), warns, "{events:?}");
    }
}
