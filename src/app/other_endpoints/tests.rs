use super::*;
use crate::harness::others::fake::{json_reply, serve, take};

fn act(w: &mut Window, action: Action) {
    assert!(!w.act(action));
}

fn finish(w: &mut Window) {
    let until = Instant::now() + Duration::from_secs(5);
    while w.busy() {
        w.poll();
        assert!(Instant::now() < until, "the endpoint check did not finish");
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn setup_selects_only_an_explicit_model_and_keeps_its_full_id() {
    let home = tempfile::tempdir().unwrap();
    let (url, received, server) = serve(vec![
        json_reply(200, r#"{"data":[{"id":"first"},{"id":"owner/fast:latest"}]}"#),
        json_reply(200, r#"{"choices":[{"message":{"content":"This model does not call tools."}}]}"#),
    ]);
    endpoint::add(home.path(), "local", &url, "fake-key".into(), &AtomicBool::new(false)).unwrap();
    let mut w = Window::setup(home.path().to_owned(), false);
    act(&mut w, Action::Pick(0));
    assert!(w.take_model().is_none());
    act(&mut w, Action::Pick(1));
    assert!(w.busy());
    act(&mut w, Action::Pick(1));
    finish(&mut w);
    assert!(w.take_model().is_none());
    assert_eq!(w.message(), Some(NO_TOOLS));
    act(&mut w, Action::Back);
    assert!(w.row(3).unwrap().text.ends_with("no tool calls"));
    act(&mut w, Action::Pick(1));
    assert!(!w.busy());
    act(&mut w, Action::Save);
    assert_eq!(w.take_model().as_deref(), Some("others/local/owner/fast:latest"));
    server.join().unwrap();
    let requests: Vec<_> = received.try_iter().collect();
    assert_eq!(requests.len(), 2);
    let body: serde_json::Value = serde_json::from_str(&requests[1].body).unwrap();
    assert_eq!(body["model"], "owner/fast:latest");
}

#[test]
fn adds_refreshes_sets_a_window_and_removes_an_endpoint() {
    let home = tempfile::tempdir().unwrap();
    let (url, received, server) =
        serve(vec![json_reply(200, r#"{"data":[{"id":"model","context_length":40000},{"id":"other"}]}"#), json_reply(200, r#"{"data":[{"id":"other"}]}"#)]);
    let mut w = Window::new(home.path().to_owned(), false);
    act(&mut w, Action::Add);
    w.paste(&url);
    assert!(w.row(1).unwrap().text.ends_with("local"));
    act(&mut w, Action::Pick(2));
    let secret = "fake-key-endpoint-ui";
    w.paste(secret);
    let surface = w.tern(true).to_json().to_string();
    assert!(surface.contains(MASK) && !surface.contains(secret), "{surface}");
    act(&mut w, Action::Save);
    finish(&mut w);
    assert_eq!(w.message(), Some("Endpoint saved."));

    act(&mut w, Action::Pick(0));
    assert!(w.row(2).unwrap().text.contains("40000 (from the endpoint)"));
    act(&mut w, Action::Pick(0));
    assert!(matches!(w.page, Page::Endpoint(_)));
    act(&mut w, Action::Pick(1));
    assert!(matches!(w.page, Page::Window { .. }) && w.focus() == Some(FIELD_IDS[0]));
    w.paste("64000");
    act(&mut w, Action::Save);
    finish(&mut w);
    act(&mut w, Action::Pick(0));
    act(&mut w, Action::Refresh);
    finish(&mut w);
    act(&mut w, Action::Pick(0));
    assert_eq!(w.row(2).unwrap().text, "other · Context window: 64000");
    server.join().unwrap();
    let lines: Vec<_> = received.try_iter().map(|request| request.line).collect();
    assert_eq!(lines, ["GET /v1/models HTTP/1.1"; 2]);
    act(&mut w, Action::Remove);
    assert!(w.prompt().unwrap().contains("Remove local?"));
    act(&mut w, Action::Save);
    finish(&mut w);
    assert_eq!(w.message(), Some("No saved endpoints"));
}

fn key(w: &mut Window, code: KeyCode) {
    assert!(!w.key(KeyEvent::from(code)));
}

fn typed(w: &mut Window, text: &str) {
    for c in text.chars() {
        key(w, KeyCode::Char(c));
    }
}

/// The form's field `i` as the Tern tree draws it: the field, its input.
fn drawn(w: &Window, i: usize) -> (serde_json::Value, serde_json::Value) {
    let mut field = w.tern(true).to_json();
    for key in ["setup", "step", "body", &format!("field{i}")] {
        field = field["c"].as_array().unwrap().iter().find(|n| n["p"]["key"] == key).unwrap().clone();
    }
    let input = field["c"][0].clone();
    (field, input)
}

fn set_field(w: &mut Window, i: usize, text: &str) {
    let Page::Add { fields, .. } = &mut w.page else { panic!("not the form") };
    fields[i].set(text.into());
}

fn texts(w: &Window) -> [String; 3] {
    let Page::Add { fields, .. } = &w.page else { panic!("not the form") };
    fields.each_ref().map(|f| f.text().to_owned())
}

#[test]
fn form_fields_are_labelled_full_width_inputs_that_edit_at_the_caret() {
    let home = tempfile::tempdir().unwrap();
    let mut w = Window::new(home.path().to_owned(), false);
    act(&mut w, Action::Add);
    let (field, input) = drawn(&w, 0);
    assert_eq!((field["k"].as_str(), field["p"]["label"].as_str()), (Some("field"), Some("API base URL")));
    assert_eq!(input["k"], "input");
    assert!(input["p"].get("readonly").is_none() && input["p"].get("prompt").is_none() && input["p"].get("suffix").is_none(), "{input}");
    assert_eq!(w.focus(), Some(FIELD_IDS[0]));

    typed(&mut w, "http://localhost:8080/v1");
    assert_eq!(texts(&w)[1], "local", "the address suggests a name");
    // fix a typo in the middle: the port
    key(&mut w, KeyCode::Home);
    for _ in 0.."http://localhost:".len() {
        key(&mut w, KeyCode::Right);
    }
    for _ in 0..4 {
        key(&mut w, KeyCode::Delete);
    }
    typed(&mut w, "11434");
    assert_eq!(texts(&w)[0], "http://localhost:11434/v1");
    assert_eq!(drawn(&w, 0).1["p"]["cursor"], "http://localhost:11434".len());
    // a paste goes in at the caret
    key(&mut w, KeyCode::End);
    key(&mut w, KeyCode::Backspace);
    w.paste("1\n");
    assert_eq!(texts(&w)[0], "http://localhost:11434/v1");

    key(&mut w, KeyCode::Tab);
    assert_eq!(w.focus(), Some(FIELD_IDS[1]));
    key(&mut w, KeyCode::Backspace);
    typed(&mut w, "-box");
    key(&mut w, KeyCode::BackTab);
    typed(&mut w, "/");
    assert_eq!(texts(&w)[..2], ["http://localhost:11434/v1/", "loca-box"], "a name changed by hand stays");
}

#[test]
fn the_terminal_puts_its_caret_where_the_keys_edit() {
    let home = tempfile::tempdir().unwrap();
    let mut w = Window::new(home.path().to_owned(), false);
    act(&mut w, Action::Add);
    typed(&mut w, "http://localhost:1/v1");
    key(&mut w, KeyCode::Home);
    for _ in 0..3 {
        key(&mut w, KeyCode::Right);
    }
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    let draw = |term: &mut ratatui::Terminal<ratatui::backend::TestBackend>, w: &Window| {
        term.draw(|f| w.terminal(None, f, &mut Default::default(), |_, _| {})).unwrap();
        let at = term.get_cursor_position().unwrap();
        let row = crate::tui::buffer_text(term.backend().buffer(), false).lines().nth(usize::from(at.y)).unwrap().to_owned();
        (at.x, row)
    };
    // the window is 80 wide in 100: its text starts at 11, after "› "
    let (x, row) = draw(&mut term, &w);
    assert!(row.contains("› API base URL: http://localhost:1/v1"), "{row}");
    assert_eq!(x, 11 + 2 + "API base URL: ".len() as u16 + 3);
    key(&mut w, KeyCode::Tab);
    key(&mut w, KeyCode::Tab);
    typed(&mut w, "fake");
    let (x, row) = draw(&mut term, &w);
    assert!(row.contains(&format!("› API key: {MASK}")), "{row}");
    assert_eq!(x, 11 + 2 + "API key: ".len() as u16 + MASK.chars().count() as u16);
}

#[test]
fn the_api_key_reaches_the_tree_only_as_dots_in_a_readonly_field() {
    let home = tempfile::tempdir().unwrap();
    let mut w = Window::new(home.path().to_owned(), false);
    act(&mut w, Action::Add);
    act(&mut w, Action::Pick(KEY_FIELD));
    let secret = "sk-fake-1885-secret";
    typed(&mut w, &secret[..5]);
    w.paste(&secret[8..]);
    for _ in secret[8..].chars() {
        key(&mut w, KeyCode::Left);
    }
    typed(&mut w, &secret[5..8]);
    assert_eq!(texts(&w)[KEY_FIELD], secret);
    let tree = w.tern(true).to_json().to_string();
    for part in [secret, &secret[..5], &secret[5..8], &secret[8..]] {
        assert!(!tree.contains(part), "{part:?} in {tree}");
    }
    let (_, input) = drawn(&w, KEY_FIELD);
    assert_eq!(input["p"]["text"], "•".repeat(secret.len()));
    assert_eq!(input["p"]["cursor"], 8);
    assert_eq!(input["p"]["readonly"], true);
    // Tern's native editing never writes it, even with the page's number
    let page = w.shown;
    w.field_event(page, KEY_FIELD, Some(Edit { from: 0, to: 0, text: "x".into(), cursor: 1 }));
    assert_eq!(texts(&w)[KEY_FIELD], secret);
}

#[test]
fn a_full_field_takes_a_shorter_text_over_its_selection() {
    let home = tempfile::tempdir().unwrap();
    let mut w = Window::new(home.path().to_owned(), false);
    act(&mut w, Action::Add);
    let ctrl_a = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL);
    let full = "é".repeat(MAX_FIELD / 2);
    w.paste(&full);
    assert_eq!(texts(&w)[0], full);
    typed(&mut w, "x");
    assert_eq!(texts(&w)[0], full, "one more byte does not fit");
    // typed over the selection
    assert!(!w.key(ctrl_a));
    typed(&mut w, "h");
    assert_eq!(texts(&w)[0], "h");
    // pasted over the selection
    w.paste(&full);
    assert!(!w.key(ctrl_a));
    w.paste("http://localhost:1/v1");
    assert_eq!(texts(&w)[0], "http://localhost:1/v1");
    // Tern's native edit over a UTF-16 range: "é" is one unit, two bytes
    set_field(&mut w, 0, &full);
    let page = w.shown;
    w.field_event(page, 0, Some(Edit { from: 1, to: 3, text: "ab".into(), cursor: 3 }));
    assert_eq!(texts(&w)[0], format!("éab{}", "é".repeat(MAX_FIELD / 2 - 3)));
    w.field_event(page, 0, Some(Edit { from: 0, to: 1, text: "abcde".into(), cursor: 5 }));
    assert_eq!(texts(&w)[0].len(), MAX_FIELD - 2, "a longer text that does not fit is dropped");
    // a control character never goes in by a key
    set_field(&mut w, 0, "");
    key(&mut w, KeyCode::Char('\u{1b}'));
    assert_eq!(texts(&w)[0], "");
}

#[test]
fn a_late_or_unfit_edit_from_tern_is_dropped() {
    let home = tempfile::tempdir().unwrap();
    let mut w = Window::new(home.path().to_owned(), false);
    act(&mut w, Action::Add);
    let page = w.shown;
    let edit = |text: &str| Some(Edit { from: 0, to: 0, text: text.into(), cursor: text.encode_utf16().count() });
    w.field_event(page, 0, edit("http://localhost:1/v1"));
    assert_eq!(texts(&w)[..2], ["http://localhost:1/v1", "local"]);
    // the address's edit comes after Tab gave the keys to the name
    key(&mut w, KeyCode::Tab);
    w.field_event(page, 0, edit("x"));
    assert_eq!(texts(&w)[..2], ["http://localhost:1/v1", "local"]);
    // a click on the address gives it the keys back
    w.field_event(page, 0, None);
    assert_eq!(w.pick, 0);
    w.field_event(page, 0, edit("\u{1b}"));
    w.field_event(page, 0, edit(&"x".repeat(MAX_FIELD)));
    assert_eq!(texts(&w)[0], "http://localhost:1/v1");
    let (_send, result) = mpsc::channel();
    w.job = Some(Job { stop: Arc::new(AtomicBool::new(false)), result, worker: None });
    w.field_event(page, 0, edit("busy"));
    w.job = None;
    assert_eq!(texts(&w)[0], "http://localhost:1/v1");
    // the window closed and opened again: the old page's edit is late
    let mut w = Window::new(home.path().to_owned(), false);
    act(&mut w, Action::Add);
    w.field_event(page, 0, edit("old"));
    assert_eq!(texts(&w)[0], "");
    assert!(tsp::button(&tsp::Msg::EndpointField(page, 0, edit("not a click"))).is_none());
    assert!(tsp::button(&tsp::Msg::EndpointField(page, 0, None)).is_none());
}

#[test]
fn the_context_window_is_a_field_with_its_own_error() {
    let home = tempfile::tempdir().unwrap();
    let (url, _received, server) = serve(vec![json_reply(200, r#"{"data":[{"id":"one"}]}"#)]);
    endpoint::add(home.path(), "local", &url, "fake-key".into(), &AtomicBool::new(false)).unwrap();
    server.join().unwrap();
    let mut w = Window::new(home.path().to_owned(), false);
    act(&mut w, Action::Pick(0));
    act(&mut w, Action::Pick(0));
    let (field, input) = drawn(&w, 0);
    assert_eq!((field["p"]["label"].as_str(), field["p"]["hint"].as_str()), (Some(WINDOW_LABEL), Some(WINDOW_HINT)));
    assert_eq!(input["p"].get("readonly"), None);
    typed(&mut w, "64k");
    act(&mut w, Action::Save);
    assert_eq!(drawn(&w, 0).0["p"]["error"], WINDOW_ERROR);
    key(&mut w, KeyCode::Backspace);
    assert!(drawn(&w, 0).0["p"].get("error").is_none());
    typed(&mut w, "000");
    act(&mut w, Action::Save);
    finish(&mut w);
    act(&mut w, Action::Pick(0));
    assert_eq!(w.row(2).unwrap().text, "one · Context window: 64000");
}

#[test]
fn a_broken_file_is_shown_without_hiding_or_removing_another_saved_endpoint() {
    let home = tempfile::tempdir().unwrap();
    let (url, _received, server) = serve(vec![json_reply(200, r#"{"data":[{"id":"one"}]}"#)]);
    endpoint::add(home.path(), "sound", &url, "fake-key".into(), &AtomicBool::new(false)).unwrap();
    server.join().unwrap();
    std::fs::write(home.path().join("others/broken.json"), "not an endpoint").unwrap();
    let mut w = Window::new(home.path().to_owned(), false);
    assert_eq!(w.row(0).unwrap().text, "broken");
    assert_eq!(w.row(1).unwrap().text, "sound");
    act(&mut w, Action::Pick(0));
    assert!(w.problem().is_some_and(|(title, next)| title == "Collab cannot read this endpoint" && next.contains("broken")));
    act(&mut w, Action::Remove);
    act(&mut w, Action::Save);
    finish(&mut w);
    assert_eq!(w.row(0).unwrap().text, "sound");
}

#[test]
fn rejects_plain_remote_http_and_invalid_or_taken_names_in_the_form() {
    let home = tempfile::tempdir().unwrap();
    let (url, _received, server) = serve(vec![json_reply(200, r#"{"data":[{"id":"one"}]}"#)]);
    endpoint::add(home.path(), "taken", &url, "fake-key".into(), &AtomicBool::new(false)).unwrap();
    server.join().unwrap();
    let mut w = Window::new(home.path().to_owned(), false);
    act(&mut w, Action::Add);
    w.paste("http://192.168.1.2:11434/v1");
    act(&mut w, Action::Save);
    assert!(w.invalid.is_some_and(|(field, reason)| field == 0 && reason.contains("localhost")));
    assert!(matches!(w.page, Page::Add { .. }));
    let surface = w.tern(true).to_json().to_string();
    assert!(surface.contains("localhost"), "the reason shows under the address: {surface}");
    let select_all = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL);
    assert!(!w.key(select_all));
    w.paste(&url);
    assert!(w.invalid.is_none(), "an edit clears the reason");
    act(&mut w, Action::Pick(1));
    assert!(!w.key(select_all));
    w.paste("../bad");
    act(&mut w, Action::Save);
    assert_eq!(w.invalid, endpoint::valid_name("../bad").err().map(|reason| (1, reason)));
    assert!(!w.key(select_all));
    w.paste("taken");
    act(&mut w, Action::Save);
    finish(&mut w);
    assert!(w.problem().is_some_and(|(title, next)| title == "The endpoint was not saved" && next.contains("Use a different name")));
    assert!(matches!(w.page, Page::Add { .. }));
    let surface = w.tern(true).to_json().to_string();
    assert!(surface.contains("collab.setup.notice.title") && surface.contains("Use a different name"), "{surface}");
}

#[test]
fn the_terminal_window_is_a_box_in_a_session_and_the_start_column_in_setup() {
    let home = tempfile::tempdir().unwrap();
    let draw = |w: &Window, project: Option<&str>| {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        let mut hits = Vec::new();
        term.draw(|f| w.terminal(project, f, &mut Default::default(), |area, action| hits.push((area, action)))).unwrap();
        let buf = term.backend().buffer().clone();
        let rows: Vec<_> = crate::tui::buffer_text(&buf, false).lines().map(str::to_owned).collect();
        (rows, buf, hits)
    };
    let at = |rows: &[String], text: &str| rows.iter().position(|row| row.contains(text)).unwrap_or_else(|| panic!("{text}: {rows:#?}"));
    let mut w = Window::new(home.path().to_owned(), false);
    let (rows, _, hits) = draw(&w, None);
    let (top, keys) = (at(&rows, "┌ Saved endpoints "), at(&rows, "└ Enter  Add endpoint    Esc  Close "));
    assert_eq!(keys - top, 3, "the box is as tall as its text: {rows:#?}");
    assert_eq!(hits.iter().filter(|(_, action)| *action == Action::Back).count(), 1);
    act(&mut w, Action::Add);
    w.paste("not an address");
    act(&mut w, Action::Save);
    for project in [None, Some("/work/demo")] {
        let (rows, buf, hits) = draw(&w, project);
        let (field, name) = (at(&rows, "› API base URL: not an address"), at(&rows, "  Endpoint name:"));
        assert!(name > field + 1, "the reason stands under its field: {rows:#?}");
        let x = rows[field].chars().position(|c| c == '›').unwrap() as u16;
        let indent = if project.is_none() { 2 } else { 0 };
        assert_eq!(buf[(x + indent, field as u16 + 1)].fg, ratatui::style::Color::Red);
        if project.is_none() {
            for y in field as u16 + 1..name as u16 {
                assert_eq!(buf[(x + 1, y)].symbol(), " ");
                assert_eq!(buf[(x + 2, y)].fg, ratatui::style::Color::Red);
            }
            let top = at(&rows, "┌ Saved endpoints ");
            let bottom = at(&rows, "└ Enter  Save endpoint");
            let right = rows[top].chars().position(|c| c == '┐').unwrap() as u16;
            for y in top as u16 + 1..bottom as u16 {
                assert_eq!(buf[(x - 1, y)].symbol(), "│");
                assert_eq!(buf[(right, y)].symbol(), "│");
            }
        }
        let keys = at(&rows, "Enter  Save endpoint    Tab  Next    Esc  Back");
        for (label, action) in [("Enter", Action::Save), ("Esc", Action::Back)] {
            let x = rows[keys][..rows[keys].find(label).unwrap()].chars().count() as u16;
            assert!(hits.iter().any(|&(area, hit)| hit == action && area.contains((x, keys as u16).into())), "{label}: {hits:?}");
        }
        if project.is_some() {
            assert!(at(&rows, "collab v") < at(&rows, "Saved endpoints") && at(&rows, "Saved endpoints") < at(&rows, "/work/demo"));
            assert!(at(&rows, "/work/demo") < field && !rows.iter().any(|row| row.contains('┌')), "{rows:#?}");
        }
    }
}

#[test]
fn blocks_recorded_keys_and_cancels_an_open_window_on_stop() {
    let home = tempfile::tempdir().unwrap();
    let mut w = Window::new(home.path().to_owned(), true);
    act(&mut w, Action::Add);
    assert_eq!(w.problem(), Some((signin::NO_KEY_HERE, signin::API_RECORDING)));
    assert!(matches!(w.page, Page::List));
    let (send, result) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    w.job = Some(Job { stop: stop.clone(), result, worker: None });
    let mut app = App::offline(&["alice"]);
    app.other_endpoints = Some(w);
    app.stop_named(&["all".into()]);
    assert!(stop.load(Ordering::Acquire));
    assert!(send.send(Ok(Vec::new())).is_err());
    assert!(app.other_endpoints.is_none());
}

#[test]
fn a_cancel_before_the_worker_starts_does_not_remove_a_saved_file() {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("others/keep.json");
    std::fs::create_dir(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "broken endpoint file that can still be removed").unwrap();
    let mut app = App::offline(&["alice"]);
    let mut w = Window::new(home.path().to_owned(), false);
    let (release, start) = mpsc::channel();
    let (_send, result) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    w.job = Some(Job { stop: stop.clone(), result, worker: None });
    app.other_endpoints = Some(w);
    let path = home.path().to_owned();
    let thread = thread::spawn(move || {
        start.recv().unwrap();
        Job::execute(&path, &stop, |home, _| endpoint::remove(home, "keep").map(drop)).is_none()
    });
    app.stop_named(&["all".into()]);
    release.send(()).unwrap();
    assert!(thread.join().unwrap());
    assert!(file.exists());
}

#[test]
fn escape_during_a_model_check_discards_the_late_answer() {
    use std::{io::Write, net::TcpListener};
    let home = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let (arrived, request) = mpsc::channel();
    let (release, reply) = mpsc::channel();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        assert_eq!(take(&socket).line, "GET /v1/models HTTP/1.1");
        arrived.send(()).unwrap();
        reply.recv().unwrap();
        let body = r#"{"data":[{"id":"one"}]}"#;
        let _ = write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    });
    let mut w = Window::new(home.path().to_owned(), false);
    act(&mut w, Action::Add);
    w.paste(&url);
    act(&mut w, Action::Pick(2));
    w.paste("fake-key");
    act(&mut w, Action::Save);
    let worker = Arc::downgrade(&w.job.as_ref().unwrap().stop);
    let mut app = App::offline(&["alice"]);
    app.other_endpoints = Some(w);
    request.recv_timeout(Duration::from_secs(5)).unwrap();
    app.key(KeyEvent::from(KeyCode::Esc));
    assert!(app.other_endpoints.is_none());
    app.other_endpoints = Some(Window::new(home.path().to_owned(), false));
    release.send(()).unwrap();
    server.join().unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    while worker.strong_count() != 0 {
        assert!(Instant::now() < until, "canceled check did not finish");
        thread::sleep(Duration::from_millis(2));
    }
    app.poll_endpoints();
    assert_eq!(app.other_endpoints.as_ref().unwrap().message(), Some("No saved endpoints"));
    assert!(endpoint::list(home.path()).is_empty());
}
