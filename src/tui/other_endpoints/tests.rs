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
    let surface = w.tern().to_json().to_string();
    assert!(surface.contains(MASK) && !surface.contains(secret), "{surface}");
    act(&mut w, Action::Save);
    finish(&mut w);
    assert_eq!(w.message(), Some("Endpoint saved."));

    act(&mut w, Action::Pick(0));
    assert!(w.row(2).unwrap().text.contains("40000 (from the endpoint)"));
    act(&mut w, Action::Pick(0));
    assert!(matches!(w.page, Page::Endpoint(_)));
    act(&mut w, Action::Pick(1));
    assert!(w.prompt().unwrap().contains("Leave empty to use 32k."));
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
    assert_eq!(w.message(), Some("No saved endpoints."));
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
    assert!(w.message().unwrap().contains("broken"));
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
    assert!(w.message().unwrap().contains("localhost"));
    assert!(matches!(w.page, Page::Add { .. }));
    w.paste(&url);
    act(&mut w, Action::Pick(1));
    w.paste("../bad");
    act(&mut w, Action::Save);
    assert_eq!(w.message(), endpoint::valid_name("../bad").err());
    w.paste("taken");
    act(&mut w, Action::Save);
    finish(&mut w);
    assert!(w.message().unwrap().contains("Use a different name"));
    assert!(matches!(w.page, Page::Add { .. }));
}

#[test]
fn blocks_recorded_keys_and_cancels_an_open_window_on_stop() {
    let home = tempfile::tempdir().unwrap();
    let mut w = Window::new(home.path().to_owned(), true);
    act(&mut w, Action::Add);
    assert_eq!(w.message(), Some(RECORDING));
    assert!(matches!(w.page, Page::List));
    let (send, result) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    w.job = Some(Job { stop: stop.clone(), result });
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
    w.job = Some(Job { stop: stop.clone(), result });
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
    assert_eq!(app.other_endpoints.as_ref().unwrap().message(), Some("No saved endpoints."));
    assert!(endpoint::list(home.path()).is_empty());
}
