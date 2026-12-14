use super::*;

#[test]
fn brand_text_and_controls_size_the_same_centered_block_independently() {
    let short = "Session ready";
    let long = "The browser goes back to the sign-in page. Copy the address from the browser and paste it here.";
    for width in [26u16, 100] {
        for keys in ["[A] Open", "[A]     [B]     [C]"] {
            for text in [short, long] {
                let area = Rect::new(0, 0, width, 30);
                let mut buf = Buffer::empty(area);
                branded(vec![Line::from("Collab").centered(), Line::from(text), Line::from(keys).centered()]).render(area, &mut buf);
                let rows = buf.content.chunks(usize::from(width)).map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>()).collect::<Vec<_>>();
                let first = rows.iter().position(|row| row.trim_start().starts_with(text.split_once(' ').unwrap().0)).unwrap();
                let keys_row = rows.iter().position(|row| row.trim() == keys).unwrap();
                let body = &rows[first..keys_row];
                let text_width = text.len().min(usize::from(BRAND_TEXT_WIDTH.min(width - 4)));
                let left = (usize::from(width) - text_width.max(keys.len())) / 2;
                assert_eq!(body.iter().map(|row| row.trim()).collect::<Vec<_>>().join(" "), text);
                assert_eq!(body.len() == 1, text == short);
                assert!(body.iter().all(|row| row.len() - row.trim_start().len() == left && row.trim().len() <= text_width), "{body:?}");
                let keys_left = rows[keys_row].find(keys).unwrap();
                assert!((keys_left * 2 + keys.len()).abs_diff(usize::from(width)) <= 1);
            }
        }
    }
}

#[test]
fn setup_fits_the_brand_status_and_keys_in_an_80_by_24_terminal() {
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    for (agy, claude, installed, openai, ready) in [
        (AgyStatus::Missing, ClaudeStatus::Missing, "Claude Code: Not installed", Access::Missing, "Sign in with ChatGPT"),
        (AgyStatus::SignInRequired, ClaudeStatus::Missing, "Claude Code: Not installed", Access::Plan, "OpenAI: Ready, ChatGPT plan"),
        (AgyStatus::Ready, ClaudeStatus::Ready, "Claude Code: Ready", Access::Plan, "OpenAI: Ready, ChatGPT plan"),
    ] {
        let routes = [Route::Antigravity(agy), Route::Claude(claude), Route::Provider(Provider::Codex, openai), Route::Compatible(CompatibleAccess::Missing)];
        let frame = terminal
            .draw(|f| {
                f.render_widget(terminal_body(&routes, false, &Step::Routes, f.area()), f.area());
            })
            .unwrap();
        let rows: Vec<String> = frame.buffer.content.as_chunks::<80>().0.iter().map(|row| row.iter().map(|cell| cell.symbol()).collect()).collect();
        let version = concat!("v", env!("CARGO_PKG_VERSION"));
        let v = rows.iter().position(|row| row.trim() == version).unwrap();
        let keys = rows.iter().position(|row| row.contains("(R) Recheck    Esc  Exit")).unwrap();
        assert!(frame.buffer.content[..80 * v].iter().any(|cell| matches!(cell.fg, Color::Rgb(..))), "{rows:#?}");
        assert!(rows[v + 1..keys].iter().any(|row| row.contains(installed)));
        assert!(rows[v + 1..keys].iter().any(|row| row.contains(ready)));
        // All routes alike and in alphabetical order, none picked for the user.
        let named = |name: &str| rows.iter().position(|row| row.contains(&format!("{name}: "))).unwrap();
        assert!(named("Antigravity") < named("Claude Code"));
        assert!(named("Claude Code") < named("OpenAI"));
        assert!(named("OpenAI") < named("OpenAI Compatible"));
        assert_eq!(rows.iter().any(|row| row.contains("(A) Start with Antigravity")), agy == AgyStatus::Ready, "{rows:#?}");
        assert!(rows[v + 1..=keys].iter().any(|row| row.contains("(O) Start with OpenAI")));
        assert!(rows[v + 1..=keys].iter().any(|row| row.contains("(P) Start with OpenAI Compatible")));
        assert_eq!(rows.iter().any(|row| row.contains("(C) Start with Claude Code")), claude == ClaudeStatus::Ready, "{rows:#?}");
        assert!(rows[keys + 1..].iter().all(|r| Span::raw(r.trim()).width() <= usize::from(BRAND_TEXT_WIDTH)), "{rows:#?}");
        // no route is the default: only Recheck, what Enter does, stands out
        let cyan: String = frame.buffer.content.iter().filter(|cell| cell.fg == Color::Cyan).map(|cell| cell.symbol()).collect();
        assert_eq!(cyan, "(R) Recheck");
        assert_eq!(rows[v].find(version), Some((80 - version.len()) / 2));
        let first = rows.iter().position(|row| !row.trim().is_empty()).unwrap();
        let last = rows.iter().rposition(|row| !row.trim().is_empty()).unwrap();
        assert_eq!(rows[keys + 1..=last].iter().map(|row| row.trim()).collect::<Vec<_>>().join(" "), START_NOTE, "{rows:#?}");
        assert!(first.abs_diff(23 - last) <= 1, "{rows:#?}");
    }
}

