use super::*;
use crate::tui::TerminalApp as App;
use crate::{
    app::{Ev, tsp::Msg},
    runtime::member::AgentEvent,
};

#[test]
#[ignore = "local sign-in frame measurement"]
fn sign_in_choice_cost() {
    let window = Window::new(Provider::Codex, false);
    let draw = || std::hint::black_box(window.tern(&["ann", "bob"], |_| (), false));
    drop(draw());
    let n: u64 = std::env::var("N").ok().and_then(|n| n.parse().ok()).unwrap_or(12_000);
    let (allocs, bytes) = (crate::ALLOCS.load(Ordering::Relaxed), crate::ALLOC_BYTES.load(Ordering::Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        drop(draw());
    }
    println!(
        "{:.1} allocs, {:.1} B, {:.1} ns per frame",
        (crate::ALLOCS.load(Ordering::Relaxed) - allocs) as f64 / n.max(1) as f64,
        (crate::ALLOC_BYTES.load(Ordering::Relaxed) - bytes) as f64 / n.max(1) as f64,
        start.elapsed().as_nanos() as f64 / n.max(1) as f64,
    );
}

fn waiting() -> (App, [mpsc::Receiver<()>; 2]) {
    let mut app = App::offline(&["ann", "bob"]);
    let replies = std::array::from_fn(|i| {
        let (reply, rx) = mpsc::channel();
        app.agent_event(i, AgentEvent::LoginNeeded(Provider::Codex, Need::Missing, reply));
        rx
    });
    assert_eq!(app.sign_in.as_ref().unwrap().waiters.len(), 2);
    (app, replies)
}

fn attach(app: &mut App) -> (Arc<AtomicBool>, mpsc::Sender<Event>, mpsc::Receiver<String>) {
    let stop = Arc::new(AtomicBool::new(false));
    let (paste, returned) = mpsc::channel();
    let (send, events) = mpsc::channel();
    app.sign_in.as_mut().unwrap().window.worker = Some(Worker { stop: Arc::clone(&stop), paste, events, threads: Vec::new() });
    (stop, send, returned)
}

fn refusal(title: &'static str, next: &'static str, stage: &'static str, status: u16, code: &'static str, action: Retry) -> ErrorText {
    crate::harness::notice::Notice::new(title, next, crate::harness::notice::Detail { stage, status: Some(status), code: Some(code) }, Some(action)).into()
}

fn fixture(window: &mut Window, scene: &str) {
    match scene {
        "browser-wait" | "other-computer" | "return-address" | "browser-unopened" => {
            window.address = Some(("https://example.invalid/authorize?state=fixture-state".into(), 1455));
            if scene == "other-computer" {
                window.act(Action::OtherComputer);
            }
            if scene == "return-address" {
                window.paste("http://127.0.0.1:1455/auth/callback?code=fixture-code&state=fixture-state".into());
            }
            window.unopened = scene == "browser-unopened";
        }
        "code-refused" => {
            window.failure = Some(refusal(
                "The sign-in code was not accepted",
                "Start a new sign-in and use the return address from that attempt.",
                "sign-in",
                400,
                "invalid_grant",
                Retry::SignInAgain,
            ))
        }
        "workspace-refused" => {
            window.failure = Some(refusal(
                "Codex is not enabled for this workspace",
                "Choose a workspace with access, or ask its administrator to enable it.",
                "sign-in",
                403,
                "missing_codex_entitlement",
                Retry::SignInAgain,
            ))
        }
        "key-refused" => {
            window.api_key = true;
            window.failure = Some(refusal(
                "OpenAI did not accept the API key",
                "Check the key for the intended API project, or enter a new key.",
                "API key check",
                401,
                "invalid_api_key",
                Retry::UseAnotherApiKey,
            ));
        }
        "key-rate-limited" => {
            window.api_key = true;
            window.input = "fixture-api-key".into();
            window.failure = Some(refusal(
                "OpenAI is limiting requests for this API key",
                "Wait a moment, then try again.",
                "API key check",
                429,
                "rate_limit_exceeded",
                Retry::TryAgain,
            ));
        }
        _ => panic!("unknown sign-in fixture {scene}"),
    }
}

#[test]
fn the_return_field_opens_by_choice_by_paste_or_after_a_known_failure() {
    let mut window = Window::first_member(Provider::Codex, false);
    fixture(&mut window, "browser-wait");
    let web = |window: &Window| window.tern(&[], |_| (), true).to_json().to_string();
    window.paste("not a return address".into());
    assert!(!window.shows_field() && window.input.is_empty());
    assert!(web(&window).contains(OTHER_COMPUTER) && !web(&window).contains("Paste return address"));

    assert_eq!(window.key(KeyEvent::from(KeyCode::Char('r'))), Some(Action::OtherComputer));
    window.act(Action::OtherComputer);
    assert!(window.shows_field() && web(&window).contains("Paste return address") && !web(&window).contains(UNOPENED));

    let mut window = Window::first_member(Provider::Codex, false);
    fixture(&mut window, "return-address");
    assert!(window.shows_field() && !web(&window).contains("fixture-code") && !web(&window).contains(UNOPENED));

    let mut window = Window::first_member(Provider::Codex, false);
    fixture(&mut window, "browser-wait");
    let (done, opening) = mpsc::channel();
    window.opening = Some(opening);
    done.send(false).unwrap();
    assert!(window.poll().is_none());
    assert!(window.shows_field() && web(&window).contains(UNOPENED));
    let (done, opening) = mpsc::channel();
    window.opening = Some(opening);
    done.send(true).unwrap();
    assert!(window.poll().is_none());
    assert!(window.shows_field() && !web(&window).contains(UNOPENED));

    let mut remote = Window::first_member(Provider::Codex, true);
    fixture(&mut remote, "browser-wait");
    assert!(remote.shows_field() && !web(&remote).contains(UNOPENED));
}

#[test]
fn r_opens_the_return_field_after_an_unrelated_key_and_types_in_the_open_field() {
    let mut window = Window::first_member(Provider::Codex, false);
    fixture(&mut window, "browser-wait");
    assert_eq!(window.key(KeyCode::Char('x').into()), None);
    assert!(window.input.is_empty());
    assert_eq!(window.key(KeyCode::Char('h').into()), None);
    assert!(!window.shows_field());
    let action = window.key(KeyCode::Char('R').into()).unwrap();
    assert_eq!(action, Action::OtherComputer);
    window.act(action);
    assert!(window.shows_field() && window.input.is_empty());
    assert_eq!(window.key(KeyCode::Char('R').into()), None);
    assert_eq!(window.input, "R");
}

#[test]
fn a_folded_return_field_opens_only_when_the_split_paste_is_recognized() {
    let mut window = Window::first_member(Provider::Codex, false);
    fixture(&mut window, "browser-wait");
    window.paste("http://example.test/auth/callback?code=unrelated".into());
    assert!(window.input.is_empty() && !window.shows_field());
    window.paste("http://127.0.0.1:1455/auth/".into());
    assert!(!window.shows_field());
    window.paste("callback?code=fixture-secret&state=s".into());
    assert!(window.shows_field());
    assert_eq!(window.input, "http://127.0.0.1:1455/auth/callback?code=fixture-secret&state=s");
    let tree = window.tern(&[], |_| (), true).to_json().to_string();
    assert!(tree.contains("callback?••••••••") && !tree.contains("fixture-secret") && !tree.contains("&state=s"));
}

#[test]
fn editing_during_a_key_check_keeps_the_original_key_for_a_transient_retry() {
    let (mut app, _replies) = waiting();
    let (_, output, _) = attach(&mut app);
    let window = &mut app.sign_in.as_mut().unwrap().window;
    window.api_key = true;
    window.paste("fixture-original-key".into());
    window.submitted = true;
    window.key(KeyCode::Backspace.into());
    window.key(KeyCode::Char('x').into());
    window.paste("fixture-replacement".into());
    output.send(Event::End(Err(refusal("Too many requests", "Try again.", "API key check", 429, "rate_limit_exceeded", Retry::TryAgain)))).unwrap();
    assert!(window.poll().is_none());
    assert!(window.can_save_key());
    assert_eq!(window.key_button(), "Try again");
    assert_eq!(window.input, "fixture-original-key");
    assert!(!window.tern(&[], |_| (), true).to_json().to_string().contains("fixture-original-key"));
}

pub(in crate::app) fn record_start(session: &mut tern_sdk::Session<Msg>, scene: &str) -> ratatui::buffer::Buffer {
    let mut window = Window::first_member(Provider::Codex, false);
    fixture(&mut window, scene);
    StartScreen::tern(session, TITLE)
        .with_project(std::path::Path::new("/work/demo/warehouse"))
        .render(|head| window.start(head, Msg::SignInAction), None)
        .unwrap();
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    term.draw(|frame| window.terminal(&[], frame, &mut Default::default(), |_, _| {})).unwrap();
    term.backend().buffer().clone()
}

#[test]
fn api_retry_and_field_error_have_distinct_actions_in_both_views() {
    for (scene, code, label, field_error) in
        [("key-refused", "invalid_api_key", "Save API key", true), ("key-rate-limited", "rate_limit_exceeded", "Try again", false)]
    {
        let mut window = Window::first_member(Provider::Codex, false);
        fixture(&mut window, scene);
        let tree = window.tern(&[], |_| (), true).to_json();
        let nodes = tree["c"][0]["c"][0]["c"].as_array().unwrap();
        let field = nodes.iter().find(|n| n["k"] == "field").unwrap();
        assert_eq!(field["p"]["error"].as_str().is_some_and(|text| text.contains(code)), field_error);
        assert_eq!(nodes.iter().any(|n| n["p"]["key"] == "notice" && n.to_string().contains(code)), !field_error);
        assert_eq!(window.key_button(), label);
        assert!(!tree.to_string().contains("fixture-api-key"));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        term.draw(|frame| window.terminal(&[], frame, &mut Default::default(), |_, _| {})).unwrap();
        let text = crate::tui::buffer_text(term.backend().buffer(), false);
        assert!(text.contains(code) && text.contains("Esc  Back"), "{text}");
        assert!(!text.contains("fixture-api-key"));
        assert_eq!(text.contains("Enter  Try again"), !field_error);
    }
}

pub(crate) fn assert_safe_refusal(error: ErrorText, code: &str, secrets: &[&str]) {
    let mut app = App::offline(&["ann"]);
    app.open_sign_in(Provider::Codex);
    let (_, send, _) = attach(&mut app);
    send.send(Event::Address("http://127.0.0.1:1455/authorize?state=fixture".into(), 1455)).unwrap();
    send.send(Event::End(Err(error))).unwrap();
    app.poll_sign_in();
    let window = &mut app.sign_in.as_mut().unwrap().window;
    let view = serde_json::to_string(&window.tern(&[], |_| (), true).to_json()).unwrap();
    assert!(window.act(Action::Copy).is_none());
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let frame = crate::tui::buffer_text(term.backend().buffer(), false).split_whitespace().collect::<Vec<_>>().join(" ");
    for text in [&view, &frame] {
        assert!(text.contains(code), "{text}");
        for secret in secrets {
            assert!(!text.contains(secret));
        }
    }
}

#[test]
fn the_api_key_stays_in_the_sign_in_window_and_a_refusal_keeps_it_open() {
    let mut app = App::offline(&["ann"]);
    app.input.set("keep the draft".into());
    app.open_sign_in(Provider::Codex);
    let tern = |app: &App| serde_json::to_string(&app.sign_in.as_ref().unwrap().window.tern(&[], |_| (), false).to_json()).unwrap();
    let view = tern(&app);
    assert!(view.contains("Sign in with ChatGPT") && view.contains("Use an API key"));
    let window = &mut app.sign_in.as_mut().unwrap().window;
    window.opens_here = true;
    app.key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
    assert!(!tern(&app).contains(" characters"));
    // Even key input that resembles a callback must show no prefix.
    let secret = "http://127.0.0.1:1455/auth/callback?code=HIDDEN";
    let wrapped = format!("\x1b[200~\"{secret}\"\x1b[201~");
    app.handle(Ev::Paste(wrapped.clone()));
    let view = tern(&app);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let frame = crate::tui::buffer_text(term.backend().buffer(), false);
    assert!(view.contains(API_MASK) && frame.contains(API_MASK));
    let count = format!("{} characters", secret.chars().count());
    assert!(view.contains(&count) && frame.contains(&count));
    assert!(!view.contains("127.0.0.1") && !frame.contains("127.0.0.1"));
    assert!(!view.contains("HIDDEN") && !frame.contains("HIDDEN"));
    assert_eq!(app.sign_in.as_ref().unwrap().window.input, wrapped);
    assert!(app.entries.iter().all(|e| !e.text.contains("HIDDEN") && !e.detail.contains("HIDDEN")));
    let (_, send, _) = attach(&mut app);
    send.send(Event::End(Err("OpenAI did not accept the API key (HTTP 401).".into()))).unwrap();
    app.poll_sign_in();
    let view = tern(&app);
    assert!(view.contains("HTTP 401") && !view.contains(secret));
    assert!(app.sign_in.as_ref().unwrap().window.input.is_empty());
    app.key(KeyEvent::from(KeyCode::Esc));
    assert!(app.sign_in.is_none());
    assert_eq!(app.input.text(), "keep the draft");
}

#[test]
fn the_api_key_and_return_address_are_labelled_readonly_fields_with_the_caret_after_the_mask() {
    let mut window = Window::new(Provider::Codex, false);
    window.opens_here = true;
    assert!(!window.shows_field());
    window.act(Action::ApiKey);
    assert!(window.shows_field());
    let secret = "sk-fake-1885";
    window.paste(secret.into());
    window.key(KeyEvent::from(KeyCode::Left));
    window.key(KeyEvent::from(KeyCode::Char('x')));
    let tree = window.tern(&[], |_| (), false).to_json();
    let step = &tree["c"][0]["c"][0];
    let field = step["c"].as_array().unwrap().iter().find(|n| n["k"] == "field").unwrap();
    let input = &field["c"][0];
    assert_eq!((&field["k"], &field["p"]["label"]), (&"field".into(), &"API key".into()));
    assert_eq!((&input["p"]["text"], &input["p"]["readonly"]), (&API_MASK.into(), &true.into()));
    // nothing hidden to move along: the caret stays after the dots
    assert_eq!(input["p"]["cursor"], API_MASK.chars().count());
    assert!(!tree.to_string().contains("sk-fake"));
    assert_eq!(window.input, format!("{secret}x"));

    let mut window = Window::new(Provider::Codex, false);
    window.address = Some(("http://127.0.0.1:1455/authorize".into(), 1455));
    window.paste("http://127.0.0.1:1455/auth/callback?state=test&code=HIDDEN".into());
    let tree = window.tern(&[], |_| (), false).to_json();
    let field = tree["c"][0]["c"][0]["c"].as_array().unwrap().iter().find(|n| n["k"] == "field").unwrap();
    let (shown, _) = window.shown().unwrap();
    assert_eq!(field["p"]["label"], "Return address");
    assert_eq!((&field["c"][0]["p"]["text"], &field["c"][0]["p"]["cursor"]), (&shown.clone().into(), &shown.encode_utf16().count().into()));
    assert!(shown.starts_with("http://127.0.0.1:1455/auth/callback?") && !tree.to_string().contains("HIDDEN"));
}

#[test]
fn a_terminal_field_uses_the_themes_own_text_and_page_colors() {
    let mut key = Window::new(Provider::Codex, false);
    key.opens_here = true;
    key.act(Action::ApiKey);
    let mut address = Window::new(Provider::Codex, false);
    address.address = Some(("http://127.0.0.1:1455/authorize".into(), 1455));
    address.act(Action::OtherComputer);
    for (mut window, hint, typed) in [(key, API_INPUT, "sk-fake"), (address, "Paste return address", "x")] {
        for empty in [true, false] {
            if !empty {
                window.paste(typed.into());
            }
            let shown = if empty { hint.to_owned() } else { window.shown().unwrap().0 };
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
            term.draw(|frame| window.terminal(&[], frame, &mut Default::default(), |_, _| {})).unwrap();
            let buffer = term.backend().buffer();
            let frame = crate::tui::buffer_text(buffer, false);
            let (x, y) = frame.lines().enumerate().find_map(|(y, line)| line.find(&shown).map(|x| (line[..x].chars().count() as u16, y as u16))).unwrap();
            use ratatui::style::{Color, Modifier};
            let cell = &buffer[(x, y)];
            assert_eq!((cell.fg, cell.bg), (Color::Reset, Color::Reset), "{shown}");
            assert!(cell.modifier.contains(Modifier::REVERSED), "{shown}");
            assert_eq!(cell.modifier.contains(Modifier::ITALIC), empty, "{shown}");
        }
    }
}

#[test]
fn the_api_key_reports_the_limit_and_does_not_submit_truncated_input() {
    let mut window = Window::new(Provider::Codex, false);
    window.opens_here = true;
    window.act(Action::ApiKey);
    window.paste("x".repeat(MAX_ADDRESS - 2));
    window.key(KeyEvent::from(KeyCode::Char('é')));
    let count = format!("{} characters · limit reached", MAX_ADDRESS - 1);
    assert_eq!(window.shown().unwrap(), (API_MASK.into(), count.clone()));
    assert!(window.can_save_key());

    window.key(KeyEvent::from(KeyCode::Char('x')));
    assert_eq!(window.input.len(), MAX_ADDRESS);
    assert_eq!(window.failure.as_ref().map(ErrorText::as_str), Some(API_TOO_LONG));
    assert!(!window.can_save_key());
    window.act(Action::Submit);
    assert!(window.worker.is_none());
    let tree = window.tern(&[], |_| (), false).to_json().to_string();
    assert!(tree.contains(&count) && tree.contains(API_TOO_LONG));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    let mut selection = crate::tui::selection::Region::default();
    term.draw(|frame| window.terminal(&[], frame, &mut selection, |_, _| {})).unwrap();
    let frame = crate::tui::buffer_text(term.backend().buffer(), false);
    assert!(frame.contains(&count) && frame.contains(API_TOO_LONG) && !frame.contains("Save API key"));
    let (x, row) = frame.lines().enumerate().find_map(|(y, line)| line.find(API_MASK).map(|x| (line[..x].chars().count() as u16, y as u16))).unwrap();
    use crossterm::event::{MouseButton::Left, MouseEvent, MouseEventKind};
    for (kind, column) in [(MouseEventKind::Down(Left), x), (MouseEventKind::Drag(Left), x + 7), (MouseEventKind::Up(Left), x + 7)] {
        selection.mouse(MouseEvent { kind, column, row, modifiers: crossterm::event::KeyModifiers::NONE });
    }
    assert_eq!(selection.text().as_deref(), Some(API_MASK));
    let reversed =
        |term: &ratatui::Terminal<ratatui::backend::TestBackend>| term.backend().buffer()[(x, row)].modifier.contains(ratatui::style::Modifier::REVERSED);
    assert!(reversed(&term));
    term.draw(|frame| window.terminal(&[], frame, &mut selection, |_, _| {})).unwrap();
    assert!(!reversed(&term), "the selection does not show in the field");

    window.key(KeyEvent::from(KeyCode::Backspace));
    assert!(window.can_save_key());
    window.paste("x".repeat(MAX_ADDRESS + 1));
    assert_eq!(window.failure.as_ref().map(ErrorText::as_str), Some(API_TOO_LONG));
    assert!(window.shown().is_none() && !window.can_save_key());
    window.key(KeyEvent::from(KeyCode::Char('x')));
    assert!(window.can_save_key());
}

#[test]
fn an_expired_plan_window_or_departing_waiter_does_not_expose_api_input() {
    let (mut app, _) = waiting();
    app.input.set("keep the draft".into());
    let window = &mut app.sign_in.as_mut().unwrap().window;
    window.opens_here = true;
    window.act(Action::ApiKey);
    window.expire();
    app.poll_sign_in();
    app.remove_sign_in_waiter(0);
    app.remove_sign_in_waiter(1);
    app.key(KeyEvent::from(KeyCode::Char('$')));
    assert_eq!(app.sign_in.as_ref().unwrap().window.input, "$");
    app.key(KeyEvent::from(KeyCode::Backspace));
    app.handle(Ev::Paste("sk-test-do-not-send".into()));
    app.key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE));
    // a secret has no history: undo takes nothing back
    app.handle(Ev::Key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL)));
    assert_eq!(app.sign_in.as_ref().unwrap().window.input, "sk-test-do-not-send1");
    assert_eq!(app.input.text(), "keep the draft");
    assert!(app.entries.iter().all(|entry| !entry.text.contains("sk-test-do-not-send")));
}

