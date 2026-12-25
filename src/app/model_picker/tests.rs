use super::*;
use crate::harness::others::fake::{json_reply, serve, take};

const ID: &str = "team/tool:1";
const MODEL: &str = "others/a/team/tool:1";
const LIST: &str = r#"{"data":[{"id":"team/tool:1"}]}"#;

#[test]
fn picker_uses_a_key_free_snapshot_of_three_hundred_models_with_full_ids() {
    let home = tempfile::tempdir().unwrap();
    let data = (0..299).map(|i| serde_json::json!({"id": format!("owner/fixture:{i}")})).chain([serde_json::json!({"id": ID})]).collect::<Vec<_>>();
    let (url, _, server) = serve(vec![json_reply(200, &serde_json::json!({"data": data}).to_string()), json_reply(200, LIST)]);
    for name in ["a", "b"] {
        endpoint::add(home.path(), name, &url, "fake-picker-key".into(), &AtomicBool::new(false)).unwrap();
    }
    server.join().unwrap();
    endpoint::set_tools(home.path(), "a", ID, Some(true)).unwrap();
    endpoint::set_tools(home.path(), "b", ID, Some(false)).unwrap();
    let mut app = TerminalApp::offline(&["alice"]);
    app.read_others(home.path());
    endpoint::remove(home.path(), "a").unwrap();
    // Removing the file does not change a frame. Opening the picker anew reads it again.
    assert_eq!(app.picker_models().filter(|(m, _)| m.starts_with("others/a/")).count(), 300);
    assert_eq!(app.picker_models().find(|(m, _)| m == MODEL).unwrap().1, "calls tools");
    let b = "others/b/team/tool:1";
    assert_eq!(app.picker_models().find(|(m, _)| m == b).unwrap().1, "no tool calls");
    assert_eq!(app.picker_models().nth(usize::from(app.picker_at(MODEL))).unwrap().0, MODEL);
    app.panel = Some((Panel::Model(0), app.picker_at(MODEL)));
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    let frame = terminal.draw(|f| app.draw(f)).unwrap();
    let text: String = frame.buffer.content.iter().map(|c| c.symbol()).collect();
    assert!(text.contains(MODEL) && text.contains("calls tools") && !text.contains("fake-picker-key"));
    app.on_msg(tsp::Msg::Model(MODEL.into()));
    assert_eq!(app.agents[0].model.as_deref(), Some(MODEL));
    assert!(app.other_model_facts(&app.agents[0]).any(|line| line.contains("32k (assumed)")));
    assert_eq!(app.other_switch_note(0, b).as_deref(), Some("Starts a new conversation: the current one stays with a."));
    app.agents[0].status = Status::Working;
    endpoint::set_tools(home.path(), "b", ID, None).unwrap();
    app.read_others(home.path());
    assert!(!app.knows_picker_model(MODEL) && app.knows_picker_model(b));
    app.choose_model(0, b);
    assert!(!app.has_tool_check());
    assert_eq!(app.agents[0].model.as_deref(), Some(MODEL));
    assert!(app.entries.iter().any(|e| e.text.contains("once its turn ends")));
}

#[test]
fn a_failed_model_query_keeps_the_selection_on_a_row_under_the_reading_row() {
    for error in [ExternalError::TimedOut, ExternalError::NotInstalled] {
        for panel in [Panel::Model(0), Panel::Members] {
            let mut app = App::offline(&["alice"]);
            let row = endpoint::Model { id: ID.into(), name: ID.into(), window: None, window_set: None, tools: Some(true) };
            app.picker.others = vec![(MODEL.into(), row)];
            let job = Arc::new(AtomicBool::new(false));
            app.picker.external_job = Some(job.clone());
            let at = app.picker_at(MODEL);
            app.panel = Some((panel, at));
            app.external_models_ready(job, Err(error));
            assert_eq!(app.picker_at(MODEL), if error == ExternalError::TimedOut { at - 1 } else { at });
            assert!(app.panel == Some((panel, app.picker_at(MODEL))));
        }
    }
}

