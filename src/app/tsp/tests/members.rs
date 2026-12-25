use super::*;

#[test]
fn tern_pickers_show_preloaded_antigravity_models_on_first_frame_and_send_zero_bytes_on_unchanged_refresh() {
    let models = vec!["google/gemini-4-hydrogen".to_owned(), "google/fixture-pro".to_owned()];
    for panel in [Panel::Model(0), Panel::Members] {
        let mut app = app();
        app.tern = true;
        app.picker.external_models = Some(models.clone());
        let job = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        app.picker.external_job = Some(job.clone());
        app.panel = Some((panel, 0));

        let out = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut s: Session<Msg> = Session::with_terminal(Fake(out.clone(), Vec::new()), Options::new().app("collab").record(None)).unwrap().expect("hello");
        let sf = s.open(SurfaceOptions::inline().title("collab")).unwrap();
        let first_view = app.view();
        let layer_json = first_view.regions()[2].unwrap().to_json().to_string();
        assert!(layer_json.contains("google/gemini-4-hydrogen") && layer_json.contains("google/fixture-pro"), "{layer_json}");
        assert!(!layer_json.contains("reading models"), "{layer_json}");
        s.render(sf, first_view).unwrap();
        out.set(0);

        // Background refresh finishes with the same list: zero TSP wire bytes go to Tern.
        app.handle(super::super::super::Ev::ExternalModels(job, Ok(models.clone())));
        s.render(sf, app.view()).unwrap();
        assert_eq!(out.get(), 0);

        // A failed refresh keeps the Google rows. The notice is in the preview, not a row.
        let fail_job = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        app.picker.external_job = Some(fail_job.clone());
        app.handle(super::super::super::Ev::ExternalModels(fail_job, Err(crate::app::model_picker::ExternalError::TimedOut)));
        let picker = |app: &App| if panel == Panel::Members { app.members_picker() } else { app.model_picker(0) }.to_json();
        let after_fail = picker(&app);
        let rows = after_fail["p"]["items"].to_string();
        assert!(rows.contains("google/gemini-4-hydrogen") && rows.contains("google/fixture-pro") && !rows.contains("status:antigravity"), "{rows}");
        let slots = after_fail["c"].as_array().unwrap();
        assert_eq!(slots.len(), 1, "{after_fail}");
        assert!(slots[0].to_string().contains("model query · timed out"), "{after_fail}");
        assert_eq!(after_fail["p"]["preview"].as_str(), (panel != Panel::Members).then_some("below"));

        // The page draws the notice over the rows, so it is a child of its own.
        app.surface.browser = true;
        let page = picker(&app);
        assert_eq!(page["c"][0]["p"]["role"], "collab.setup.notice", "{page}");
        assert_eq!(page["c"].as_array().unwrap().len(), if panel == Panel::Members { 2 } else { 1 });
        assert!(page["p"]["preview"].is_null(), "{page}");
    }
}

#[test]
fn an_empty_picker_has_no_note_on_a_row_and_no_preview() {
    let mut app = App::offline(&["alice"]);
    let shown = |app: &App| [app.copy_picker(), app.rewind_picker(0)].map(|node| node.to_json());
    for picker in shown(&app) {
        assert!(picker["p"]["subtitle"].is_null() && picker["p"]["actions"].is_null(), "{picker}");
        assert_eq!(picker["p"]["preview"], "none");
    }
    app.agents[0].turns.push(crate::agents::Turn { at: "12:00".into(), text: "first ask".into(), seen: 0, uuid: String::new() });
    app.entry("alice", Some(0), Kind::Text, "Report".into(), String::new());
    for picker in shown(&app) {
        assert!(picker["p"]["subtitle"].is_string(), "{picker}");
        assert_eq!(picker["p"]["preview"], "side");
    }
    app.agents[0].removed = true;
    for picker in [app.members_picker(), app.context_picker()].map(|node| node.to_json()) {
        assert_eq!((&picker["p"]["empty"], &picker["p"]["preview"]), (&"No members yet".into(), &"none".into()), "{picker}");
    }
}

