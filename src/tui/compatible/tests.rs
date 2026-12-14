use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

use super::*;
use crate::{
    harness::{
        self,
        openai::{api_key, compatible as compat_store, models, oauth},
    },
    runtime::agents::{self, AgentEvent},
    tui::{App, Ev, Panel, buffer_text, screen, startup::kept_agent, tsp::Msg},
};

struct HomeGuard(tempfile::TempDir);

impl HomeGuard {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        models::HOME.set(Some(dir.path().to_owned()));
        Self(dir)
    }

    fn path(&self) -> &std::path::Path {
        self.0.path()
    }
}

impl Drop for HomeGuard {
    fn drop(&mut self) {
        models::HOME.set(None);
    }
}

fn draw_term(app: &App, width: u16, height: u16) -> String {
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    buffer_text(term.backend().buffer(), false)
}

fn draw_tern(app: &App) -> String {
    let view = app.view();
    let json = serde_json::to_string(&serde_json::json!({
        "main": view.regions()[0].map(tern_sdk::Node::to_json),
        "dock": view.regions()[1].map(tern_sdk::Node::to_json),
        "layer": view.regions()[2].map(tern_sdk::Node::to_json),
    }))
    .unwrap();
    tern_sdk::reconcile::Doc::from_view(view).unwrap();
    json
}