#[test]
fn each_key_drawn_on_a_tern_button_does_what_the_button_does() {
    let routes = [
        Route::Antigravity(AgyStatus::Ready),
        Route::Claude(ClaudeStatus::Ready),
        Route::Provider(Provider::Codex, Access::Plan),
        Route::Compatible(CompatibleAccess::Ready(2)),
    ];
    let catalog = Catalog::Provider(Provider::Codex);
    let error = || Step::Error(Retry::Models(catalog), "HTTP 403".into());
    let mut pairs: Vec<(Step, event::KeyEvent, Action)> = routes.iter().filter_map(Route::start).map(|(k, _, a)| (Step::Routes, letter(k), a)).collect();
    assert_eq!(pairs.len(), 4);
    pairs.extend([
        (Step::Routes, letter('R'), Action::Recheck),
        (Step::Routes, ESC, Action::Back),
        (error(), letter('R'), Action::Retry),
        (error(), ESC, Action::Back),
    ]);
    for (mut step, key, action) in pairs {
        assert_eq!(format!("{:?}", key_action(&mut step, key, |_| {})), format!("{:?}", Some(action)), "{key:?}");
    }
}

#[test]
fn a_starts_antigravity_c_claude_code_o_openai_and_enter_rechecks() {
    let key = |c| event::KeyEvent::new(c, KeyModifiers::NONE);
    let mut step = Step::Routes;
    for code in [KeyCode::Char('a'), KeyCode::Char('A')] {
        assert!(matches!(key_action(&mut step, key(code), |_| {}), Some(Action::Antigravity)));
    }
    for code in [KeyCode::Char('c'), KeyCode::Char('C')] {
        assert!(matches!(key_action(&mut step, key(code), |_| {}), Some(Action::Claude)));
    }
    for code in [KeyCode::Char('o'), KeyCode::Char('O')] {
        assert!(matches!(key_action(&mut step, key(code), |_| {}), Some(Action::Provider(Provider::Codex))));
    }
    for code in [KeyCode::Char('p'), KeyCode::Char('P')] {
        assert!(matches!(key_action(&mut step, key(code), |_| {}), Some(Action::Compatible)));
    }
    for code in [KeyCode::Enter, KeyCode::Char('r'), KeyCode::Char('R')] {
        assert!(matches!(key_action(&mut step, key(code), |_| {}), Some(Action::Recheck)));
    }
}

#[test]
fn timed_out_sign_in_retries_sign_in_not_models() {
    let provider = Provider::Codex;
    let mut window = signin::Window::first_member(provider);
    window.expire();
    let mut step = Step::SignIn(window);
    let mut frame = SignInFrame::default();
    // Only a successful poll returns a provider to the model loader.
    assert_eq!(frame.poll(&mut step), (true, None));
    let Step::Error(retry, message) = &step else { panic!("expected sign-in timeout") };
    assert_eq!(message, "Sign-in timed out.");
    step = retry.start();
    assert!(matches!(step, Step::SignIn(_)));
    assert_eq!(frame.poll(&mut step), (true, None));
}

#[test]
fn idle_sign_in_does_not_request_another_frame() {
    let mut step = Step::SignIn(signin::Window::first_member(Provider::Codex));
    let mut frame = SignInFrame::default();
    assert_eq!(frame.poll(&mut step), (true, None));
    for _ in 0..200 {
        assert_eq!(frame.poll(&mut step), (false, None));
    }
    let Step::SignIn(window) = &mut step else { panic!("expected sign-in window") };
    window.expire();
    assert_eq!(frame.poll(&mut step), (true, None));
}

#[test]
fn antigravity_requires_external_sign_in_and_a_ready_launcher() {
    assert!(Route::Antigravity(AgyStatus::Missing).status().contains(AGY_INSTALL_URL));
    assert!(Route::Antigravity(AgyStatus::SignInRequired).status().contains("agy login"));
    for unavailable in [AgyStatus::Missing, AgyStatus::SignInRequired, AgyStatus::Unknown] {
        assert!(Route::Antigravity(unavailable).start().is_none());
    }
}