/// Windows has no bracketed paste: a pasted return address comes as one
/// key a character, symbols with Shift and AltGr ones with Ctrl+Alt. Enter
/// sends it whole, byte for byte.
#[test]
fn a_return_address_pasted_as_keys_arrives_whole() {
    let (mut app, _replies) = waiting();
    let (_, send, returned) = attach(&mut app);
    send.send(Event::Address("http://127.0.0.1:55444/authorize?state=s".into(), 1455)).unwrap();
    app.poll_sign_in();
    let code: String = "ac_Zq9-x.Y~k%2B".repeat(300);
    let address = format!("http://localhost:1455/auth/callback?code={code}&scope=openid+profile+email+offline_access&state=Ab-_9");
    assert!(address.len() > 4000 && address.len() < MAX_ADDRESS);
    for c in address.chars() {
        let m = match c {
            '~' => KeyModifiers::CONTROL | KeyModifiers::ALT,
            c if c.is_ascii_uppercase() || "?&=:%+_/".contains(c) => KeyModifiers::SHIFT,
            _ => KeyModifiers::NONE,
        };
        app.key(KeyEvent::new(KeyCode::Char(c), m));
    }
    assert_eq!(app.sign_in.as_ref().unwrap().window.input, address);
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(returned.try_recv().unwrap(), address);
}