fn wait_for(app: &mut App, mut done: impl FnMut(&App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !done(app) {
        app.poll_compatible();
        assert!(Instant::now() < deadline, "timed out waiting for compatible worker");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn compatible_setup_masks_key_connects_refreshes_replaces_removes_and_preserves_on_error_in_terminal_and_tern() {
    let home = HomeGuard::new();
    // Seed official OpenAI credentials in the same home to prove complete separation.
    let official_key = r#"{"key":"official-openai-secret-key-0001","models":["gpt-5.4"]}"#;
    let official_models = r#"[{"slug":"gpt-5.4","display_name":"GPT-5.4","window":1050000,"priority":1}]"#;
    std::fs::write(home.path().join(api_key::FILE), official_key).unwrap();
    std::fs::write(home.path().join(models::FILE), official_models).unwrap();

    let listener1 = TcpListener::bind("127.0.0.1:0").unwrap();
    let url1 = format!("http://{}/v1", listener1.local_addr().unwrap());
    let secret1 = "sk-compat-top-secret-key-9999";
    let bad_secret = "sk-compat-rejected-key-888888";
    let long_id = "deepseek-ai/DeepSeek-R1-Distill-Qwen-32B-FP8-Dynamic-Instruct:free";

    let (hold_tx, hold_rx) = mpsc::channel();
    let (entered_tx, entered_rx) = mpsc::channel();
    let server1 = std::thread::spawn(move || {
        // 1. Initial connect with bad_secret -> HTTP 401 echoing bad_secret.
        {
            let (mut s, _) = listener1.accept().unwrap();
            let headers: Vec<_> = BufReader::new(&mut s).lines().map(Result::unwrap).take_while(|l| !l.is_empty()).collect();
            assert_eq!(headers[0], "GET /v1/models HTTP/1.1");
            assert!(headers.iter().any(|h| h == &format!("Authorization: Bearer {bad_secret}")));
            let body = format!(r#"{{"error":{{"message":"invalid key {bad_secret}"}}}}"#);
            write!(s, "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                .unwrap();
        }
        // 2. Retry connect with secret1 -> 200 OK with 2 models.
        {
            let (mut s, _) = listener1.accept().unwrap();
            let headers: Vec<_> = BufReader::new(&mut s).lines().map(Result::unwrap).take_while(|l| !l.is_empty()).collect();
            assert!(headers.iter().any(|h| h == &format!("Authorization: Bearer {secret1}")));
            let body = r#"{"data":[{"id":"qwen/qwen3-coder:free","name":"Qwen3 Coder","context_length":262144},{"id":"meta-llama/llama-3.3-70b-instruct:free","max_model_len":131072}]}"#;
            write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        }
        // 3. First refresh -> HTTP 500 echoing secret1.
        {
            let (mut s, _) = listener1.accept().unwrap();
            let _headers: Vec<_> = BufReader::new(&mut s).lines().map(Result::unwrap).take_while(|l| !l.is_empty()).collect();
            let body = format!(r#"{{"error":{{"message":"upstream crash {secret1}"}}}}"#);
            write!(s, "HTTP/1.1 500 Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        }
        // 4. Second refresh -> hangs until test cancels with Action::Stop.
        {
            let (mut s, _) = listener1.accept().unwrap();
            let _headers: Vec<_> = BufReader::new(&mut s).lines().map(Result::unwrap).take_while(|l| !l.is_empty()).collect();
            let _ = entered_tx.send(());
            let _ = hold_rx.recv();
        }
        // 5. Third refresh -> 200 OK with 3 models (including a very long ID).
        {
            let (mut s, _) = listener1.accept().unwrap();
            let _headers: Vec<_> = BufReader::new(&mut s).lines().map(Result::unwrap).take_while(|l| !l.is_empty()).collect();
            let body = format!(
                r#"{{"data":[{{"id":"qwen/qwen3-coder:free","name":"Qwen3 Coder","context_length":262144}},{{"id":"meta-llama/llama-3.3-70b-instruct:free","max_model_len":131072}},{{"id":"{long_id}"}}]}}"#
            );
            write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        }
        // 6. Attempted connection replacement with HTTP 403 -> rejected, preserving working connection.
        {
            let (mut s, _) = listener1.accept().unwrap();
            let _headers: Vec<_> = BufReader::new(&mut s).lines().map(Result::unwrap).take_while(|l| !l.is_empty()).collect();
            let body = r#"{"error":"forbidden"}"#;
            write!(s, "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        }
    });

    let mut app = App::offline(&["alice"]);
    app.input.set("preserve draft".into());
    app.submit("/login");
    assert!(app.entries.last().unwrap().text.contains("/login compatible"));

    // Open OpenAI Compatible setup modal separately from official OpenAI.
    app.submit("/login compatible");
    assert!(app.compatible.is_some() && app.sign_in.is_none());
    let term_frame = draw_term(&app, 80, 24);
    let tern_frame = draw_tern(&app);
    assert!(term_frame.contains("OpenAI Compatible") && !term_frame.contains("Sign in · OpenAI"), "{term_frame}");
    assert!(tern_frame.contains(r#""head":"OpenAI Compatible""#) && !tern_frame.contains("Sign in with ChatGPT"), "{tern_frame}");

    // Enter URL, advance to key field, paste wrapped secret, and verify strict masking in both front ends.
    assert_eq!(app.compatible.as_ref().unwrap().active_field(), Field::Url);
    app.handle(Ev::Paste(url1.clone()));
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(app.compatible.as_ref().unwrap().active_field(), Field::Key);
    app.handle(Ev::Paste(format!("\x1b[200~\"{bad_secret}\"\x1b[201~")));

    let term_frame = draw_term(&app, 80, 24);
    let tern_frame = draw_tern(&app);
    let count = format!("{} characters", bad_secret.chars().count());
    assert!(term_frame.contains(COMPATIBLE_MASK) && term_frame.contains(&count), "{term_frame}");
    assert!(tern_frame.contains(COMPATIBLE_MASK) && tern_frame.contains(&count), "{tern_frame}");
    assert!(!term_frame.contains("sk-compat") && !tern_frame.contains("sk-compat"));

    // Submit rejected key (HTTP 401): dialog stays open, shows error without secret, URL stays for retry.
    app.key(KeyEvent::from(KeyCode::Enter));
    wait_for(&mut app, |a| a.compatible.as_ref().and_then(|w| w.failure.as_deref()).is_some());
    let term_frame = draw_term(&app, 80, 24);
    let tern_frame = draw_tern(&app);
    assert!(term_frame.contains("HTTP 401") && tern_frame.contains("HTTP 401"));
    assert!(!term_frame.contains(bad_secret) && !tern_frame.contains(bad_secret));
    assert!(app.compatible.as_ref().unwrap().shown_key().is_none(), "rejected secret must be cleared");

    // Retry with valid secret1 -> connects, saves, closes modal, preserves composer draft.
    app.handle(Ev::Paste(secret1.into()));
    let term_masked = draw_term(&app, 80, 24);
    let tern_masked = draw_tern(&app);
    assert!(!term_masked.contains(secret1) && !tern_masked.contains(secret1));
    app.on_msg(Msg::CompatibleAction(Action::Submit));
    wait_for(&mut app, |a| a.compatible.is_none());
    assert_eq!(app.input.text(), "preserve draft");
    assert!(app.entries.last().unwrap().text.contains("2 models listed"));
    assert!(app.entries.iter().all(|e| !e.text.contains(secret1) && !e.detail.contains(secret1)));

    // Reopen `/login compatible`: shows configured summary with masked key and actions in both front ends.
    app.submit("/login compatible");
    let term_manage = draw_term(&app, 80, 24);
    let tern_manage = draw_tern(&app);
    for text in [&url1, COMPATIBLE_MASK, "2 models listed", "Refresh models", "Change connection", "Remove connection"] {
        assert!(term_manage.contains(text), "Terminal missing {text:?}:\n{term_manage}");
        assert!(tern_manage.contains(text), "Tern missing {text:?}:\n{tern_manage}");
    }
    assert!(!term_manage.contains(secret1) && !tern_manage.contains(secret1));

    // 1st refresh fails with HTTP 500 echoing secret1 -> error is shown secret-free, 2 working models remain intact.
    app.key(KeyEvent::from(KeyCode::Char('r')));
    wait_for(&mut app, |a| a.compatible.as_ref().and_then(|w| w.failure.as_deref()).is_some());
    let term_err = draw_term(&app, 80, 24);
    let tern_err = draw_tern(&app);
    assert!(term_err.contains("HTTP 500") && tern_err.contains("HTTP 500"));
    assert!(!term_err.contains(secret1) && !tern_err.contains(secret1));
    assert_eq!(compat_store::kept().len(), 2);

    // 2nd refresh hangs -> stop in-flight refresh (`Ctrl+S`), keeping 2 working models intact.
    app.on_msg(Msg::CompatibleAction(Action::Refresh));
    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    let term_loading = draw_term(&app, 80, 24);
    let tern_loading = draw_tern(&app);
    assert!(term_loading.contains("Refreshing models…") && tern_loading.contains("Refreshing models…"));
    app.key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    let _ = hold_tx.send(());
    assert_eq!(app.compatible.as_ref().unwrap().status_note.as_deref(), Some("Model refresh stopped."));
    assert_eq!(compat_store::kept().len(), 2);

    // 3rd refresh succeeds -> updates catalog to 3 models in place.
    app.on_msg(Msg::CompatibleAction(Action::Refresh));
    wait_for(&mut app, |a| a.compatible.as_ref().and_then(|w| w.status_note.as_deref()) == Some("Refreshed 3 models."));
    assert_eq!(compat_store::kept().len(), 3);
    assert!(app.picker_models().any(|(m, _)| m == format!("compatible/{long_id}")));

    // Change connection: failed replacement (HTTP 403) preserves existing connection and 3 models!
    app.on_msg(Msg::CompatibleAction(Action::Edit));
    assert!(app.compatible.as_ref().unwrap().is_editing());
    app.on_msg(Msg::CompatibleAction(Action::FocusKey));
    app.handle(Ev::Paste("rejected-replacement-key".into()));
    app.on_msg(Msg::CompatibleAction(Action::Submit));
    wait_for(&mut app, |a| a.compatible.as_ref().and_then(|w| w.failure.as_deref()).is_some());
    assert!(draw_term(&app, 80, 24).contains("HTTP 403"));
    assert_eq!(compat_store::kept().len(), 3);

    // Return to saved connection summary via Back, then replace with a second local server (`url2` + short key `"local"`).
    app.on_msg(Msg::CompatibleAction(Action::Back));
    assert!(!app.compatible.as_ref().unwrap().is_editing());

    let listener2 = TcpListener::bind("127.0.0.1:0").unwrap();
    let url2 = format!("http://{}/v1", listener2.local_addr().unwrap());
    let server2 = std::thread::spawn(move || {
        let (mut s, _) = listener2.accept().unwrap();
        let headers: Vec<_> = BufReader::new(&mut s).lines().map(Result::unwrap).take_while(|l| !l.is_empty()).collect();
        assert!(headers.iter().any(|h| h == "Authorization: Bearer local"));
        let body = r#"{"data":[{"id":"llama3.2:latest","context_length":131072}]}"#;
        write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    });

    app.key(KeyEvent::from(KeyCode::Char('c')));
    app.handle(Ev::Paste(url2.clone()));
    app.key(KeyEvent::from(KeyCode::Tab));
    app.handle(Ev::Paste("local".into()));
    app.key(KeyEvent::from(KeyCode::Enter));
    wait_for(&mut app, |a| a.compatible.is_none());
    server1.join().unwrap();
    server2.join().unwrap();
    assert_eq!(compat_store::summary().unwrap().unwrap().base_url, url2);
    assert_eq!(compat_store::kept().iter().map(|m| m.slug.as_str()).collect::<Vec<_>>(), ["llama3.2:latest"]);

    // Remove connection via the manage modal (`X`), verifying official OpenAI credentials remain untouched.
    app.submit("/login compatible");
    app.key(KeyEvent::from(KeyCode::Char('x')));
    assert!(app.compatible.is_none());
    assert!(!home.path().join(compat_store::FILE).exists());
    assert_eq!(compat_store::kept().len(), 0);
    assert_eq!(std::fs::read_to_string(home.path().join(api_key::FILE)).unwrap(), official_key);
    assert_eq!(std::fs::read_to_string(home.path().join(models::FILE)).unwrap(), official_models);
}

#[test]
fn model_and_spawn_persist_compatible_alongside_all_three_providers_and_render_long_names_and_usage() {
    let home = HomeGuard::new();
    // Configure official OpenAI ChatGPT plan + models so OpenAI, Claude, Antigravity, and OpenAI Compatible coexist.
    oauth::sign_in_fake(home.path());
    let sol = models::Model { slug: "gpt-6.2-sol".into(), display_name: "GPT-6.2 Sol".into(), window: Some(272_000), priority: Some(1) };
    std::fs::write(home.path().join(models::FILE), serde_json::to_vec(&[sol]).unwrap()).unwrap();

    let long_slug = "deepseek-ai/DeepSeek-R1-Distill-Qwen-32B-FP8-Dynamic-Instruct:free";
    let long_model = format!("compatible/{long_slug}");
    let qwen_model = "compatible/qwen/qwen3-coder:free";

    // Before configuring OpenAI Compatible, requesting `/model` or `/spawn` with `compatible/...` opens setup.
    let mut app = App::offline(&["claude", "openai", "google", "custom"]);
    app.picker.external_models = Some(vec!["google/gemini-4-hydrogen".into()]);
    app.submit(&format!("/model @custom {qwen_model}"));
    assert!(app.compatible.is_some(), "unconfigured /model compatible/... should open setup");
    app.cancel_compatible();
    app.submit(&format!("/spawn helper {qwen_model}"));
    assert!(app.compatible.is_some(), "unconfigured /spawn compatible/... should open setup");
    app.cancel_compatible();

    // Save OpenAI Compatible catalog with both `qwen/qwen3-coder:free` (with window) and a very long model ID (unknown window).
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let _headers: Vec<_> = BufReader::new(&mut s).lines().map(Result::unwrap).take_while(|l| !l.is_empty()).collect();
        let body = format!(r#"{{"data":[{{"id":"qwen/qwen3-coder:free","name":"Qwen3 Coder","context_length":262144}},{{"id":"{long_slug}"}}]}}"#);
        write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    });
    compat_store::connect_and_save_in(home.path(), &endpoint, "compat-test-secret-7777".into(), &AtomicBool::new(false)).unwrap();
    server.join().unwrap();

    // Assign the four providers across members via `/model` and `/spawn`:
    // 0: Claude (`opus`), 1: OpenAI (`openai/gpt-6.2-sol`), 2: Antigravity (`google/gemini-4-hydrogen`),
    // 3: OpenAI Compatible (`long_model`), plus `/spawn qwen compatible/qwen/qwen3-coder:free`.
    app.submit("/model @claude opus");
    app.submit("/model @openai openai/gpt-6.2-sol");
    app.submit("/model @google google/gemini-4-hydrogen");
    app.submit(&format!("/model @custom {long_model}"));
    assert!(
        app.entries.iter().any(|e| e.text.contains(&format!("Collab does not know the context window for {long_model}."))),
        "unknown compatible window should inform user"
    );
    app.submit(&format!("/spawn qwen {qwen_model}"));

    assert_eq!(app.agents.len(), 5);
    assert_eq!(app.agents[0].harness, harness::Kind::Claude);
    assert_eq!(app.agents[1].harness, harness::Kind::OpenAi);
    assert_eq!(app.agents[2].harness, harness::Kind::Antigravity);
    assert_eq!(app.agents[3].harness, harness::Kind::Compatible);
    assert_eq!(app.agents[3].window, 0);
    assert_eq!(app.agents[4].name, "qwen");
    assert_eq!(app.agents[4].harness, harness::Kind::Compatible);
    assert_eq!(app.agents[4].window, 262_144);

    // Verify disk persistence (`paths.picks`) and `kept_agent` restoration across restart alongside the other 3 providers!
    assert_eq!(app.paths.picks("claude").0.as_deref(), Some("opus"));
    assert_eq!(app.paths.picks("openai").0.as_deref(), Some("openai/gpt-6.2-sol"));
    assert_eq!(app.paths.picks("google").0.as_deref(), Some("google/gemini-4-hydrogen"));
    assert_eq!(app.paths.picks("custom").0.as_deref(), Some(long_model.as_str()));
    assert_eq!(app.paths.picks("qwen").0.as_deref(), Some(qwen_model));

    app.hub.write(|s| s.add_turn("qwen", 0.0, 0.0, 18_000, [1, 15_000, 3_000, 2_000], None, Some("compatible"), None, false)).unwrap();
    let restored_qwen = kept_agent(&app.paths, &app.hub, &app.opts, harness::provider::Route::Plan, "qwen");
    let restored_openai = kept_agent(&app.paths, &app.hub, &app.opts, harness::provider::Route::Plan, "openai");
    assert_eq!(restored_qwen.harness, harness::Kind::Compatible);
    assert_eq!(restored_qwen.model.as_deref(), Some(qwen_model));
    assert_eq!(restored_qwen.window, 262_144);
    assert_eq!(restored_qwen.tokens, [1, 15_000, 3_000, 2_000]);
    assert_eq!(restored_openai.harness, harness::Kind::OpenAi);

    // Verify `AgentEvent::Model("qwen/qwen3-coder:free")` preserves `compatible/` in `model_of` and `qwen/` on Tern's tray card.
    app.agent_event(4, AgentEvent::Model("qwen/qwen3-coder:free".into()));
    assert_eq!(app.model_of(4), qwen_model);

    // Record realistic usage on the 4 providers and verify `/model`, `Members` (`Ctrl+O`), tray, and `/spend` in Terminal & Tern.
    app.agents[0].reported_usd = Some(1.25);
    app.agents[0].init = Some(agents::Init { key_source: "none".into(), ..Default::default() });
    app.agents[2].tokens = [0, 12_000, 4_000, 1_500];
    app.agents[3].tokens = [2, 9_000, 0, 1_200];
    app.agents[4].tokens = [1, 15_000, 3_000, 2_000];
    app.agents[4].context = 18_000;

    // 1. `/model @qwen` in Terminal (80x24) and Tern: distinct provider label & icon, long model name fits cleanly.
    app.submit("/model @qwen");
    let term_picker_80 = draw_term(&app, 80, 24);
    let tern_picker = draw_tern(&app);
    assert!(term_picker_80.contains("OpenAI Compatible") && term_picker_80.contains("qwen/qwen3-coder:free"), "{term_picker_80}");
    assert!(term_picker_80.contains("OpenAI Compatible · refresh or change"), "{term_picker_80}");
    assert!(tern_picker.contains(r#""icon":"server""#) && tern_picker.contains("OpenAI Compatible · Qwen3 Coder · now"), "{tern_picker}");
    assert!(tern_picker.contains(r#""id":"openai/gpt-6.2-sol""#) && tern_picker.contains(r#""id":"google/gemini-4-hydrogen""#));

    // Clicking `"login:compatible"` in the picker opens the OpenAI Compatible management dialog.
    app.on_msg(Msg::Model(crate::tui::COMPATIBLE_ACTION.into()));
    assert!(app.compatible.is_some());
    app.cancel_compatible();

    // 2. `Members` (`Ctrl+O`) on `@custom` (83-char long model name) in 100x30 and 110x30 Terminal and Tern.
    app.crew = Some("custom".into());
    app.panel = Some((Panel::Members, app.picker_at(&long_model)));
    let term_members_100 = draw_term(&app, 100, 30);
    let term_members_110 = draw_term(&app, 110, 30);
    let tern_members = draw_tern(&app);
    assert!(
        term_members_100.contains("OpenAI Compatible · price") && term_members_100.contains("✓ compatible/deepseek-ai/…"),
        "facts column must stay visible alongside truncated long model names in 100x30:\n{term_members_100}"
    );
    assert!(term_members_110.contains("OpenAI Compatible · price unknown"), "{term_members_110}");
    assert!(term_members_110.contains("Effort  default · endpoint model default") && !term_members_110.contains("xhigh"), "{term_members_110}");
    assert!(tern_members.contains("at default effort · OpenAI Compatible") && !tern_members.contains("collab.effort.xhigh"), "{tern_members}");
    assert!(tern_members.contains("qwen/qwen3-coder:free"), "tray card must preserve slash inside compatible model slug:\n{tern_members}");

    // 3. `/spend` in Terminal and Tern: shows `OpenAI Compatible` section, token counts, and `OpenAI Compatible · price unknown`.
    app.open_spend();
    let term_spend = draw_term(&app, 110, 36);
    let tern_spend = draw_tern(&app);
    for text in ["OpenAI Compatible", &endpoint, "OpenAI Compatible · price unknown", "15k in (20% cached) · 2k out", "context unknown"] {
        assert!(term_spend.contains(text), "Terminal /spend missing {text:?}:\n{term_spend}");
        assert!(tern_spend.contains(text), "Tern /spend missing {text:?}:\n{tern_spend}");
    }

    // 4. `/logout compatible` removes saved compatible settings cleanly.
    app.panel = None;
    app.submit("/logout compatible");
    assert!(!home.path().join(compat_store::FILE).exists());
    assert!(app.entries.last().unwrap().text.contains("Saved OpenAI-compatible connection removed."));

    // 5. Staged `collab screen` scenes render deterministically without touching network.
    for (scene, expected) in [
        ("compatible-login", &["https://openrouter.ai/api/v1", "••••••••"][..]),
        ("compatible-manage", &["Refresh models", "http://127.0.0.1:11434/v1"][..]),
        (
            "compatible-model",
            &[
                "runs on compatible/qwen/qwen3-coder:free",
                "✓ compatible/qwen/qwen3",
                "OpenAI Compatible · refresh or change",
                "Effort  default · endpoint model default",
                "OpenAI Compatible · price unknown",
            ][..],
        ),
    ] {
        let rendered = screen(scene, 110, 30, false).unwrap();
        for text in expected {
            assert!(rendered.contains(text), "{scene} missing {text:?}:\n{rendered}");
        }
    }
}

#[test]
fn end_to_end_setup_to_member_assignment_and_tool_turn_against_local_fake_server() {
    use std::io::Read;

    let home = HomeGuard::new();
    let official_key = r#"{"key":"official-openai-secret-key-0001","models":["gpt-5.4"]}"#;
    let official_models = r#"[{"slug":"gpt-5.4","display_name":"GPT-5.4","window":1050000,"priority":1}]"#;
    std::fs::write(home.path().join(api_key::FILE), official_key).unwrap();
    std::fs::write(home.path().join(models::FILE), official_models).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let secret = "sk-e2e-compat-secret-424242";

    let read_http = |stream: &mut std::net::TcpStream| -> (Vec<String>, Vec<u8>) {
        let mut reader = BufReader::new(stream);
        let mut headers = Vec::new();
        let mut content_len = 0usize;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() {
                break;
            }
            if let Some((k, v)) = trimmed.split_once(':')
                && k.trim().eq_ignore_ascii_case("content-length")
            {
                content_len = v.trim().parse().unwrap();
            }
            headers.push(trimmed.to_owned());
        }
        let mut body = vec![0u8; content_len];
        reader.read_exact(&mut body).unwrap();
        (headers, body)
    };

    let server = std::thread::spawn(move || {
        // 1. Setup discovery: `GET /v1/models`
        {
            let (mut s, _) = listener.accept().unwrap();
            let (headers, _) = read_http(&mut s);
            assert_eq!(headers[0], "GET /v1/models HTTP/1.1");
            assert!(headers.iter().any(|h| h == &format!("Authorization: Bearer {secret}")));
            let body = r#"{"data":[{"id":"qwen/qwen3-coder:free","name":"Qwen3 Coder","context_length":262144}]}"#;
            write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        }
        // 2. First turn request: `POST /v1/chat/completions` -> streams an `apply_patch` tool call
        {
            let (mut s, _) = listener.accept().unwrap();
            let (headers, raw) = read_http(&mut s);
            assert_eq!(headers[0], "POST /v1/chat/completions HTTP/1.1");
            assert!(headers.iter().any(|h| h == &format!("Authorization: Bearer {secret}")));
            assert!(!headers.iter().any(|h| h.to_ascii_lowercase().starts_with("session_id:")));
            let body: serde_json::Value = serde_json::from_slice(&raw).unwrap();
            assert_eq!(body["model"], "qwen/qwen3-coder:free");
            assert_eq!(body["stream"], true);
            let tool_names: Vec<&str> = body["tools"].as_array().unwrap().iter().filter_map(|t| t["function"]["name"].as_str()).collect();
            assert!(tool_names.contains(&"apply_patch") && tool_names.contains(&"shell"), "{tool_names:?}");

            let patch_args = serde_json::json!({
                "patch": "*** Begin Patch\n*** Add File: e2e.txt\n+hello from compatible e2e\n*** End Patch"
            })
            .to_string();
            let chunk1 = serde_json::json!({
                "choices": [{
                    "index": 0,
                    "delta": {
                        "role": "assistant",
                        "tool_calls": [{
                            "index": 0,
                            "id": "call_e2e_1",
                            "type": "function",
                            "function": { "name": "apply_patch", "arguments": patch_args }
                        }]
                    }
                }]
            });
            let chunk2 = serde_json::json!({
                "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }],
                "usage": { "prompt_tokens": 1200, "completion_tokens": 80 }
            });
            let sse = format!("data: {chunk1}\n\ndata: {chunk2}\n\ndata: [DONE]\n\n");
            write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}", sse.len()).unwrap();
        }
        // 3. Continuation after user approves `apply_patch`: carries `role: "tool"` result and streams final reply
        {
            let (mut s, _) = listener.accept().unwrap();
            let (headers, raw) = read_http(&mut s);
            assert_eq!(headers[0], "POST /v1/chat/completions HTTP/1.1");
            let body: serde_json::Value = serde_json::from_slice(&raw).unwrap();
            assert_eq!(body["model"], "qwen/qwen3-coder:free");
            let msgs = body["messages"].as_array().unwrap();
            assert!(
                msgs.iter().any(|m| m["role"] == "tool" && m["tool_call_id"] == "call_e2e_1"),
                "second request must pair role:tool with call_e2e_1: {msgs:?}"
            );

            let chunk1 = serde_json::json!({
                "choices": [{ "index": 0, "delta": { "role": "assistant", "content": "Created e2e.txt via OpenAI Compatible." } }]
            });
            let chunk2 = serde_json::json!({
                "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }],
                "usage": { "prompt_tokens": 1400, "prompt_tokens_details": { "cached_tokens": 600 }, "completion_tokens": 40 }
            });
            let sse = format!("data: {chunk1}\n\ndata: {chunk2}\n\ndata: [DONE]\n\n");
            write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}", sse.len()).unwrap();
        }
    });

    let mut app = App::offline(&["claude"]);
    {
        let disk_db = stoolap::Database::open(&app.paths.dsn).unwrap();
        crate::store::init_schema(&disk_db).unwrap();
    }
    app.opts.permission_mode = Some("default".into());
    let (agent_tx, agent_rx) = mpsc::channel();
    let (hub_tx, hub_rx) = mpsc::channel();
    app.delivery = crate::tui::delivery::State::new(agent_tx.clone());
    app.hub.set_listener(hub_tx);
    app.opts.hub = Some(app.hub.clone());

    // Step 1: Connect through `/login compatible` UI modal.
    app.submit("/login compatible");
    app.handle(Ev::Paste(endpoint.clone()));
    app.key(KeyEvent::from(KeyCode::Enter));
    app.handle(Ev::Paste(secret.into()));
    app.key(KeyEvent::from(KeyCode::Enter));
    wait_for(&mut app, |a| a.compatible.is_none());

    // Step 2: Spawn a member on the discovered model, attach its live Compatible harness, and send a coding prompt.
    app.submit("/spawn coder compatible/qwen/qwen3-coder:free");
    assert_eq!(app.agents.len(), 2);
    assert_eq!(app.agents[1].harness, harness::Kind::Compatible);
    assert_eq!(app.agents[1].window, 262_144);
    assert_eq!(app.paths.picks("coder").0.as_deref(), Some("compatible/qwen/qwen3-coder:free"));

    let coder_dir = app.agents[1].dir.clone();
    let coder_model = app.agents[1].model.clone();
    let started = harness::Kind::Compatible
        .start(
            &harness::Launch {
                name: "coder",
                dir: &coder_dir,
                paths: &app.paths,
                model: coder_model.as_deref(),
                effort: None,
                session: None,
                origin: None,
                rewind_at: None,
                place: "Test workspace.",
                mode: "default",
                edits: false,
                group: None,
                hub: Some(&app.hub),
            },
            1,
            &agent_tx,
        )
        .unwrap();
    app.agents[1].run_on(started.proc);
    app.agents[1].status = agents::Status::Idle;

    app.submit("@coder Create e2e.txt.");
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut approved = false;
    loop {
        while let Ok(post) = hub_rx.try_recv() {
            app.posted(post);
        }
        while let Ok((ix, ev)) = agent_rx.try_recv() {
            app.agent_event(ix, ev);
        }
        if !approved && !app.asks.is_empty() {
            let ask_screen = draw_term(&app, 100, 30);
            assert!(ask_screen.contains("e2e.txt"), "{ask_screen}");
            app.key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL));
            approved = true;
        }
        if approved && app.agents[1].status == agents::Status::Idle && app.entries.iter().any(|e| e.text.contains("Created e2e.txt via OpenAI Compatible.")) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out: approved={approved}, activity={}, entries={:?}",
            crate::tui::render::activity(&app.agents[1]),
            app.entries.iter().map(|e| (&e.who, &e.text, &e.detail)).collect::<Vec<_>>()
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    server.join().unwrap();
    for a in &mut app.agents {
        a.kill();
    }

    assert_eq!(std::fs::read_to_string(app.agents[1].dir.join("e2e.txt")).unwrap(), "hello from compatible e2e\n");
    assert_eq!(app.agents[1].tokens, [2, 2600, 600, 120]);
    assert_eq!(app.agents[1].context, 1440);
    assert_eq!(app.hub.api_spend.group().api.requests, 0, "compatible turns must not record official OpenAI spend");
    assert_eq!(std::fs::read_to_string(home.path().join(api_key::FILE)).unwrap(), official_key);
    assert_eq!(std::fs::read_to_string(home.path().join(models::FILE)).unwrap(), official_models);

    app.open_spend();
    let spend_term = draw_term(&app, 110, 36);
    assert!(
        spend_term.contains("OpenAI API · no recorded requests")
            && spend_term.contains("OpenAI Compatible · price unknown")
            && spend_term.contains("2k in (23% cached) · 120 out"),
        "{spend_term}"
    );
}