#[test]
fn setup_uses_the_plan_default_or_the_first_listed_model() {
    let provider = Provider::Codex;
    let listed = |slug: &str, priority| Model { slug: slug.into(), display_name: slug.into(), window: None, priority };
    let mut models = [listed("fixture-first", Some(9)), listed("fixture-default", Some(1))];
    assert!(matches!(plan_model(provider, &models), Some(Start::Model(model)) if model == "openai/fixture-default"));
    models[0].priority = None;
    assert!(matches!(plan_model(provider, &models), Some(Start::Model(model)) if model == "openai/fixture-first"));
    assert!(plan_model(provider, &[]).is_none());
}

#[test]
fn setup_selects_the_catalog_of_the_local_credential() {
    use crate::harness::openai::{api_key::TEST_ENV, models::HOME, oauth::sign_in_fake, oauth::sign_out_fake};
    let home = tempfile::tempdir().unwrap();
    HOME.set(Some(home.path().to_owned()));
    assert!(matches!(Provider::Codex.access(), Access::Missing), "the user's own key never reaches a test");
    let provider = Provider::Codex;
    std::fs::write(home.path().join("openai-api-key.json"), r#"{"key":"test-file-key","models":["gpt-6.2-sol","gpt-5.4-mini"]}"#).unwrap();
    let picker = provider.api_catalog().unwrap();
    assert_eq!(picker, ["gpt-5.4-mini", "gpt-6.2-sol"]);
    assert!(matches!(provider.access().start(provider), Break(Start::Model(m)) if m == provider.member_model(&picker[0])));
    TEST_ENV.set(Some("test-env-key".to_owned()));
    assert!(matches!(provider.access().start(provider), Continue(Step::Error(Retry::SignIn(_), _))));
    assert!(matches!(api_start(provider, Some(&[])), Continue(Step::Error(Retry::SignIn(_), _))));
    sign_in_fake(home.path());
    assert!(matches!(provider.access(), Access::Plan));
    sign_out_fake(home.path(), false);
    assert!(matches!(provider.access().start(provider), Continue(Step::SignIn(_))));
    TEST_ENV.set(None);
    HOME.set(None);
}

#[test]
fn setup_shows_openai_compatible_status_and_connects_first_member_without_idle_redraws() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    use crate::harness::openai::{compatible as compat_store, models::HOME};

    let home = tempfile::tempdir().unwrap();
    HOME.set(Some(home.path().to_owned()));

    assert_eq!(Route::Compatible(CompatibleAccess::Missing).status(), "Set an API URL and key");
    assert_eq!(Route::Compatible(CompatibleAccess::Ready(1)).status(), "Ready, 1 model listed");
    assert_eq!(Route::Compatible(CompatibleAccess::Ready(3)).status(), "Ready, 3 models listed");
    assert_eq!(Route::Compatible(CompatibleAccess::Unavailable).status(), "Saved settings cannot be used");

    let mut step = Step::Compatible(compatible::Window::first_member());
    let mut frame = CompatibleFrame::default();
    assert_eq!(frame.poll(&mut step), (true, None));
    for _ in 0..50 {
        assert_eq!(frame.poll(&mut step), (false, None));
    }

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let headers: Vec<_> = BufReader::new(&mut socket).lines().map(Result::unwrap).take_while(|l| !l.is_empty()).collect();
        assert_eq!(headers[0], "GET /v1/models HTTP/1.1");
        assert!(headers.iter().any(|h| h == "Authorization: Bearer local-setup-secret-key-99"));
        let body = r#"{"data":[{"id":"qwen/qwen3-coder:free","context_length":262144},{"id":"llama3.2:latest"}]}"#;
        write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    });

    let Step::Compatible(window) = &mut step else { panic!("expected compatible setup step") };
    window.paste(url);
    assert_eq!(window.key(event::KeyEvent::from(KeyCode::Enter)), None);
    window.paste("local-setup-secret-key-99".into());
    assert_eq!(window.key(event::KeyEvent::from(KeyCode::Enter)), Some(compatible::Action::Submit));
    assert!(window.act(compatible::Action::Submit).is_none());

    let deadline = Instant::now() + Duration::from_secs(3);
    let outcome = loop {
        let (_, done) = frame.poll(&mut step);
        if let Some(done) = done {
            break done;
        }
        assert!(Instant::now() < deadline, "timed out waiting for setup connect");
        std::thread::sleep(Duration::from_millis(10));
    };
    server.join().unwrap();
    assert!(matches!(outcome, compatible::Outcome::Connected(ref s) if s.model_count == 2));
    assert_eq!(compatible_first_model().as_deref(), Some("compatible/qwen/qwen3-coder:free"));
    assert!(home.path().join(compat_store::FILE).is_file());
    HOME.set(None);
}