#[test]
fn terminal_signin_wraps_actions_without_losing_their_clicks() {
    for (scene, extra) in [
        ("browser-wait", (Action::OtherComputer, "R  The browser is on another computer")),
        ("return-address", (Action::Submit, "Enter  Submit return address")),
    ] {
        let mut window = Window::new(Provider::Codex, false);
        fixture(&mut window, scene);
        for (w, h) in [(100, 30), (80, 24)] {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
            let mut hits = Vec::new();
            term.draw(|f| window.terminal(&[], f, &mut Default::default(), |rect, action| hits.push((rect, action)))).unwrap();
            let buf = term.backend().buffer();
            let text = crate::tui::buffer_text(buf, false);
            assert_eq!(hits.len(), 4, "{scene} at {w}×{h}: {text}");
            for (action, label) in
                [(Action::Open, "Ctrl+O  Open sign-in page"), (Action::Copy, "Ctrl+C  Copy sign-in link"), extra, (Action::Cancel, "Esc  Cancel")]
            {
                let (rect, _) = hits.iter().find(|(_, hit)| *hit == action).unwrap_or_else(|| panic!("{label} at {w}×{h}: {text}"));
                let drawn: String = (rect.x..rect.right()).map(|x| buf[(x, rect.y)].symbol()).collect();
                assert_eq!(drawn, label, "{scene} at {w}×{h}: {text}");
            }
            let edge = text.lines().position(|row| row.contains('└') && row.contains("Esc  Cancel")).expect(&text);
            let note = text.lines().position(|row| row.contains("This sign-in attempt ends in")).expect(&text);
            let wrapped = hits.iter().map(|(rect, _)| usize::from(rect.y)).filter(|&y| y < edge);
            assert_eq!(wrapped.clone().min(), Some(note + 1), "{scene} at {w}×{h}: {text}");
            assert_eq!(wrapped.max(), Some(edge - 1), "{scene} at {w}×{h}: {text}");
        }
    }
}