#[test]
fn the_pages_copy_button_does_what_enter_does_on_the_picked_row() {
    let mut app = App::offline(&["alice"]);
    app.entry("alice", Some(0), Kind::Text, "Older".into(), String::new());
    app.entry("alice", Some(0), Kind::Text, "Newer".into(), String::new());
    app.copy_pick = "0".into();
    app.panel = Some((Panel::Copy, 0));
    assert!(!app.copy_picker().to_json().to_string().contains(r#""label":"Copy""#));
    app.surface.browser = true;
    assert_eq!(app.copy_picker().to_json()["p"]["actions"], serde_json::json!([{ "id": "copy", "label": "Copy", "primary": true }]));
    for event in [
        serde_json::json!({"ev":"action","sf":"s1","id":"layer.copy","act":"copy"}),
        serde_json::json!({"ev":"activate","sf":"s1","id":"layer.copy","item":"0"}),
    ] {
        let fake = Fake(Default::default(), vec![format!("\x1b_tsp;e;{event}\x1b\\").into_bytes()]);
        let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
        let sf = session.open(SurfaceOptions::inline()).unwrap();
        session.render(sf, app.view()).unwrap();
        let Some(Input::Msg(msg, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("no route for {event}") };
        assert!(matches!(msg, Msg::Copy(id) if id == "0"));
    }
}

#[test]
fn a_tray_card_shows_its_context_as_a_meter_of_its_window() {
    let mut app = app();
    let stats = |app: &App| {
        let card = tray_card(&app.agents[0], None, "").to_json();
        card["c"][2]["c"].as_array().and_then(|c| c.iter().find(|c| c["p"]["role"] == "omp.tray.stats").cloned())
    };
    assert!(stats(&app).is_none());
    // the window unknown yet: the tokens
    app.agents[0].context = 90_000;
    assert_eq!(stats(&app).unwrap()["k"], "text");
    app.agents[0].window = 200_000;
    let m = stats(&app).unwrap();
    assert_eq!((&m["k"], &m["p"]["value"], &m["p"]["label"]), (&serde_json::json!("meter"), &serde_json::json!(0.45), &serde_json::json!("45%")));
    assert_eq!(m["p"]["thresholds"], serde_json::json!({ "warn": 0.7, "bad": 0.9 }));
}

#[test]
fn a_restarted_openai_member_s_saved_share_renders_in_both_cards() {
    use crate::harness::openai::{models, responses::Usage};
    use crate::store::{Ended, Request};
    let home = tempfile::tempdir().unwrap();
    let model = models::Model {
        slug: "gpt-6-sol".into(),
        display_name: "GPT-6 Sol".into(),
        window: Some(500_000),
        priority: None,
        tiers: None,
        effort_updates: Some(false),
    };
    std::fs::write(home.path().join(models::FILE), serde_json::to_vec(&[model]).unwrap()).unwrap();
    models::HOME.set(Some(home.path().to_owned()));
    let before = App::offline(&["test"]);
    for (seq, input, share) in [(0, 70_000, "14%"), (1, 162_300, "32%")] {
        let request = Request { name: "test", session: "s1", turn: 1, seq, kind: "turn", model: "gpt-6-sol", effort: None };
        let ended = Ended { usage: &Usage { input, output: 700, ..Usage::default() }, status: Some(200), error: None, tries: 1, ms: 1 };
        before.hub.write(|s| s.request_add(&request, &ended)).unwrap();
        // Load the existing session into a fresh App, without a usage event.
        let mut after = App::offline(&["test"]);
        let a = &mut after.agents[0];
        a.harness = crate::harness::Kind::OpenAi;
        a.model = Some("openai/gpt-6-sol".into());
        a.session = Some("s1".into());
        super::super::super::openai_card(a, &before.hub, None, crate::harness::openai::auth::Route::Plan);
        let card = tray_card(a, None, "").to_json().to_string();
        assert!(card.contains(r#""k":"meter""#) && card.contains(&format!(r#""label":"{share}""#)), "{card}");
        after.peek = Some("test".into());
        let after = TerminalApp::new(after);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        term.draw(|f| after.draw(f)).unwrap();
        let text = super::super::super::buffer_text(term.backend().buffer(), false);
        assert!(text.contains(&format!("context {share}")), "{text}");
    }
    models::HOME.set(None);
}

// Open the same three cards in Tern without any processes or account.
// Run this ignored test binary in a Tern pane. Set NARROW=1 to constrain
// each card, not the viewport; Tern scrolls its tray on a narrow viewport.
// TERMINAL=1 shows the same scene with a member's terminal card open.
#[test]
#[ignore]
fn tray_model_names_shot() {
    let mut app = TerminalApp::offline(&["aspen", "claude", "openai"]);
    app.tern = true;
    // A pane with few reported columns can still have wide tray cards.
    app.surface.cols = 72;
    for (a, (model, context, window)) in
        app.agents.iter_mut().zip([("openai/gpt-6.2-astra", 109_000, 258_000), ("haiku", 90_000, 200_000), ("openai/gpt-6.2-sol", 167_000, 500_000)])
    {
        a.harness = crate::harness::Kind::of(Some(model));
        a.model = Some(model.into());
        a.effort = Some("high".into());
        a.status = crate::agents::Status::Working;
        a.context = context;
        a.window = window;
    }
    app.agent_event(0, crate::runtime::member::AgentEvent::Text("These cards use fixed sample values.".into()));
    if std::env::var_os("TERMINAL").is_some() {
        app.tern = false;
        app.peek = Some("aspen".into());
        let backend = ratatui::backend::CrosstermBackend::new(std::io::stdout());
        let mut term = ratatui::Terminal::new(backend).unwrap();
        term.clear().unwrap();
        for _ in 0..32 {
            term.draw(|f| app.draw(f)).unwrap();
            std::thread::sleep(Duration::from_millis(250));
        }
        return;
    }
    let mut s = connect().expect("run in a Tern pane");
    let sf = s.open(SurfaceOptions::inline().title("Member cards").role("omp.session")).unwrap();
    s.stylesheet(sf, "collab", Some(SHEET)).unwrap();
    if std::env::var_os("NARROW").is_some() {
        s.stylesheet(
            sf,
            "narrow",
            Some(".sf-tray-strip .sf-tray-card { width: 182px !important; min-width: 182px !important; max-width: 182px !important; flex: 0 0 182px !important; }"),
        )
        .unwrap();
    }
    s.render(sf, app.view()).unwrap();
    std::thread::sleep(Duration::from_secs(8));
}

// Run in Tern to capture the real tray without starting any members.
#[test]
#[ignore]
fn tray_billing_shot() {
    let plan = std::env::var_os("PLAN").is_some();
    let narrow = std::env::var_os("NARROW").is_some();
    let waiting = std::env::var_os("API_WAIT").is_some();
    let mut app = TerminalApp::offline(&["aspen", "bob"]);
    app.tern = true;
    app.entry("robin", None, Kind::Mine, "Check the member card.".into(), String::new());
    let a = &mut app.agents[0];
    a.harness = crate::harness::Kind::OpenAi;
    a.model = Some("openai/gpt-6.2-astra".into());
    a.effort = Some("high".into());
    a.context = 65_000;
    a.window = 500_000;
    a.status = if plan { Status::Working } else { Status::Idle };
    if plan {
        a.plan = Some("2/5 · Running the tests".into());
        a.doing = Some("Bash cargo test".into());
    }
    // Keep the tray open without changing the first member's idle state.
    app.agents[1].status = Status::Working;
    app.hub.set_roles(vec![("aspen".into(), crate::runtime::hub::Role::Reviewer)]);
    app.hub.api_spend.select_api(std::env::var_os("API").is_some());
    if waiting {
        app.agents[0].status = Status::Working;
        app.agents[0].since = Some(Instant::now());
        app.agent_event(
            0,
            crate::runtime::member::AgentEvent::ApiAttempt(crate::runtime::member::ApiAttempt::Discard(Some(Instant::now() + Duration::from_secs(59)))),
        );
    }
    if std::env::var_os("TERMINAL").is_some() {
        app.tern = false;
        app.peek = Some("aspen".into());
        let backend = ratatui::backend::CrosstermBackend::new(std::io::stdout());
        let mut term = ratatui::Terminal::new(backend).unwrap();
        term.clear().unwrap();
        for _ in 0..48 {
            app.tick_api_waits();
            term.draw(|f| app.draw(f)).unwrap();
            std::thread::sleep(Duration::from_millis(250));
        }
        return;
    }
    let mut s = connect().expect("run in a Tern pane");
    let sf = s.open(SurfaceOptions::inline().title("Member card").role("omp.session")).unwrap();
    s.stylesheet(sf, "collab", Some(SHEET)).unwrap();
    if narrow {
        s.stylesheet(sf, "fixture", Some(".sf-tray-strip .sf-tray-card { flex: 0 0 117px !important; }")).unwrap();
    }
    s.render(sf, app.view()).unwrap();
    std::thread::sleep(Duration::from_secs(12));
}

// Run the exact test in a Tern pane. No turns, account, or service.
#[test]
#[ignore]
fn tray_model_motion_shot() {
    let names = ["aspen", "claude", "fir", "maple", "lark", "cedar"];
    let narrow = std::env::var_os("NARROW").is_some();
    let mut app = App::offline(&names[..if narrow { 6 } else { 3 }]);
    app.tern = true;
    app.entry("robin", None, Kind::Mine, "Model names at rest and in motion.".into(), String::new());
    let mut reply = String::new();
    for (i, a) in app.agents.iter_mut().enumerate() {
        a.model = Some(if i % 2 == 0 { "openai/gpt-6.2-astra" } else { "claude-opus-5-5" }.into());
        a.effort = Some("high".into());
        a.status = Status::Working;
        a.context = 118_000;
        a.window = 272_000;
        app.hub.add_task("Check the tray at both widths", "robin", None, &[], i64::MAX, &mut reply).unwrap();
        app.hub.write(|s| s.claim(i as i64 + 1, &a.name, &mut reply)).unwrap();
    }
    let mut session = connect().expect("run in a Tern pane");
    let sf = session.open(SurfaceOptions::inline().title("Model names").role("omp.session")).unwrap();
    session.stylesheet(sf, "collab", Some(SHEET)).unwrap();
    let widths = if narrow { 192 } else { 325 };
    let sheet =
        format!(".sf-tray-strip .sf-tray-card {{ flex: 0 0 {widths}px !important; }} .sf-col.sf-tray .sf-tray-cards {{ width: 1170px; margin-left: -225px; }}");
    session.stylesheet(sf, "fixture", Some(&sheet)).unwrap();
    session.render(sf, app.view()).unwrap();
    std::thread::sleep(Duration::from_secs(90));
}

#[test]
fn a_tray_card_passes_the_role_to_tern_at_any_pane_width() {
    use crate::runtime::hub::Role;
    let mut app = app();
    let head = |app: &App| {
        let tray = app.tray("").to_json();
        tray["c"][0]["c"][0]["c"].as_array().unwrap()[1..].iter().map(|n| (n["p"]["role"].clone(), n["p"]["text"].clone())).collect::<Vec<_>>()
    };
    let name = (serde_json::json!("omp.tray.name"), serde_json::json!("@alice"));
    app.hub.set_roles(Vec::new());
    assert_eq!(head(&app), std::slice::from_ref(&name));
    app.hub.set_roles(vec![("alice".into(), Role::Writer)]);
    let writer = [name, (serde_json::json!("omp.tray.role"), serde_json::json!("writer"))];
    for cols in [0, 20, 160] {
        app.surface.cols = cols;
        assert_eq!(head(&app), writer);
    }
}

#[test]
fn an_api_member_s_tray_card_head_shows_its_role_alone() {
    // the paid route shows in Spend and the member sheet, not on the card
    let mut app = app();
    app.agents[0].harness = crate::harness::Kind::OpenAi;
    app.agents[0].status = Status::Idle;
    app.hub.set_roles(vec![("alice".into(), crate::runtime::hub::Role::Writer)]);
    app.hub.api_spend.select_api(true);
    let tray = app.tray("").to_json();
    let rows = tray["c"][0]["c"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    let head = rows[0]["c"].as_array().unwrap();
    assert_eq!(head.len(), 3);
    assert_eq!((&head[1]["p"]["text"], &head[2]["p"]["text"]), (&serde_json::json!("@alice"), &serde_json::json!("writer")));
}

#[test]
fn an_idle_tray_card_says_how_long_its_prompt_cache_stays_warm() {
    use crate::{agents::Status, runtime::member::AgentEvent};
    let mut app = app();
    let card = |app: &App| tray_card(&app.agents[0], None, "").to_json().to_string();
    let hour = Duration::from_secs(3600);
    // a reply that wrote a 1h cache, then one that only read it
    app.agent_event(0, AgentEvent::Context(150_000, Some(hour)));
    app.agents[0].cache = app.agents[0].cache.map(|(t, d)| (t - Duration::from_secs(600), d));
    app.agent_event(0, AgentEvent::Context(151_000, None));
    assert!(app.agents[0].cache.is_some_and(|(t, d)| t.elapsed() < Duration::from_secs(5) && d == hour));
    // working: not said
    app.agents[0].status = Status::Working;
    assert!(!card(&app).contains("cache"));
    app.agents[0].status = Status::Idle;
    assert!(card(&app).contains("cache warm · 60m left"), "{}", card(&app));
    // near the end
    app.agents[0].cache = Some((Instant::now() - Duration::from_secs(3590), hour));
    assert!(card(&app).contains("cache warm · 1m left"));
    // past it: what the next wake writes again, in warning
    app.agents[0].cache = Some((Instant::now() - Duration::from_secs(3700), hour));
    let c = card(&app);
    assert!(c.contains("cache cold · next wake re-sends ~151k") && c.contains("warning"), "{c}");
    // compacted, how much it re-sends is not known
    app.agents[0].context = 0;
    let c = card(&app);
    assert!(c.contains("cache cold") && !c.contains("re-sends"), "{c}");
}

#[test]
fn an_idle_openai_member_shows_its_measured_cache_read() {
    use crate::agents::Status;
    use crate::harness::openai::turn::now_ms;
    let mut a = Agent::new("alice", std::env::temp_dir(), None, None);
    (a.harness, a.status) = (crate::harness::Kind::OpenAi, Status::Idle);
    let card = |a: &Agent| tray_card(a, None, "").to_json().to_string();
    assert!(!card(&a).contains("cached"));
    a.last = [16_000, 15_000, 324, 0];
    a.last_at = Some(now_ms() - 185_000);
    assert!(card(&a).contains("cached 94% · 3m ago"));
    let ptr = a.cache_line.borrow().as_ref().unwrap().text.as_ptr();
    assert!(card(&a).contains("cached 94% · 3m ago"));
    assert_eq!(a.cache_line.borrow().as_ref().unwrap().text.as_ptr(), ptr);
    a.last_at = Some(now_ms() + 10_000);
    a.last[1] = 0;
    let c = card(&a);
    assert!(c.contains("cached 0% · 0m ago") && c.contains("warning"), "{c}");
    a.last[0] = 100;
    let c = card(&a);
    assert!(c.contains("cached 0% · 0m ago") && !c.contains("warning"), "{c}");
    a.status = Status::Working;
    assert!(!card(&a).contains("cached"));
}

#[test]
fn model_switches_a_members_model_from_a_picker() {
    use crate::runtime::member::{AgentEvent, Init};
    let mut app = app();
    app.tern = true;
    let last = |app: &App| app.entries.last().unwrap().text.clone();
    // the picker: the models, the one it is on picked
    app.submit("/model @alice");
    assert!(app.panel == Some((Panel::Model(0), 0)));
    let s = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
    assert!(s.contains("Model · @alice") && s.contains(r#""selected":"default""#) && s.contains("Claude Code's own · now"), "{s}");
    // each by its company's mark, as in the Members window
    // and no codex wrapper's: its models run on OpenAI
    assert!(!s.contains("openai/") && s.contains(r#"{"text":"opus","icon":"provider:anthropic"}"#), "{s}");
    // each named company/model, Claude Code's alias its id and its
    // version the label
    assert!(s.contains(r#""id":"opus","label":"anthropic/claude-opus-5-6""#), "{s}");
    // a member's own version of the family names it; another company's
    // model that holds the alias does not
    let label = |app: &mut App, model: &str| {
        app.agents[0].init.as_mut().unwrap().model = model.into();
        app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string()
    };
    app.agents[0].init = Some(Init::default());
    assert!(label(&mut app, "team/opus-test").contains(r#""label":"anthropic/claude-opus-5-6""#));
    assert!(label(&mut app, "claude-opus-5-7").contains(r#""label":"anthropic/claude-opus-5-7""#));
    // nor an OpenAI member's of the same family's name (openai/claude-opus-custom)
    app.agents[0].harness = crate::harness::Kind::OpenAi;
    assert!(label(&mut app, "claude-opus-custom").contains(r#""label":"anthropic/claude-opus-5-6""#));
    app.agents[0].harness = crate::harness::Kind::Claude;
    app.agents[0].init = None;
    // a switch: kept for its next process, said once
    app.submit("/model @alice haiku");
    assert_eq!((app.agents[0].model.as_deref(), last(&app).as_str()), (Some("haiku"), "@alice now runs on anthropic/haiku; its prompt cache starts cold"));
    // by company/model too, kept as Claude Code's alias
    app.submit("/model @alice anthropic/opus");
    assert_eq!(app.agents[0].model.as_deref(), Some("opus"));
    app.submit("/model @alice haiku");
    app.submit("/model @alice gpt");
    assert!(last(&app).contains("not one of anthropic/opus, anthropic/sonnet, anthropic/haiku, anthropic/fable, default") && !last(&app).contains("openai/"));
    assert_eq!(app.agents[0].model.as_deref(), Some("haiku"));
    app.submit("/model @alice default");
    assert_eq!(app.agents[0].model, None);
    // the process's answer: the Member sheet's head says it
    app.agents[0].init = Some(Init { model: "claude-opus-5-5".into(), ..Init::default() });
    app.agent_event(0, AgentEvent::Model("claude-haiku-5-5".into()));
    assert_eq!(app.model_of(0), "anthropic/claude-haiku-5-5");
    // a Codex member's, by its company too
    app.agents[0].harness = crate::harness::Kind::OpenAi;
    app.agent_event(0, AgentEvent::Model("gpt-6.2-astra".into()));
    assert_eq!(app.model_of(0), "openai/gpt-6.2-astra");
    app.agents[0].harness = crate::harness::Kind::Claude;
    app.agent_event(0, AgentEvent::Model("claude-haiku-5-5".into()));
    // its tray card says it with its version, as a Codex model's, and a switch makes it cold: the alias's version until it
    // starts on it
    let runs =
        |app: &App| tray_card(&app.agents[0], None, "").to_json()["c"][2]["c"].as_array().and_then(|c| c.iter().find(|c| c["p"]["key"] == "runs").cloned());
    // The outer row clips the name at the card's own width. The text and
    // tooltip both retain the full name so CSS can reveal the end.
    let tight = runs(&app).unwrap();
    assert_eq!(tight["p"]["role"], "omp.tray.runs");
    assert_eq!(tight["p"]["title"], "claude-haiku-5-5");
    assert_eq!(tight["c"][0]["p"]["text"], "claude-haiku-5-5");
    assert!(tight["c"][0]["p"].get("truncate").is_none());
    app.agents[0].cache = Some((std::time::Instant::now(), Duration::from_secs(3600)));
    app.submit("/model @alice sonnet");
    assert_eq!(runs(&app).unwrap()["c"][0]["p"]["text"], "claude-sonnet-5-6");
    assert!(app.agents[0].cache.is_none());
    // a Codex model by its name alone, as Claude's
    app.agents[0].init = None;
    app.agents[0].model = Some("openai/gpt-6.2-astra".into());
    app.agents[0].effort = Some("medium".into());
    assert_eq!(runs(&app).unwrap()["c"][0]["p"]["text"], "gpt-6.2-astra");
    // its effort glyph names its level on a hover
    let meta = tray_card(&app.agents[0], None, "").to_json()["c"][2]["c"].clone();
    let glyph = meta.as_array().and_then(|c| c.iter().find(|c| c["p"]["key"] == "effort").cloned()).unwrap();
    assert_eq!(glyph["p"]["title"], "medium effort");
    // Keep the full OpenAI names available to Tern too.
    app.agents[0].harness = crate::harness::Kind::OpenAi;
    app.agents[0].model = Some("openai/gpt-6.2-sol".into());
    assert_eq!(runs(&app).unwrap()["c"][0]["p"]["text"], "gpt-6.2-sol");
    // only the company's prefix goes: a typed openai/team/custom keeps its path
    app.agents[0].model = Some("openai/team/custom".into());
    assert_eq!(runs(&app).unwrap()["c"][0]["p"]["text"], "team/custom");
}

#[test]
fn both_model_pickers_save_models_from_the_active_api_catalog() {
    let mut app = app();
    app.tern = true;
    let api = Provider::Codex;
    assert!(crate::harness::openai::models::kept().is_empty());
    app.sign_stamp = (Some(api.changed_at()), false, true);
    app.picker.api_stamp = crate::harness::openai::api_key::changed_at();
    app.picker.api_catalog = Some(vec!["gpt-api-picker-test".into(), "gpt-api-members-test".into()]);

    for (panel, id, action) in [
        (Panel::Model(0), "openai/gpt-api-picker-test", Msg::Model("openai/gpt-api-picker-test".into())),
        (Panel::Members, "openai/gpt-api-members-test", Msg::SetModel(0, "openai/gpt-api-members-test".into())),
    ] {
        app.panel = Some((panel, 0));
        let view = app.view();
        let items = view.regions()[2].unwrap().child_nodes()[0].props()["items"].as_array().unwrap();
        assert!(items.iter().any(|item| item["id"] == id), "{items:?}");
        app.on_msg(action);
        assert_eq!(app.agents[0].model.as_deref(), Some(id));
        assert_eq!(app.paths.picks("alice").0.as_deref(), Some(id));
    }
}

#[test]
fn effort_sets_how_hard_a_member_thinks_from_a_picker() {
    let mut app = app();
    app.tern = true;
    let last = |app: &App| app.entries.last().unwrap().text.clone();
    // the picker: the levels with their depth, default picked
    app.submit("/effort @alice");
    assert!(app.panel == Some((Panel::Effort(0), 0)));
    let s = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
    assert!(s.contains("Effort · @alice") && s.contains(r#""selected":"default""#) && s.contains(r#""depth":1.0"#), "{s}");
    // a switch: kept for its next process, said once; its cache stays
    app.agents[0].cache = Some((std::time::Instant::now(), Duration::from_secs(3600)));
    app.submit("/effort @alice max");
    assert_eq!((app.agents[0].effort.as_deref(), last(&app).as_str()), (Some("max"), "@alice now thinks at max"));
    assert!(app.agents[0].cache.is_some());
    app.submit("/effort @alice hard");
    assert!(last(&app).contains("not one of low, medium, high, xhigh, max, default"));
    // its tray card shows it beside the model as tern's glyph, not its
    // name
    app.agents[0].model = Some("opus".into());
    let card = tray_card(&app.agents[0], None, "").to_json().to_string();
    // an alias by its version before the member said it
    assert!(card.contains(r#""text":"claude-opus-5-6""#) && card.contains(r#""level":"max""#) && !card.contains("opus · max"), "{card}");
    app.submit("/effort @alice default");
    assert_eq!(app.agents[0].effort, None);
    let picker = app.effort_picker(0).to_json().to_string();
    assert!(picker.contains(r#""id":"medium""#) && picker.contains(r#""id":"high""#), "{picker}");
}

#[test]
fn a_session_list_with_no_row_says_why() {
    let mut app = app();
    app.session_pick = Some(crate::app::claude_sessions::tests::made_up());
    let text = |app: &App| app.sessions_picker(0).unwrap().to_json()["p"]["empty"].clone();
    // with rows, the page shows its sentence only for a search with no match
    assert_eq!(text(&app), "No session has this text");
    app.session_pick.as_mut().unwrap().rows = Some(Vec::new());
    assert_eq!(text(&app), "No sessions yet");
    app.session_pick.as_mut().unwrap().rows = None;
    assert_eq!(text(&app), "Reading…");
}

#[test]
fn fast_mode_shows_beside_the_effort_on_the_card_and_in_the_members_window() {
    let mut app = app();
    let shown = |app: &App| (tray_card(&app.agents[0], None, "").to_json().to_string(), app.members_picker().to_json().to_string());
    let (card, window) = shown(&app);
    assert!(!card.contains(r#""key":"speed""#) && !window.contains("fast"), "{card}\n{window}");
    app.agents[0].speed = Some(crate::harness::Speed::Fast);
    let (card, window) = shown(&app);
    assert!(card.contains(r#""text":"fast","key":"speed","title":"fast mode""#), "{card}");
    assert!(window.contains(r#""t":"fast""#), "{window}");
}

#[test]
fn members_picker_subtitle_keeps_billing_without_repeating_model_or_effort() {
    use crate::harness::Kind;
    let mut app = app();
    let subtitle = |app: &App| app.members_picker().to_json()["p"]["subtitle"].clone();

    app.agents[0].harness = Kind::OpenAi;
    app.agents[0].model = Some("openai/gpt-fixture".into());
    app.agents[0].effort = Some("high".into());
    assert_eq!(subtitle(&app), "@alice · plan billing");
    app.hub.api_spend.select_api(true);
    assert_eq!(subtitle(&app), "@alice · API billing");

    app.agents[0].harness = Kind::Others;
    app.agents[0].model = Some("others/endpoint/team/long-model:v1".into());
    assert_eq!(subtitle(&app), "@alice");
}

#[test]
fn tern_members_effort_buttons_click_step_and_show_the_disabled_reason() {
    let mut app = app();
    app.tern = true;
    app.panel = Some((Panel::Members, 0));
    let picker = app.members_picker().to_json();
    let preview = &picker["c"][0]["c"];
    assert_eq!(preview[0]["p"]["key"], "effort-group");
    assert_eq!(preview[1]["p"]["key"], "role-group");
    assert!(picker["p"].get("level").is_none());
    assert!(preview[0].to_string().contains("Claude Code's own"));
    let buttons = &preview[0]["c"][1];
    assert_eq!(buttons["p"]["variant"], "joined");
    let steps = buttons["c"].as_array().unwrap();
    let names: Vec<_> = steps.iter().map(|b| b["p"]["text"].as_str().unwrap()).collect();
    let tones: Vec<_> = steps.iter().map(|b| b["p"]["tone"].as_str().unwrap()).collect();
    assert_eq!(names, ["default", "low", "medium", "high", "xhigh", "max"]);
    assert_eq!(tones, ["neutral", "info", "success", "warning", "pending", "error"]);
    assert_eq!(steps[0]["p"]["on"], true);
    app.key(KeyEvent::from(KeyCode::Left));
    assert!(app.agents[0].effort.is_none());

    let event = concat!("\x1b_tsp;e;", r#"{"ev":"action","sf":"s1","id":"layer.members.member.effort-group.effort.high","act":"click"}"#, "\x1b\\");
    let fake = Fake(Default::default(), [event.as_bytes().to_vec()].into());
    let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    session.render(sf, app.view()).unwrap();
    let Some(Input::Msg(msg, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("no route for effort click") };
    assert!(matches!(&msg, Msg::SetEffort(0, step) if step == "high"));
    app.on_msg(msg);
    assert_eq!(app.agents[0].effort.as_deref(), Some("high"));
    assert_eq!(app.members_picker().to_json()["c"][0]["c"][0]["c"][1]["c"][3]["p"]["on"], true);
    for (code, want) in [(KeyCode::Left, "medium"), (KeyCode::Right, "high"), (KeyCode::Right, "xhigh"), (KeyCode::Right, "max"), (KeyCode::Right, "max")] {
        app.key(KeyEvent::from(code));
        assert_eq!(app.agents[0].effort.as_deref(), Some(want));
    }

    app.agents[0].harness = crate::harness::Kind::Others;
    app.agents[0].effort = None;
    let picker = app.members_picker().to_json();
    let effort = &picker["c"][0]["c"][0];
    let steps = effort["c"][1]["c"].as_array().unwrap();
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0]["p"]["disabled"], true);
    assert!(steps[0]["p"].get("actions").is_none());
    assert!(effort.to_string().contains("picks its own effort"));
    app.key(KeyEvent::from(KeyCode::Right));
    assert!(app.agents[0].effort.is_none());
}

#[test]
fn a_crashed_member_s_card_is_in_error_tone_and_a_stopped_one_s_muted() {
    let mut app = app();
    let card = |app: &App| tray_cards(app).remove(0);
    let dot = |app: &App| {
        let picker = app.members_picker().to_json().to_string();
        let at = picker.find(r#""id":"alice""#).unwrap();
        picker[at..].split_once(r#""dot":""#).and_then(|(_, d)| d.split_once('"')).map(|(d, _)| d.to_owned()).unwrap()
    };
    // stopped by collab or the person: muted, in the tray, the picker and
    // the terminal
    app.agents[0].status = Status::Exited;
    assert_eq!(card(&app)["p"]["tone"], "muted");
    assert_eq!(dot(&app), "muted");
    assert_eq!(crate::tui::render::dot(&app.agents[0]).1, ratatui::style::Color::DarkGray);
    // ended on its own: an error
    app.agents[0].crashed = true;
    assert_eq!(card(&app)["p"]["tone"], "error");
    assert_eq!(dot(&app), "error");
    assert_eq!(crate::tui::render::dot(&app.agents[0]).1, ratatui::style::Color::Red);
    assert!(card(&app).to_string().contains("Process exited"));
    assert_eq!(card(&app)["p"]["status"], "failed");
}

fn mixed_tray() -> App {
    let mut app = App::offline(&["idle", "first", "broken", "approval", "second"]);
    app.tern = true;
    for (a, status) in app.agents.iter_mut().zip([Status::Idle, Status::Working, Status::Working, Status::Working, Status::Working]) {
        a.status = status;
    }
    app.agent_event(2, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: "Private account fixture".into(), retry: Never });
    app.agent_event(
        3,
        AgentEvent::Ask {
            request_id: "permission".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command":"cargo fmt --check"}),
            suggestions: Value::Null,
            why: String::new(),
        },
    );
    app
}

fn tray_cards(app: &App) -> Vec<serde_json::Value> {
    app.tray("").to_json()["c"].as_array().unwrap().iter().filter(|node| node["p"]["item"] == "agent").cloned().collect()
}

fn queued_tray() -> App {
    let mut app = App::offline(&["idle", "queued-a", "working", "queued-b"]);
    app.tern = true;
    for (a, status) in app.agents.iter_mut().zip([Status::Idle, Status::NotStarted, Status::Working, Status::NotStarted]) {
        a.status = status;
    }
    app
}

#[test]
fn web_member_bar_keeps_the_members_and_board_above_the_stream() {
    let mut app = queued_tray();
    app.surface.browser = true;
    app.member_palette.insert("idle".into(), 3);
    app.agents[2].window = 200_000;
    app.agents[2].context = 140_000;
    app.agent_event(0, AgentEvent::Jobs(vec![("check".into(), "Run tests".into())]));
    app.entry("robin", None, Kind::Mine, "Check the export".into(), String::new());
    app.hub.add_task("Compare the export", "robin", None, &[], i64::MAX, &mut String::new()).unwrap();
    app.hub.add_task("Read the headers", "robin", Some(1), &[], i64::MAX, &mut String::new()).unwrap();

    let view = app.view_for_web(None, Instant::now(), &[]);
    let layer = view.regions()[2].unwrap();
    let bar = layer.child_nodes().iter().find(|node| node.props().get("role").is_some_and(|role| role == "collab.member-bar")).unwrap();
    let cards: Vec<_> = bar.child_nodes().iter().filter(|node| node.props().get("item").is_some_and(|item| item == "agent")).collect();
    assert_eq!(cards.iter().map(|card| card.props()["ref"].as_str().unwrap()).collect::<Vec<_>>(), ["idle", "queued-a", "working", "queued-b"]);
    let avatar = cards[0].child_nodes().iter().find(|node| node.kind() == "avatar").unwrap();
    assert_eq!(avatar.props()["variant"], "pixel");
    assert_eq!(avatar.props()["palette"], 3);
    let tasks = bar.child_nodes().iter().find(|node| node.kind() == "checklist").unwrap();
    let phase = &tasks.props()["phases"][0];
    assert_eq!(phase["id"], "1");
    assert_eq!(phase["items"][0]["id"], "2");
    let bar = bar.to_json().to_string();
    assert!(bar.contains(screen_role!(true, "tray.stats")) && bar.contains("Compare the export"));
    assert!(!bar.contains(screen_role!(true, "tray.peek")));
    let footer = view.regions()[0].unwrap().child_nodes().last().unwrap();
    assert_eq!(footer.props()["role"], screen_role!(true, "stream.activity"));
    assert!(footer.child_nodes().iter().any(|node| node.kind() == "background-jobs"));
    let dock = view.regions()[1].unwrap().to_json().to_string();
    assert!(dock.contains("\"key\":\"tape\""), "{dock}");
    assert!(!dock.contains("\"item\":\"job\"") && !dock.contains("\"item\":\"agent\"") && !dock.contains(screen_role!(true, "hud.todo")));
}

#[test]
fn web_member_sheet_action_never_opens_job_steps() {
    let mut app = queued_tray();
    app.surface.browser = true;
    let event = serde_json::json!({"ev":"action","sf":"s1","id":"layer.member-bar","act":"tray.sheet","value":"working/job"});
    let fake = Fake(Default::default(), vec![format!("\x1b_tsp;e;{event}\x1b\\").into_bytes()]);
    let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    session.render(sf, app.view_for_web(None, Instant::now(), &[])).unwrap();
    assert!(matches!(session.next(Some(Duration::from_millis(20))).unwrap(), Some(Input::Msg(Msg::Ignore, _))));
}

#[test]
fn web_member_bar_marks_a_plan_that_waits_for_the_person() {
    let mut app = queued_tray();
    let plan = app.entry("idle", None, Kind::Post { to_me: true }, "[plan] 1. the lexer".into(), "1. the lexer".into());
    app.entries[plan].post = 7;
    let waiting = |app: &App| -> Vec<String> {
        let bar = app.member_bar("", None).to_json();
        bar["c"].as_array().unwrap().iter().filter(|card| card["p"]["waiting"] == true).map(|card| card["p"]["ref"].as_str().unwrap().to_owned()).collect()
    };
    app.review.formal_plans.insert(7, true);
    assert_eq!(waiting(&app), ["idle"]);
    // Tern's tray keeps its cards as before
    assert!(tray_cards(&app).iter().all(|card| card["p"].get("waiting").is_none()));
    // its verdict ends the wait
    app.review.formal_plans.insert(7, false);
    assert!(waiting(&app).is_empty());
}

#[test]
fn web_member_peek_does_not_change_the_tern_frame() {
    use serde_json::json;

    let mut app = queued_tray();
    app.entry("robin", None, Kind::Mine, "Check the export".into(), String::new());
    let mut body = String::new();
    app.hub.add_task("Read the export", "robin", None, &[], i64::MAX, &mut body).unwrap();
    app.hub.write(|store| store.claim(1, "working", &mut body)).unwrap();
    app.agents[2].context = 40_000;
    app.agents[2].window = 100_000;
    app.agents[2].over.push((1, 0.25));
    app.peek = Some("idle".into());
    let now = Instant::now();
    let bytes = |view: &View<Msg>| serde_json::to_vec(&view.regions().map(|node| node.map(Node::to_json))).unwrap();
    let before = bytes(&app.view_for_tern(None, now));
    let tern = std::mem::replace(&mut app.surface.screen, ScreenState { browser: true, ..Default::default() });
    app.on_msg(Msg::MemberBarPeek { name: "working".into(), show: false });
    let view = app.view_for_web(None, now, &[]);
    let bar = view.regions()[2].unwrap().child_nodes().iter().find(|node| node.props().get("role") == Some(&json!("collab.member-bar"))).unwrap();
    let peek = bar.child_nodes().iter().find(|node| node.props().get("role") == Some(&json!(screen_role!(true, "tray.peek")))).unwrap();
    assert_eq!(peek.props()["ref"], "working");
    assert_eq!(peek.props()["detail"]["context"], json!({"limit": 100_000, "used": 40_000}));
    assert_eq!(peek.props()["detail"]["task"], json!({"id": "1", "overBudget": 0.25, "title": "Read the export"}));
    assert!(peek.child_nodes().is_empty());
    let dock = view.regions()[1].unwrap().to_json().to_string();
    assert!(!dock.contains(&format!("\"role\":\"{}\"", screen_role!(true, "tray"))), "A Web dock without jobs has no tray: {dock}");
    let web = std::mem::replace(&mut app.surface.screen, tern);
    assert_eq!(bytes(&app.view_for_tern(None, now)), before);
    let tern = std::mem::replace(&mut app.surface.screen, web);
    app.on_msg(Msg::MemberBarPeek { name: "working".into(), show: true });
    let bar = app.member_bar("", None).to_json();
    assert_eq!(bar["p"]["peek"], "working");
    app.agents[2].removed = true;
    assert!(app.member_bar("", None).props().get("peek").is_none());
    app.agents[2].removed = false;
    app.on_msg(Msg::MemberBarPeek { name: String::new(), show: false });
    assert!(!app.view_for_web(None, now, &[]).regions()[2].unwrap().to_json().to_string().contains(screen_role!(true, "tray.peek")));
    app.surface.screen = tern;
    assert_eq!(bytes(&app.view_for_tern(None, now)), before);
}

#[test]
fn web_member_context_stays_unknown_until_the_next_measurement() {
    let mut app = queued_tray();
    let member = &mut app.agents[2];
    member.harness = crate::harness::Kind::OpenAi;
    member.window = 200_000;
    member.context = 0;
    member.last_compact = true;
    app.surface.member_bar_peek = Some(("working".into(), false));
    let bar = app.member_bar("", None).to_json();
    assert!(bar.to_string().contains("compacted"));
    let context = |bar: serde_json::Value| {
        bar["c"].as_array().unwrap().iter().find(|node| node["p"]["role"] == screen_role!(true, "tray.peek")).unwrap()["p"]["detail"]["context"].clone()
    };
    assert!(context(bar).is_null());
    app.agents[2].context = 40_000;
    let bar = app.member_bar("", None).to_json();
    assert!(!bar.to_string().contains("compacted"));
    assert_eq!(context(bar), serde_json::json!({"used": 40_000, "limit": 200_000}));
}

#[test]
fn web_member_cache_says_what_a_cold_wake_re_sends() {
    let mut app = queued_tray();
    let member = &mut app.agents[2];
    member.harness = crate::harness::Kind::Claude;
    member.context = 0;
    member.cache = None;
    app.surface.member_bar_peek = Some(("working".into(), false));
    let cache = |app: &App| {
        let bar = app.member_bar("", None).to_json();
        bar["c"].as_array().unwrap().iter().find(|node| node["p"]["role"] == screen_role!(true, "tray.peek")).unwrap()["p"]["detail"]["cache"].clone()
    };
    // no context yet: nothing to re-send, no cache row
    assert!(cache(&app).is_null());
    app.agents[2].context = 96_000;
    assert_eq!(cache(&app), serde_json::json!({"state": "cold", "resend": 96_000}));
    app.agents[2].cache = Some((Instant::now(), Duration::from_secs(300)));
    let warm = cache(&app);
    assert_eq!((warm["state"].as_str(), warm["ttlSeconds"].as_u64(), warm["resend"].as_u64()), (Some("warm"), Some(300), Some(96_000)));
}

#[test]
fn tern_queued_members_keep_group_order_behind_working_members() {
    let app = queued_tray();
    let cards = tray_cards(&app);
    let expected = ["working", "idle", "queued-a", "queued-b"];
    assert_eq!(cards.iter().map(|card| card["p"]["ref"].as_str().unwrap()).collect::<Vec<_>>(), expected);
    assert_eq!(app.tape_lanes().2.iter().filter(|lane| lane.member).map(|lane| lane.key.as_str()).collect::<Vec<_>>(), expected);
    let picker = app.members_picker().to_json();
    assert_eq!(picker["p"]["scopes"].as_array().unwrap().iter().map(|scope| scope["id"].as_str().unwrap()).collect::<Vec<_>>(), expected);
    for card in &cards[2..] {
        assert_eq!(card["p"]["status"], "queued");
        assert_eq!(card["p"]["tone"], "muted");
    }
}

#[test]
fn tern_member_priority_is_stable_in_all_three_views() {
    let mut app = mixed_tray();
    let order = |app: &App| tray_cards(app).iter().map(|card| card["p"]["ref"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    let expected = ["approval", "broken", "first", "second", "idle"];
    assert_eq!(order(&app), expected);
    assert_eq!(app.tape_lanes().2.iter().filter(|lane| lane.member).map(|lane| lane.key.as_str()).collect::<Vec<_>>(), expected);
    let picker = app.members_picker().to_json();
    assert_eq!(picker["p"]["scopes"].as_array().unwrap().iter().map(|scope| scope["id"].as_str().unwrap()).collect::<Vec<_>>(), expected);
    let cards = tray_cards(&app);
    assert_eq!(cards[0]["p"]["status"], "running");
    assert_eq!(cards[0]["p"]["waiting"], true);
    assert_eq!(cards[1]["p"]["status"], "failed");
    assert!(cards[1].to_string().contains("Turn failed"));
    assert!(!cards[1].to_string().contains("Private account fixture"));

    // Ten turn ends: only first crosses a priority boundary. Its neighbours
    // keep their relative order and another frame does not move any card.
    for round in 0..10 {
        app.agents[1].works();
        assert_eq!(order(&app), expected);
        app.agents[4].doing = Some(format!("Call {round}"));
        assert_eq!(order(&app), expected);
        app.agent_event(1, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
        assert_eq!(order(&app), ["approval", "broken", "second", "idle", "first"]);
        assert_eq!(order(&app), ["approval", "broken", "second", "idle", "first"]);
    }
}

#[test]
fn tern_tray_failure_clears_after_recovery_and_does_not_treat_stop_as_failure() {
    let mut app = App::offline(&["alice"]);
    app.tern = true;
    app.agent_event(0, AgentEvent::LaunchFailed("Private path fixture".into()));
    assert!(!app.quiet());
    let cards = tray_cards(&app);
    assert_eq!(cards[0]["p"]["status"], "failed");
    assert!(cards[0].to_string().contains("Could not start"));
    assert!(!cards[0].to_string().contains("Private path fixture"));

    app.agents[0].works();
    assert_eq!(tray_cards(&app)[0]["p"]["status"], "running");
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    assert!(app.quiet());
    assert_eq!(tray_cards(&app)[0]["p"]["status"], "done");
    app.agents[0].limited = true;
    assert!(!app.quiet());
    assert!(tray_cards(&app)[0].to_string().contains("Usage limit reached"));
    app.agents[0].limited = false;
    assert!(app.quiet());
    app.agents[0].works();
    app.agents[0].stopped = true;
    app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: "interrupted".into(), retry: Never });
    assert!(app.quiet());
    assert_eq!(tray_cards(&app)[0]["p"]["status"], "done");

    // A provider may exit instead of ending the turn after /stop. The
    // runtime's crashed flag also covers that case if it still had a process.
    app.agents[0].works();
    app.agents[0].stopped = true;
    app.agent_event(0, AgentEvent::Exited);
    app.agents[0].crashed = true;
    assert_eq!(tray_cards(&app)[0]["p"]["status"], "stopped");
    assert!(app.quiet());
}

#[test]
fn tern_tray_sign_in_failure_tracks_the_active_waiter() {
    use crate::runtime::member::sign_in::Need;

    let mut app = App::offline(&["alice"]);
    app.tern = true;
    app.agents[0].status = Status::Idle;
    let (reply, _answer) = std::sync::mpsc::channel();
    app.agent_event(0, AgentEvent::LoginNeeded(Provider::Codex, Need::Missing, reply));
    assert!(tray_cards(&app)[0].to_string().contains("Sign-in required"));
    assert!(!app.quiet());
    app.remove_sign_in_waiter(0);
    assert_eq!(tray_cards(&app)[0]["p"]["status"], "done");
    assert!(app.quiet());
}

#[test]
#[ignore = "measure on a quiet core"]
fn tern_member_event_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = mixed_tray();
    app.paused = true; // no background work when the synthetic turn ends
    let n = 5_000;
    let mut pair = || {
        app.agent_event(1, AgentEvent::Text("A reply".into()));
        std::hint::black_box(app.tray(""));
        app.agent_event(1, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
        std::hint::black_box(app.tray(""));
    };
    pair();
    let (allocations, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let from = Instant::now();
    for _ in 0..n {
        pair();
    }
    let events = f64::from(2 * n);
    eprintln!(
        "{:.2} µs / {:.2} allocations / {:.2} bytes per event with tray",
        from.elapsed().as_secs_f64() * 1e6 / events,
        (crate::ALLOCS.load(Relaxed) - allocations) as f64 / events,
        (crate::ALLOC_BYTES.load(Relaxed) - bytes) as f64 / events,
    );
}

#[test]
#[ignore = "capture in a Tern pane"]
fn tern_member_priority_fixture() {
    let app = if std::env::var_os("TRAY_QUEUED_FIXTURE").is_some() {
        let mut app = queued_tray();
        app.entry("robin", None, Kind::Mine, "@working Check the tray order.".into(), String::new());
        app
    } else {
        mixed_tray()
    };
    if std::env::var_os("TRAY_TERMINAL_FIXTURE").is_some() {
        let app = TerminalApp::new(app);
        crossterm::terminal::enable_raw_mode().unwrap();
        let mut terminal = ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(std::io::stdout())).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
        std::thread::sleep(Duration::from_secs(30));
        crossterm::terminal::disable_raw_mode().unwrap();
    } else {
        let mut session = connect().expect("run in a Tern pane");
        let sf = session.open(SurfaceOptions::inline().title("Member priority").role("omp.session")).unwrap();
        session.stylesheet(sf, "collab", Some(SHEET)).unwrap();
        session.render(sf, app.view()).unwrap();
        std::thread::sleep(Duration::from_secs(30));
    }
}

/// A sign-in is offered only when one is needed:
/// signed in, neither front end's model pickers nor /spawn's usage show
/// "Continue with ChatGPT"; with none kept, or signed out, all of them do.
#[test]
fn a_sign_in_is_offered_only_when_none_lets_a_member_run() {
    use crate::harness::openai::models;
    use crate::harness::openai::oauth::{sign_in_fake, sign_out_fake};
    let home = tempfile::tempdir().unwrap();
    models::HOME.set(Some(home.path().to_owned()));
    let app = app();
    let area = ratatui::layout::Rect::new(0, 0, 160, 45);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 45)).unwrap();
    // where each shows it: tern's two pickers, the terminal's two, the
    // /spawn usage in tern's stream and in the terminal's; then whether the
    // four pickers list the plan's model
    let mut app = TerminalApp::new(app);
    let mut offered = |app: &mut TerminalApp| {
        let button = Provider::Codex.button();
        let row = "openai/gpt-6.2-sol";
        (app.app.panel, app.app.tern) = (None, false);
        app.key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
        let (mut shown, mut marks) = (Vec::new(), Vec::new());
        for json in [app.model_picker(0).to_json().to_string(), app.members_picker().to_json().to_string()] {
            shown.push(json.contains(button));
            marks.push(json.contains(row));
        }
        for panel in [None, Some(crate::app::Panel::Model(0))] {
            term.draw(|f| match panel {
                None => app.draw_members(f, area, 0),
                Some(p) => app.draw_pick(f, area, p, 0),
            })
            .unwrap();
            let text = crate::tui::buffer_text(term.backend().buffer(), false);
            shown.push(text.contains(button));
            marks.push(text.contains(row));
        }
        app.panel = None;
        app.submit("/spawn");
        let at = app.entries.len() - 1;
        assert_eq!(app.entries[at].topic, "spawn models");
        shown.push(app.node(at, false, true).to_json().to_string().contains(button));
        let (lines, _) = app.special_lines(at, &app.entries[at], false, 8, 150).unwrap();
        shown.push(lines.iter().any(|l| l.to_string().contains(button)));
        shown.extend(marks);
        shown
    };
    // the button where no model of the plan is listed, the model where no
    // button: a sign-in lists the plan's models, a sign-out takes them
    let want = |button: bool| [[button; 6].as_slice(), &[!button; 4]].concat();
    assert_eq!(offered(&mut app), want(true), "none kept");
    sign_in_fake(home.path());
    let keep = || {
        let sol = models::Model {
            slug: "gpt-6.2-sol".into(),
            display_name: "GPT-6.2 Sol".into(),
            window: None,
            priority: None,
            tiers: None,
            effort_updates: Some(false),
        };
        std::fs::write(home.path().join(models::FILE), serde_json::to_vec(&[sol]).unwrap()).unwrap();
    };
    keep();
    assert_eq!(offered(&mut app), want(false), "signed in");
    sign_out_fake(home.path(), true);
    assert_eq!(offered(&mut app), want(true), "signed out");
    // a list left behind with no sign-in shows no row
    keep();
    assert_eq!(offered(&mut app), want(true), "list left, signed out");
}

fn waiting_member_app() -> App {
    let mut app = App::offline(&["alice", "bob"]);
    app.agents[0].harness = crate::harness::Kind::OpenAi;
    app.agents[0].status = Status::Working;
    app.agents[0].since = Some(Instant::now() - Duration::from_secs(21));
    app.entry("robin", None, Kind::Mine, "@alice Review the test.".into(), String::new());
    app
}

#[test]
fn waiting_member_timer_starts_at_the_threshold_and_keeps_normal_activity() {
    use crate::app::wait_redraw;
    use crate::runtime::member::RequestState;
    let mut app = waiting_member_app();
    let now = Instant::now();
    let at = |s| now + Duration::from_secs(s);
    for (state, label) in [
        (RequestState::Response, "Waiting for response"),
        (RequestState::FirstEvent, "Waiting for first event"),
        (RequestState::Progress, "No progress for 21s"),
    ] {
        app.agents[0].request_state = Some((now, state));
        assert_eq!(screen_activity(&app.agents[0]), "thinking");
        for s in 0..20 {
            assert_eq!(wait_redraw(&app.agents, at(s), at(s)), Some(Duration::from_secs(20 - s)));
        }
        app.agents[0].request_state = Some((now - Duration::from_secs(21), state));
        assert_eq!(screen_activity(&app.agents[0]), label);
        assert_eq!(activity(&app.agents[0]), "thinking");
    }
    assert_eq!(wait_redraw(&app.agents, now, now), Some(Duration::from_secs(1)));
    app.agents[0].request_state = Some((now - Duration::from_secs(21), RequestState::FirstEvent));
    assert_eq!(screen_activity(&app.agents[0]), "Waiting for first event");
    app.agent_event(0, AgentEvent::RequestState(RequestState::Progress));
    assert_eq!(screen_activity(&app.agents[0]), "thinking");
    app.agent_event(0, AgentEvent::Delta("Checking".into()));
    assert_eq!(screen_activity(&app.agents[0]), "thinking");
    app.agent_event(0, AgentEvent::TurnEnd { cost: None, window: 0, is_error: false, error: String::new(), retry: Never });
    assert!(app.agents[0].request_state.is_none());
    assert!(wait_redraw(&app.agents, now, now).is_none());
}

#[test]
fn a_request_state_draws_only_when_it_changes_the_wait_label() {
    use crate::runtime::member::RequestState;
    let mut app = waiting_member_app();
    let state = |state| Ev::Agent(0, AgentEvent::RequestState(state));
    let now = Instant::now();
    // a label a stall shows goes with the first tick; the ticks after it keep "thinking"
    for stalled in [RequestState::Response, RequestState::FirstEvent, RequestState::Progress] {
        app.agents[0].request_state = Some((now - Duration::from_secs(21), stalled));
        assert!(app.handle_drawn(state(RequestState::Progress)));
        for _ in 0..100 {
            assert!(!app.handle_drawn(state(RequestState::Progress)));
        }
        assert_eq!(screen_activity(&app.agents[0]), "thinking");
    }
    // a fresh wait shows the same label as progress
    assert!(!app.handle_drawn(state(RequestState::Response)));
    // a retry counts down
    assert!(app.handle_drawn(state(RequestState::Retry { status: Some(429), next: 1, limit: 2, until: now + Duration::from_secs(18) })));
    assert!(app.handle_drawn(state(RequestState::Progress)));
    // any other event can change the screen
    assert!(app.handle_drawn(Ev::Agent(0, AgentEvent::Delta("Checking".into()))));
    assert!(app.handle_drawn(Ev::Agent(0, AgentEvent::Thinking("**Check**".into()))));
    assert!(app.handle_drawn(Ev::Redraw));
}

#[cfg(unix)]
#[test]
fn waiting_member_fake_retry_is_screen_only_and_omits_response_secrets() {
    use crate::harness::openai::turn::tests::{RETRY_FIXTURE_SECRETS, fake_busy_retry};
    let mut app = TerminalApp::new(waiting_member_app());
    let event = fake_busy_retry();
    let entries = app.entries.len();
    let (tx, rx) = std::sync::mpsc::channel();
    app.hub.set_listener(tx);
    app.agent_event(0, event);
    app.publish();
    assert_eq!(activity(&app.agents[0]), "thinking");
    assert_eq!(app.entries.len(), entries);
    assert!(rx.try_recv().is_err());
    assert!(app.agents[0].queue.is_empty());

    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let terminal = super::super::super::buffer_text(term.backend().buffer(), false);
    app.tern = true;
    let tern = app.view().regions().into_iter().flatten().map(|n| n.to_json().to_string()).collect::<Vec<_>>().join("\n");
    for screen in [tern, terminal] {
        assert!(screen.contains("503 · retry 1/3 in 1s"), "{screen}");
        for secret in RETRY_FIXTURE_SECRETS {
            assert!(!screen.contains(secret));
        }
    }
}

#[test]
#[ignore = "run in a Tern pane or a terminal pane"]
fn waiting_member_fixture() {
    use crate::runtime::member::RequestState;
    let mut app = TerminalApp::new(waiting_member_app());
    app.tern = std::env::var_os("WAIT_TERMINAL").is_none();
    let now = Instant::now();
    match std::env::var("WAIT_SCENE").as_deref() {
        Ok("retry") => {
            app.agent_event(0, AgentEvent::RequestState(RequestState::Retry { status: Some(429), next: 1, limit: 2, until: now + Duration::from_secs(18) }))
        }
        Ok("recovered") => app.agent_event(0, AgentEvent::Delta("The test covers the empty input.".into())),
        _ => app.agents[0].request_state = Some((now - Duration::from_secs(21), RequestState::Response)),
    }
    if app.tern {
        let mut session = connect().expect("run in a Tern pane");
        let sf = session.open(SurfaceOptions::inline().title("Request progress").role("omp.session")).unwrap();
        session.stylesheet(sf, "collab", Some(SHEET)).unwrap();
        for _ in 0..8 {
            session.render(sf, app.view()).unwrap();
            let _ = session.next(Some(Duration::from_secs(1)));
        }
        std::thread::sleep(Duration::from_secs(5));
    } else {
        let mut term = ratatui::init();
        for _ in 0..12 {
            term.draw(|f| app.draw(f)).unwrap();
            std::thread::sleep(Duration::from_secs(1));
        }
        ratatui::restore();
    }
}

#[test]
#[ignore = "measure one path at a time on a quiet core"]
fn waiting_member_cost() {
    use std::sync::atomic::Ordering::Relaxed;

    let mut app = TerminalApp::offline(&["alice", "bob"]);
    let mode = std::env::var("WAIT_COST").unwrap_or_default();
    app.tern = mode == "tern";
    app.agents[0].status = Status::Working;
    app.agents[0].since = Some(Instant::now() - Duration::from_secs(21));
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    let mut step = || match mode.as_str() {
        "tern" => {
            std::hint::black_box(app.view());
        }
        "terminal" => {
            std::hint::black_box(terminal.draw(|f| app.draw(f)).unwrap());
        }
        _ => app.agent_event(0, AgentEvent::Thinking("Check the fixture.".into())),
    };
    step();
    let (a, b) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    let n = 3_000;
    for _ in 0..n {
        step();
    }
    let n = f64::from(n);
    eprintln!(
        "{:.2} µs / {:.2} allocations / {:.2} bytes per iteration",
        start.elapsed().as_secs_f64() * 1e6 / n,
        (crate::ALLOCS.load(Relaxed) - a) as f64 / n,
        (crate::ALLOC_BYTES.load(Relaxed) - b) as f64 / n,
    );
}

/// A model on one of the user's endpoints is marked by the endpoint's
/// initials, the same in both pickers; the providers keep their logos.
#[test]
fn both_model_pickers_mark_an_endpoints_models_by_its_name() {
    use crate::harness::others::{endpoint, fake};
    let home = tempfile::tempdir().unwrap();
    let names = ["workstation-ollama-lab-models-32", "b"];
    let list = r#"{"data":[{"id":"team/tool:1"},{"id":"coder"}]}"#;
    let (url, _, server) = fake::serve(names.iter().map(|_| fake::json_reply(200, list)).collect());
    for name in names {
        endpoint::add(home.path(), name, &url, "fake-mark-key".into(), &std::sync::atomic::AtomicBool::new(false)).unwrap();
    }
    server.join().unwrap();
    let mut app = app();
    app.read_others(home.path());
    for picker in [app.model_picker(0), app.members_picker()] {
        let view = picker.to_json();
        let marks: std::collections::BTreeMap<_, _> =
            view["p"]["items"].as_array().unwrap().iter().map(|row| (row["id"].as_str().unwrap().to_owned(), row["mark"].clone())).collect();
        for name in names {
            for id in ["team/tool:1", "coder"] {
                assert_eq!(marks[&endpoint::member_model(name, id)], serde_json::json!({ "text": name, "seed": name }), "{name}/{id}");
            }
        }
        let claude = marks.iter().find(|(id, _)| crate::harness::Kind::of(Some(id)) == crate::harness::Kind::Claude && *id != "default");
        assert_eq!(claude.unwrap().1["icon"], "provider:anthropic", "{marks:?}");
    }
}

#[test]
fn both_model_pickers_warn_when_default_changes_an_others_endpoint() {
    let mut app = app();
    app.agents[0].model = Some("others/a/team/model:v1".into());
    app.agents[0].harness = crate::harness::Kind::Others;
    for (default, moves) in [("others/a/team/model:v2", false), ("others/b/team/model:v1", true)] {
        app.opts.model = Some(default.into());
        for picker in [app.model_picker(0), app.members_picker()] {
            let view = picker.to_json();
            let row = view["p"]["items"].as_array().unwrap().iter().find(|row| row["id"] == "default").unwrap();
            let detail = row["detail"].as_str().unwrap();
            assert!(detail.contains(default), "{row}");
            assert_eq!(detail.starts_with("Starts a new conversation: the current one stays with a."), moves, "{row}");
            assert_eq!(row["title"].as_str(), moves.then_some(detail), "{row}");
        }
    }
}