#[test]
fn checks_an_unknown_model_once_and_keeps_a_transient_failure_unknown() {
    let home = tempfile::tempdir().unwrap();
    let (url, received, server) = serve(vec![
        json_reply(200, LIST),
        json_reply(503, r#"{"error":{"message":"Try again later"}}"#),
        json_reply(200, r#"{"choices":[{"message":{"tool_calls":[{"function":{"name":"ping"}}]}}]}"#),
    ]);
    let stop = AtomicBool::new(false);
    endpoint::add(home.path(), "a", &url, "fake-picker-key".into(), &stop).unwrap();
    let mut app = App::offline(&["alice"]);
    app.read_others(home.path());
    app.choose_model(0, MODEL);
    assert!(app.has_tool_check());
    app.choose_model(0, MODEL);
    finish(&mut app);
    assert_eq!(app.agents[0].model.as_deref(), Some(MODEL));
    assert_eq!(app.others_model(MODEL).unwrap().tools, None);
    assert!(app.entries.iter().any(|e| e.text.contains("Try again later")));
    app.opts.model = Some(MODEL.into());
    app.choose_model(0, "default");
    finish(&mut app);
    assert!(app.agents[0].model.is_none());
    app.choose_model(0, MODEL);
    assert!(!app.has_tool_check());
    assert_eq!(app.others_model(MODEL).unwrap().tools, Some(true));
    server.join().unwrap();
    assert_eq!(received.try_iter().filter(|r| r.line.starts_with("POST")).count(), 2);
}

#[test]
fn a_restart_with_a_new_default_forgets_only_an_incompatible_others_session() {
    for (model, saved, follows) in [
        ("others/a/team/tool:2", "others-fixture@a", true),
        ("others/b/team/tool:1", "others-fixture@a", false),
        ("others/a/team/tool:2", "others-fixture", false),
        ("openai/fixture", "others-fixture@a", false),
        ("others/a/team/tool:2", "other-provider-session", false),
    ] {
        let mut app = App::offline(&["alice"]);
        app.opts.model = Some(MODEL.into());
        app.keep_start_model();
        app.choose_model(0, "default");
        assert!(app.paths.picks("alice").0.is_none());
        let item = serde_json::value::RawValue::from_string(r#"{"role":"user","content":"Old conversation"}"#.into()).unwrap();
        app.hub
            .write(|s| {
                s.save_session("alice", saved, None)?;
                s.items_add(saved, &[item])
            })
            .unwrap();
        app.opts.model = Some(model.into());
        let (a, moves) = kept_agent(&app.paths, &app.hub, &app.opts, harness::provider::Route::Plan, "alice");
        assert!(a.model.is_none());
        assert_eq!(a.harness, harness::Kind::of(Some(model)));
        assert_eq!(moves, !follows, "{saved} → {model}");
        assert_eq!(a.session.as_deref(), follows.then_some(saved));
        assert_eq!(app.hub.read(|s| s.saved_session("alice")).unwrap().as_ref().map(|(s, _)| s.as_str()), follows.then_some(saved));
        let mut items = Vec::new();
        app.hub.read(|s| s.items_of(saved, &mut items)).unwrap();
        assert_eq!(items.len(), 1, "the old conversation stays stored");
    }
}

#[test]
fn a_late_tool_check_cannot_switch_a_member_after_escape_stop_or_removal() {
    for cancel in ["esc", "stop", "removed", "different model"] {
        let home = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let (started, request) = mpsc::channel();
        let (release, reply) = mpsc::channel();
        let server = thread::spawn(move || {
            use std::io::Write;
            let send = |mut socket: std::net::TcpStream, body: &str| {
                let _ =
                    write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            };
            let (socket, _) = listener.accept().unwrap();
            take(&socket);
            send(socket, LIST);
            let (socket, _) = listener.accept().unwrap();
            assert!(take(&socket).line.starts_with("POST"));
            started.send(()).unwrap();
            reply.recv_timeout(Duration::from_secs(5)).unwrap();
            send(socket, r#"{"choices":[{"message":{"content":"Done"}}]}"#);
        });
        endpoint::add(home.path(), "a", &url, "fake-picker-key".into(), &AtomicBool::new(false)).unwrap();
        let mut app = App::offline(&["alice"]);
        app.read_others(home.path());
        app.choose_model(0, MODEL);
        request.recv_timeout(Duration::from_secs(5)).unwrap();
        match cancel {
            "esc" => app.key(KeyEvent::from(KeyCode::Esc)),
            "stop" => app.stop_named(&["alice".into()]),
            "removed" => {
                app.remove("alice");
                app.spawn("alice");
            }
            _ => app.choose_model(0, "opus"),
        }
        release.send(()).unwrap();
        server.join().unwrap();
        assert!(!app.has_tool_check(), "{cancel}");
        app.poll_endpoints();
        assert_eq!(app.agents[0].model.as_deref(), (cancel == "different model").then_some("opus"));
    }
}

fn finish(app: &mut App) {
    let until = Instant::now() + Duration::from_secs(5);
    while app.has_tool_check() {
        app.poll_endpoints();
        assert!(Instant::now() < until, "the tool check did not finish");
        thread::sleep(Duration::from_millis(2));
    }
}