#[test]
fn first_member_signin_keeps_the_choices_and_form_near_the_center() {
    for width in [40, 200] {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 30)).unwrap();
        let mut window = Window::first_member(Provider::Codex, false);
        for api_key in [false, true] {
            window.api_key = api_key;
            let mut cancel = None;
            term.draw(|f| {
                window.terminal(&[], f, &mut Default::default(), |rect, action| {
                    if matches!(action, Action::Cancel) {
                        cancel = Some(rect);
                    }
                })
            })
            .unwrap();
            let rect = cancel.unwrap();
            assert_eq!(rect.width, "Esc  Back".len() as u16);
            assert!(rect.x >= (width.saturating_sub(68) / 2) && rect.right() < width);
            let frame = crate::tui::buffer_text(term.backend().buffer(), false);
            let buffer = term.backend().buffer();
            let brand = (0..30).find(|&y| buffer[((width - (width - 4).min(68)) / 2, y)].symbol() == "c");
            assert!(brand.is_some() && !frame.contains(['┌', '┐', '└', '┘']), "{width}: {frame}");
            let label = if api_key { "Enter or paste an API key" } else { "Enter  Sign in with ChatGPT" };
            assert!(frame.contains(label), "{width}: {frame}");
            if api_key {
                let field_width = term.backend().buffer().content.iter().filter(|cell| cell.modifier.contains(ratatui::style::Modifier::REVERSED)).count();
                assert_eq!(field_width, usize::from((width - 4).min(68)), "{width}: {frame}");
            }
        }
    }
}

/// The red line comes only when Open found no browser.
#[test]
fn an_opened_browser_shows_no_unopened_line() {
    let (mut app, _replies) = waiting();
    let (_, send, _) = attach(&mut app);
    send.send(Event::Address("http://127.0.0.1:55444/authorize?state=s".into(), 1455)).unwrap();
    app.poll_sign_in();
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    for opened in [true, false] {
        let window = &mut app.sign_in.as_mut().unwrap().window;
        let (done, opening) = mpsc::channel();
        window.opening = Some(opening);
        done.send(opened).unwrap();
        assert!(window.poll().is_none());
        term.draw(|f| app.draw(f)).unwrap();
        let frame = crate::tui::buffer_text(term.backend().buffer(), false);
        assert_eq!(frame.contains("did not open on this computer"), !opened, "{frame}");
    }
}

/// Only a page asks: Open, by its key too, starts nothing on this machine.
#[test]
fn a_page_s_window_starts_no_opener() {
    let mut app = App::offline(&["ann"]);
    for unattended in [true, false] {
        app.unattended = unattended;
        app.submit("/login openai");
        let (_, send, _) = attach(&mut app);
        send.send(Event::Address("http://127.0.0.1:55444/authorize?state=s".into(), 1455)).unwrap();
        app.poll_sign_in();
        app.key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
        let window = &app.sign_in.as_ref().unwrap().window;
        assert_eq!(window.opening.is_none(), unattended);
        assert_eq!(window.return_field(), unattended, "the page takes the address back at once");
        assert_eq!(window.before(&[])[1].starts_with("Your browser opens"), !unattended);
        app.key(KeyEvent::from(KeyCode::Esc));
        assert!(app.sign_in.is_none());
    }
}

/// While Desktop listens the window says that the browser comes back, and the
/// paste stays. A new attempt starts with today's text.
#[test]
fn the_window_says_that_the_browser_returns_only_while_desktop_listens() {
    let mut app = App::offline(&["ann"]);
    app.unattended = true;
    app.submit("/login openai");
    let (_, send, returned) = attach(&mut app);
    send.send(Event::Address("http://127.0.0.1:55444/authorize?state=s".into(), 1455)).unwrap();
    for listens in [false, true, false, true] {
        send.send(Event::DesktopListens(listens)).unwrap();
        app.poll_sign_in();
        let page = app.sign_in.as_ref().unwrap().window.tern(&[], |_| (), true).to_json().to_string();
        assert_eq!(page.contains("returns to Collab by itself"), listens, "{page}");
        assert_eq!(page.contains("goes to 127.0.0.1:1455"), !listens, "{page}");
        assert_eq!(page.contains("ssh -L 1455"), !listens, "{page}");
        assert!(page.contains("Paste return address") && page.contains("ends in 10 min"), "{page}");
    }
    app.sign_in.as_mut().unwrap().window.paste("http://127.0.0.1:1455/auth/callback?code=c&state=s".into());
    app.key(KeyEvent::from(KeyCode::Enter));
    assert!(returned.try_recv().is_ok(), "the paste still works");
}

/// With every line the address step can show, its two ways out and the
/// time left still fit in 80 by 24, in both front ends.
#[test]
fn the_tunnel_and_the_time_left_fit_in_80_by_24() {
    let (mut app, _replies) = waiting();
    let (_, send, _) = attach(&mut app);
    send.send(Event::Address("http://127.0.0.1:55444/authorize?state=s".into(), 1455)).unwrap();
    app.poll_sign_in();
    let window = &mut app.sign_in.as_mut().unwrap().window;
    window.unopened = true;
    window.input = "https://example.com/some/other/page?with=a&long=query".into();
    window.invalid = Some(BadAddress::Other("https://example.com/some/other/page?…".into()));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let frame = crate::tui::buffer_text(term.backend().buffer(), false);
    assert!(frame.contains("did not open") && frame.contains("ssh -L 1455:127.0.0.1:1455") && frame.contains("ends in 10 min"), "{frame}");
    let view = serde_json::to_string(&app.sign_in.as_ref().unwrap().window.tern(&[], |_| (), true).to_json()).unwrap();
    assert!(view.contains("This is expected") && view.contains("ssh -L 1455:127.0.0.1:1455"), "{view}");
}

#[test]
fn a_sign_in_refusal_shows_whole_with_what_to_do_in_80_by_24() {
    let (mut app, _replies) = waiting();
    let (_, send, _) = attach(&mut app);
    use crate::harness::notice::{Action, Detail, Notice};
    let error: ErrorText = Notice::new(
        "The sign-in code was not accepted",
        "Start a new sign-in and use the return address from that attempt.",
        Detail { stage: "sign-in", status: Some(400), code: Some("invalid_grant") },
        Some(Action::SignInAgain),
    )
    .into();
    send.send(Event::End(Err(error.clone()))).unwrap();
    app.poll_sign_in();
    let window = &mut app.sign_in.as_mut().unwrap().window;
    let view = serde_json::to_string(&window.tern(&[], |_| (), true).to_json()).unwrap();
    let notice = error.notice().unwrap();
    assert!(view.contains(notice.title) && view.contains(notice.next) && view.contains(&notice.detail.to_string()));
    assert!(view.contains("Sign in again") && view.contains("collab.setup.notice"));
    assert!(window.act(super::Action::Copy).is_none(), "a failed attempt no longer has a link to copy");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let frame = crate::tui::buffer_text(term.backend().buffer(), false);
    assert!(frame.contains("Use an API key") && frame.contains("Start a new sign-in") && frame.contains("invalid_grant"), "{frame}");
    assert!(frame.contains("Enter  Sign in again") && frame.contains("Esc  Cancel"), "{frame}");
}

#[test]
fn one_window_masks_paste_and_only_a_success_wakes_both_members() {
    let (mut app, replies) = waiting();
    app.input.set("keep the draft".into());
    let (_, send, returned) = attach(&mut app);
    let link = "http://127.0.0.1:55444/authorize?state=LINKSTATE";
    send.send(Event::Address(link.into(), 1455)).unwrap();
    app.poll_sign_in();
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    let tern = |app: &App| serde_json::to_string(&app.sign_in.as_ref().unwrap().window.tern(&[], |_| (), false).to_json()).unwrap();
    // the link's state is the attempt's: neither front end shows it,
    // Copy gives it
    term.draw(|f| app.draw(f)).unwrap();
    let frame = crate::tui::buffer_text(term.backend().buffer(), false);
    assert!(!frame.contains("LINKSTATE"), "{frame}");
    // Tern gets it only as Open's link, which Tern opens on its own
    // machine: no event comes to collab, no browser starts here
    let tree = app.sign_in.as_ref().unwrap().window.tern(&[], |_| (), false).to_json();
    fn open_button(node: &serde_json::Value) -> Option<&serde_json::Value> {
        if node["p"]["href"].is_string() {
            return node.get("p");
        }
        node["c"].as_array()?.iter().find_map(open_button)
    }
    let button = open_button(&tree).unwrap();
    assert_eq!((&button["key"], &button["href"], &button["actions"]), (&"open".into(), &link.into(), &serde_json::json!({"click": "open"})));
    assert_eq!(tern(&app).matches("LINKSTATE").count(), 1);
    // the terminal opens it here, and says so when no browser opened
    let window = &mut app.sign_in.as_mut().unwrap().window;
    let (done, opening) = mpsc::channel();
    window.opening = Some(opening);
    done.send(false).unwrap();
    assert!(window.poll().is_none() && window.unopened);
    term.draw(|f| app.draw(f)).unwrap();
    assert!(crate::tui::buffer_text(term.backend().buffer(), false).contains("did not open on this computer"));
    assert!(!frame.contains("Enter  Submit"), "{frame}");
    assert_eq!(app.sign_in.as_mut().unwrap().window.act(Action::Copy), Some(link));
    let return_address = "http://127.0.0.1:1455/auth/callback?state=test&code=HIDDEN";
    app.handle(Ev::Paste(return_address.into()));
    term.draw(|f| app.draw(f)).unwrap();
    let frame = crate::tui::buffer_text(term.backend().buffer(), false);
    assert!(frame.contains("••••••••") && frame.contains("waits for the user") && !frame.contains("HIDDEN"), "{frame}");
    // its start shows, and its length; not its state
    let count = format!("{} characters", return_address.len());
    assert!(frame.contains("http://127.0.0.1:1455/auth/callback?••••••••") && frame.contains(&count) && !frame.contains("state=test"), "{frame}");
    assert!(!tern(&app).contains("HIDDEN") && !tern(&app).contains("state=test"));
    // the terminal says which key sends it
    assert!(frame.contains("Enter  Submit return address"), "{frame}");
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(returned.try_recv().unwrap(), return_address);
    send.send(Event::Invalid(BadAddress::Attempt)).unwrap();
    app.poll_sign_in();
    assert_eq!(app.sign_in.as_ref().unwrap().window.invalid, Some(BadAddress::Attempt));
    term.draw(|f| app.draw(f)).unwrap();
    let frame = crate::tui::buffer_text(term.backend().buffer(), false);
    assert!(frame.contains("does not match this attempt"), "{frame}");
    send.send(Event::End(Err("the sign-in's code was refused".into()))).unwrap();
    app.poll_sign_in();
    assert!(app.sign_in.as_ref().unwrap().window.failure.is_some());
    assert!(replies.iter().all(|rx| rx.try_recv() == Err(mpsc::TryRecvError::Empty)));
    let (_, send, _) = attach(&mut app);
    send.send(Event::End(Ok("Signed in.".into()))).unwrap();
    app.poll_sign_in();
    assert!(app.sign_in.is_none());
    for rx in replies {
        assert_eq!(rx.try_recv(), Ok(()));
        assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    }
    app.handle(Ev::Paste("<https://localhost:1455/auth/callback/?state=test&code=HIDDEN>".into()));
    assert_eq!(app.input.text(), "keep the draft");
    assert!(app.sign_in.is_none());
    assert!(app.sent.is_empty() && app.pasted.is_empty());
    assert!(app.entries.iter().any(|e| e.text == crate::harness::sign_in::CLOSED_ADDRESS));
    assert!(!app.entries.iter().any(|e| e.text.contains("HIDDEN") || e.detail.contains("HIDDEN")));
}

#[test]
fn a_late_multiline_return_address_does_not_reach_the_composer_or_history() {
    let paste = "\x1b[200~<https://localhost:1455/auth/callback/?code=HIDDEN\n&state=HIDDEN>\x1b[201~";
    for tern in [false, true] {
        let mut app = App::offline(&["ann"]);
        app.tern = tern;
        app.input.set("keep the draft".into());
        if tern {
            app.on_msg(super::super::tsp::Msg::Edit(0, 0, paste.into(), 0, 14));
            app.on_msg(super::super::tsp::Msg::Send(paste.into()));
        }
        app.handle(Ev::Paste(paste.into()));
        app.submit(paste);
        assert_eq!(app.input.text(), "keep the draft");
        assert!(app.sent.is_empty() && app.pasted.is_empty() && app.sign_in.is_none());
        assert!(app.entries.iter().any(|e| e.text == crate::harness::sign_in::CLOSED_ADDRESS));
        assert!(app.entries.iter().all(|e| !e.text.contains("HIDDEN") && !e.detail.contains("HIDDEN")));
    }
}

#[test]
fn frame_changes_on_worker_progress_input_and_timer() {
    let mut window = Window::first_member(Provider::Codex, false);
    let (send, events) = mpsc::channel();
    let (paste, _receive) = mpsc::channel();
    window.worker = Some(Worker { paste, events, stop: Arc::new(AtomicBool::new(false)), threads: Vec::new() });
    let before = window.frame_key();
    send.send(Event::Address("http://127.0.0.1:1/authorize".into(), 1455)).unwrap();
    assert!(window.poll().is_none());
    assert_ne!(window.frame_key(), before);

    window.end = Instant::now() + Duration::from_secs(125);
    let address = window.frame_key();
    window.act(Action::OtherComputer);
    assert_ne!(window.frame_key(), address);
    let other_computer = window.frame_key();
    window.paste("not an address".into());
    assert_ne!(window.frame_key(), other_computer);
    let pasted = window.frame_key();
    window.end -= Duration::from_secs(60);
    assert_eq!(window.frame_key(), (pasted.0, Some(2)));
    let timer = window.frame_key();
    send.send(Event::Invalid(BadAddress::Other("14 characters".into()))).unwrap();
    assert!(window.poll().is_none());
    assert_ne!(window.frame_key(), timer);
}

#[test]
fn only_a_return_address_s_start_shows_and_a_paste_in_parts_is_whole() {
    // A code alone, a user name or another host shows as • only
    let mut w = Window::new(Provider::Codex, false);
    w.address = Some(("http://127.0.0.1:1/authorize".into(), 1455));
    let shown = |w: &mut Window, text: &str| {
        w.input.clear();
        w.paste(text.into());
        w.shown().unwrap()
    };
    let start = "http://127.0.0.1:1455/auth/callback?••••••••";
    let callback = "localhost:1455/auth/callback?code=SECRET&state=S";
    for text in [callback.into(), format!("'{callback}'"), format!("\r\n<{callback}>\r\n"), format!("\x1b[200~\"{callback}\"\x1b[201~")] {
        assert_eq!(shown(&mut w, &text), (start.into(), "48 characters".into()));
    }
    for other in ["SECRET-CODE", "http://user:SECRET@127.0.0.1:1455/auth/callback?code=x", "http://example.test/auth/callback?code=SECRET", "SECRET?code=x"] {
        let (said, count) = shown(&mut w, other);
        assert_eq!(said, "••••••••", "{other}");
        assert_eq!(count, format!("{} characters", other.chars().count()));
    }
    // a paste in parts is added up, not the last part alone
    w.input.clear();
    for part in ["http://127.0.0.1:1455/auth/", "callback?code=c&state=s"] {
        w.paste(part.into());
    }
    assert_eq!(w.input, "http://127.0.0.1:1455/auth/callback?code=c&state=s");
    let address = "https://localhost:1455/auth/callback/?code=C2&state=S2";
    w.input = "x".into();
    w.paste(address.into());
    assert_eq!(w.input, address);
    w.paste(address.into());
    assert_eq!(w.input, address);
}

#[test]
fn the_first_screen_says_who_waits_why_and_what_comes() {
    let mut w = Window::new(Provider::Codex, false);
    assert_eq!(
        w.before(&["oak2"]),
        ["@oak2 is waiting: the ChatGPT sign-in is missing.", "Your browser opens. After you sign in, collab continues the waiting message."]
    );
    assert_eq!(w.before(&["ann", "bob", "cy"])[0], "@ann, @bob and @cy are waiting: the ChatGPT sign-in is missing.");
    assert!(w.before(&["ann", "bob"])[1].ends_with("the waiting messages."));
    w.need = Need::Ended;
    assert_eq!(w.before(&["ann"])[0], "@ann is waiting: the ChatGPT sign-in can no longer be used.");
    let [first, second, tunnel, left] = w.steps(1455);
    assert!(first.starts_with("1. Sign in in the browser.") && second.contains("127.0.0.1:1455") && left == "This sign-in attempt ends in 10 min.", "{left}");
    // a browser elsewhere is not an error: both ways out are given
    assert!(second.contains("This is expected") && second.contains("paste it here"), "{second}");
    assert_eq!(tunnel, "ssh -L 1455:127.0.0.1:1455 HOST");
    // in Tern the browser does not open by itself: the person opens it
    w.opens_here = false;
    assert_eq!(w.before(&["ann"])[1], "To use an API key, close this window and enter /logout openai --chatgpt.");
    assert_eq!(w.steps(1455)[0], "1. Open the sign-in page or copy its link, then sign in in the browser.");
    let terminal = Window::first_member(Provider::Codex, false);
    let tern = Window::first_member(Provider::Codex, true);
    assert_eq!(tern.before(&[])[1], "Then open the ChatGPT sign-in page.");
    assert_eq!(terminal.before(&[])[1], "Your browser opens the ChatGPT sign-in page.");
}

#[test]
fn the_api_key_page_speaks_of_the_key_and_a_refused_one_has_its_own_title() {
    for mut w in [Window::first_member(Provider::Codex, true), Window::new(Provider::Codex, true)] {
        assert!(w.act(Action::ApiKey).is_none());
        assert_eq!(w.before(&[])[0], "OpenAI members can use this key.");
        assert_eq!(w.before(&["ann"])[0].starts_with("@ann is waiting"), !w.first_member);
    }
    let mut w = Window::new(Provider::Codex, false);
    w.failure = Some("The sign-in worker stopped.".into());
    assert_eq!(w.failure_title(), NOT_FINISHED);
    w.failure = Some(API_RECORDING.into());
    assert_eq!(w.failure_title(), "You cannot enter an API key here");
}

/// The window says why it opened, from where it
/// opened: /login is the user's ask, whatever is kept; a member's
/// request brings its own reason.
#[test]
fn the_window_says_why_it_opened() {
    let mut app = App::offline(&["ann"]);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    let mut frame = |app: &App| {
        term.draw(|f| app.draw(f)).unwrap();
        crate::tui::buffer_text(term.backend().buffer(), false)
    };
    app.submit("/login openai");
    let shown = frame(&app);
    assert!(shown.contains("Sign in to ChatGPT.") && !shown.contains("expired") && !shown.contains("missing"), "{shown}");
    let (reply, _rx) = mpsc::channel();
    app.agent_event(0, AgentEvent::LoginNeeded(Provider::Codex, Need::Ended, reply));
    let shown = frame(&app);
    assert!(shown.contains("@ann is waiting: the ChatGPT sign-in can no longer be used."), "{shown}");
    app.key(KeyEvent::from(KeyCode::Esc));
    let (reply, _rx) = mpsc::channel();
    app.agent_event(0, AgentEvent::LoginNeeded(Provider::Codex, Need::Missing, reply));
    let shown = frame(&app);
    assert!(shown.contains("@ann is waiting: the ChatGPT sign-in is missing."), "{shown}");
}

#[test]
fn stopping_one_member_keeps_the_other_waiting_for_the_same_sign_in() {
    for tern in [false, true] {
        let (mut app, [ann, bob]) = waiting();
        let (stop, send, _) = attach(&mut app);
        if tern {
            app.on_msg(Msg::Stop("ann".into()));
        } else {
            app.submit("/stop @ann");
        }
        assert_eq!(ann.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        assert_eq!(bob.try_recv(), Err(mpsc::TryRecvError::Empty));
        assert!(!stop.load(Ordering::Acquire));
        send.send(Event::End(Ok("Signed in.".into()))).unwrap();
        app.poll_sign_in();
        assert!(app.sign_in.is_none());
        assert_eq!(bob.try_recv(), Ok(()));
        assert_eq!(bob.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    }
}

#[test]
fn stopping_the_last_waiter_closes_the_sign_in() {
    let (mut app, [ann, bob]) = waiting();
    let (stop, _, _) = attach(&mut app);
    app.submit("/stop @ann @bob");
    assert!(app.sign_in.is_none());
    assert!(stop.load(Ordering::Acquire));
    for reply in [ann, bob] {
        assert_eq!(reply.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    }
}

#[test]
fn a_canceled_or_failed_sign_in_names_login_openai_and_no_shell_command() {
    let last = |app: &App| app.entries.last().unwrap().text.clone();
    let (mut app, _replies) = waiting();
    app.key(KeyEvent::from(KeyCode::Esc));
    assert_eq!(last(&app), "Sign-in canceled. To sign in later, use /login openai.");
    // the old name opens no window: it says the names there are
    app.submit("/login codex");
    assert!(app.sign_in.is_none());
    assert_eq!(last(&app), "Sign-in help: /login antigravity, /login claude, /login openai, or /login others.");
    app.submit("/logout codex");
    assert_eq!(last(&app), "Use /logout openai to choose which credential to remove.");
    app.submit("/login openai");
    app.sign_in.as_mut().unwrap().window.expire();
    app.poll_sign_in();
    assert!(app.sign_in.is_none());
    assert_eq!(last(&app), "Sign-in timed out. To try again, use /login openai.");
}

#[test]
fn cancel_stop_restart_and_shutdown_drop_sign_in_replies() {
    let (mut app, replies) = waiting();
    app.key(KeyEvent::from(KeyCode::Esc));
    let assert_closed = |replies: [mpsc::Receiver<()>; 2]| {
        for rx in replies {
            assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        }
    };
    assert_closed(replies);
    for how in 0..4 {
        let (mut app, replies) = waiting();
        let (stop, send, _) = attach(&mut app);
        send.send(Event::End(Ok("Too late".into()))).unwrap();
        match how {
            0 => app.key(KeyEvent::from(KeyCode::Esc)),
            1 => {
                app.on_msg(Msg::StopAll);
            }
            2 => app.handle(Ev::Built(Ok(()))),
            _ => drop(app),
        }
        assert!(stop.load(Ordering::Acquire));
        assert_closed(replies);
    }
}
