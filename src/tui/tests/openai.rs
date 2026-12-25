use super::*;
use crate::app::model_picker::ExternalError;

#[test]
fn antigravity_model_picker_uses_the_cached_catalog_and_current_mode() {
    let mut app = app();
    let model = "google/gemini-4-hydrogen";
    app.agents[0].harness = harness::Kind::Antigravity;
    app.agents[0].model = Some(model.into());
    app.opts.permission_mode = Some("bypassPermissions".into());
    let job = Arc::new(AtomicBool::new(false));
    app.picker.external_job = Some(job.clone());
    app.handle(Ev::ExternalModels(job, Ok(vec![model.into()])));
    app.panel = Some((Panel::Model(0), app.picker_at(model)));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    let (tx, rx) = mpsc::channel();
    app.tx = Some(tx);
    for _ in 0..2 {
        term.draw(|f| app.draw(f)).unwrap();
        assert_eq!(app.picker_models().filter(|(m, _)| m == model).count(), 1);
        assert!(app.picker.external_job.is_none());
        assert!(rx.try_recv().is_err());
    }
    assert!(app.model_picker_hint(0).contains("permissions: default"));
    app.opts.permission_mode = Some("acceptEdits".into());
    assert!(app.model_picker_hint(0).contains("permissions: accept-edits"));
    let job = Arc::new(AtomicBool::new(false));
    app.picker.external_job = Some(job.clone());
    app.interrupt(&["all".into()]);
    assert!(job.load(Ordering::Acquire));
    app.handle(Ev::ExternalModels(job, Ok(vec![model.into()])));
    assert!(app.picker_models().any(|(m, label)| m == model_picker::EXTERNAL_STATUS && label.ends_with("stopped")));
}

#[test]
fn antigravity_catalog_completion_keeps_the_terminal_selection_by_model() {
    let current = "google/fixture-current";
    let next = "google/fixture-next";
    for panel in [Panel::Model(0), Panel::Members] {
        for keep in [true, false] {
            let mut app = app();
            app.agents[0].harness = harness::Kind::Antigravity;
            app.agents[0].model = Some(current.into());
            app.picker.external_models = Some(vec![current.into(), next.into()]);
            let job = Arc::new(AtomicBool::new(false));
            app.picker.external_job = Some(job.clone());
            app.panel = Some((panel, app.picker_at(current)));
            app.key(KeyEvent::from(KeyCode::Down));
            assert!(app.panel == Some((panel, app.picker_at(next))));
            let mut refreshed = vec!["google/fixture-added".into(), current.into()];
            if keep {
                refreshed.insert(0, next.into());
            }
            app.handle(Ev::ExternalModels(job, Ok(refreshed)));
            let expected = if keep { next } else { current };
            assert!(app.panel == Some((panel, app.picker_at(expected))));
            app.key(KeyEvent::from(KeyCode::Enter));
            assert_eq!(app.agents[0].model.as_deref(), Some(expected));
        }
    }
}

#[cfg(not(windows))]
#[test]
fn antigravity_unchanged_and_failed_refreshes_keep_rows_and_selection() {
    let first = "google/gemini-4-hydrogen";
    let second = "google/fixture-pro";
    for panel in [Panel::Model(0), Panel::Members] {
        let mut app = app();
        app.picker.external_models = Some(vec![first.into(), second.into()]);
        let job = Arc::new(AtomicBool::new(false));
        app.picker.external_job = Some(job.clone());
        app.panel = Some((panel, app.picker_at(second)));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 30)).unwrap();
        let before = term.draw(|f| app.draw(f)).unwrap().buffer.clone();
        assert!(!app.picker_models().any(|(m, _)| m == model_picker::EXTERNAL_STATUS));

        // An unchanged refresh moves zero cells and keeps the selected row.
        app.handle(Ev::ExternalModels(job, Ok(vec![first.into(), second.into()])));
        let after = term.draw(|f| app.draw(f)).unwrap().buffer.clone();
        assert_eq!(before, after);
        assert!(app.panel == Some((panel, app.picker_at(second))));

        // A timed-out or failed refresh keeps the previous models and selection. A notice, not a row, says why.
        for (err, technical) in [(ExternalError::TimedOut, "model query · timed out"), (ExternalError::NoList, "model query · no model list")] {
            let job = Arc::new(AtomicBool::new(false));
            app.picker.external_job = Some(job.clone());
            app.handle(Ev::ExternalModels(job, Err(err)));
            let rows: Vec<_> = app.picker_models().collect();
            assert!(rows.iter().any(|(m, _)| m == first) && rows.iter().any(|(m, _)| m == second), "{rows:?}");
            assert!(!rows.iter().any(|(m, _)| m == model_picker::EXTERNAL_STATUS), "{rows:?}");
            assert!(app.panel == Some((panel, app.picker_at(second))));
            let screen = buffer_text(term.draw(|f| app.draw(f)).unwrap().buffer, false);
            assert!(screen.contains("Collab could not read Antigravity's models") && screen.contains(technical), "{screen}");
            // a click on a row still switches to the model written there
            let y = screen.lines().position(|line| line.contains(second)).unwrap() as u16;
            let x = screen.lines().nth(y.into()).unwrap().chars().take_while(|&c| c != 'g').count() as u16;
            let clicked = app.hit_at(ratatui::layout::Position { x, y });
            assert!(matches!(clicked, Some(tsp::Msg::Model(m) | tsp::Msg::SetModel(_, m)) if m == second), "{screen}");
        }

        // A later successful refresh clears the notice again.
        let job = Arc::new(AtomicBool::new(false));
        app.picker.external_job = Some(job.clone());
        app.handle(Ev::ExternalModels(job, Ok(vec![first.into(), second.into()])));
        assert!(app.models_notice().is_none());
        assert_eq!(&before, term.draw(|f| app.draw(f)).unwrap().buffer);
    }
}

#[test]
fn opening_the_model_list_again_reads_it_again_after_each_failure() {
    for error in [ExternalError::TimedOut, ExternalError::NoList, ExternalError::NotStarted] {
        for (members, read_before) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut app = app();
            let (tx, rx) = mpsc::channel();
            app.tx = Some(tx);
            let kept = "google/gemini-4-hydrogen";
            app.picker.external_models = read_before.then(|| vec![kept.into()]);
            if read_before {
                app.agents[0].model = Some(kept.into());
            }
            app.picker.external_error = Some(error);
            assert!(app.models_notice().is_some());
            if members {
                app.panel = app.open_models();
            } else {
                app.model("@alice");
            }
            // the old failure is gone while the new query runs
            assert!(app.picker.external_job.is_some() && app.models_notice().is_none());
            assert!(app.picker_models().any(|(m, l)| m == model_picker::EXTERNAL_STATUS && l == "Antigravity: reading models…"));
            // models read before stay, and the member's own stays selected
            assert_eq!(app.picker_models().any(|(m, _)| m == kept), read_before);
            if read_before && !members {
                assert!(app.panel == Some((Panel::Model(0), app.picker_at(kept))));
            }
            assert!(matches!(rx.recv_timeout(Duration::from_secs(2)), Ok(Ev::ExternalModels(..))));
        }
    }
}

#[test]
fn a_model_list_failure_reads_whole_on_a_narrow_terminal() {
    for panel in [Panel::Model(0), Panel::Members] {
        for width in [60, 80, 100] {
            let mut app = app();
            app.picker.external_error = Some(ExternalError::NoList);
            app.panel = Some((panel, 0));
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 40)).unwrap();
            let screen = buffer_text(term.draw(|f| app.draw(f)).unwrap().buffer, false);
            let words = screen.split(|c: char| c.is_whitespace() || c == '│').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
            assert!(words.contains("Run `agy` in a terminal to check that it works, then open this list again."), "{screen}");
            assert!(words.contains("model query · no model list"), "{screen}");
        }
    }
}

#[cfg(unix)]
#[test]
fn startup_preloads_antigravity_catalog_without_blocking_and_obeys_stop_and_close() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let write_script = |name: &str, body: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    };

    // Missing agy is silent on the stream and shows the exact status row in the picker.
    let mut missing = app();
    let (tx, rx) = mpsc::channel();
    missing.tx = Some(tx);
    let entries_before = missing.entries.len();
    missing.query_external_models_with(dir.path().join("missing-agy").into_os_string().into());
    let ev = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    missing.handle(ev);
    assert_eq!(missing.entries.len(), entries_before);
    assert!(missing.picker_models().any(|(m, l)| m == model_picker::EXTERNAL_STATUS && l == "Antigravity: agy is not installed"));

    // A slow startup query does not block, shows "reading models…" if opened early, and stops on begin_close.
    let marker = dir.path().join("running");
    let slow = write_script("agy-slow", &format!("#!/bin/sh\ntouch '{}'\nexec sleep 60\n", marker.display()));
    let mut early = app();
    let (hub, server) = crate::runtime::server::start(&early.paths).unwrap();
    early.hub = hub;
    let (tx, rx) = mpsc::channel();
    early.tx = Some(tx);
    early.query_external_models_with(slow.into_os_string().into());
    let startup_job = early.picker.external_job.clone().unwrap();
    early.model("@alice");
    assert!(Arc::ptr_eq(early.picker.external_job.as_ref().unwrap(), &startup_job));
    assert!(early.picker_models().any(|(m, l)| m == model_picker::EXTERNAL_STATUS && l == "Antigravity: reading models…"));
    let until = Instant::now() + Duration::from_secs(3);
    while !marker.is_file() {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(10));
    }
    let closing = early.begin_close(server).unwrap();
    assert!(startup_job.load(Ordering::Acquire));
    closing.wait().unwrap();
    let ev = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    early.handle(ev);

    // Preloaded at startup: the very first picker frame has the Google rows even while a refresh runs.
    let fast = write_script("agy-fast", &format!("#!/bin/sh\ncat <<'EOF'\n{}EOF\n", include_str!("../../../tests/fixtures/agy-models.tsv")));
    let mut ready = app();
    let (tx, rx) = mpsc::channel();
    ready.tx = Some(tx);
    ready.query_external_models_with(fast.into_os_string().into());
    ready.handle(rx.recv_timeout(Duration::from_secs(2)).unwrap());
    assert!(ready.panel.is_none());

    // Replace with a slow refresh and open /model: frame 0 already renders the preloaded Google rows.
    let marker2 = dir.path().join("refreshing");
    let slow_refresh = write_script("agy-refresh", &format!("#!/bin/sh\ntouch '{}'\nexec sleep 60\n", marker2.display()));
    ready.query_external_models_with(slow_refresh.into_os_string().into());
    ready.panel = Some((Panel::Model(0), 0));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 30)).unwrap();
    let first_frame = buffer_text(term.draw(|f| ready.draw(f)).unwrap().buffer, false);
    assert!(first_frame.contains("google/gemini-4-hydrogen") && first_frame.contains("google/fixture-pro"), "{first_frame}");
    assert!(!first_frame.contains("reading models"), "{first_frame}");

    // /stop cancels the in-flight refresh without wiping the preloaded Google list.
    ready.stop_named(&["all".into()]);
    ready.handle(rx.recv_timeout(Duration::from_secs(2)).unwrap());
    let rows: Vec<_> = ready.picker_models().collect();
    assert!(rows.iter().any(|(m, _)| m == "google/gemini-4-hydrogen") && rows.iter().any(|(m, _)| m == "google/fixture-pro"));
    assert!(rows.contains(&(model_picker::EXTERNAL_STATUS.into(), "Antigravity: model query stopped".into())));
}

#[test]
fn a_listed_openai_model_moves_a_member_to_openai_and_keeps_it_there() {
    // native/<slug> was kept as <slug>, which is Claude's
    use harness::openai::models::{self, Model};
    let home = tempfile::tempdir().unwrap();
    let sol = Model {
        slug: "gpt-6.2-sol".into(),
        display_name: "GPT-6.2 Sol".into(),
        window: Some(500_000),
        priority: None,
        tiers: None,
        effort_updates: Some(false),
    };
    // signed in here, whatever this machine's sign-in is
    harness::openai::oauth::sign_in_fake(home.path());
    std::fs::write(home.path().join(models::FILE), serde_json::to_vec(&[sol]).unwrap()).unwrap();
    models::HOME.set(Some(home.path().to_owned()));
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["ann"]);
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    app.paths.make_data().unwrap();
    let openai = |app: &App, i: usize| (app.agents[i].harness, app.agents[i].model.clone());
    let on_sol = (harness::Kind::OpenAi, Some("openai/gpt-6.2-sol".to_owned()));
    // /model, as the Members window and tern's picker do
    app.submit("/model @ann openai/gpt-6.2-sol");
    assert_eq!(openai(&app, 0), on_sol);
    assert!(app.entries.last().unwrap().text.contains("now runs on openai/gpt-6.2-sol"), "{}", app.entries.last().unwrap().text);
    // a new member on it, as Pilot B spawns one; the old prefix typed is
    // kept as the new one
    app.submit("/spawn bob native/gpt-6.2-sol");
    assert_eq!(openai(&app, 1), on_sol);
    // the next start finds both on it: its program by the kept model
    for n in ["ann", "bob"] {
        let kept = app.paths.picks(n).0;
        assert_eq!((harness::Kind::of(kept.as_deref()), kept), on_sol, "{n}");
    }
    // a slug the plan does not list, or no slug, is no model
    app.submit("/spawn carol openai/gpt-unlisted");
    app.submit("/spawn carol openai/");
    app.submit("/model @ann openai/gpt-unlisted");
    assert_eq!((app.agents.len(), openai(&app, 0)), (2, on_sol));
    // the usage line names the listed one, not any openai/…
    app.submit("/spawn");
    let usage = &app.entries.last().unwrap().text;
    assert!(usage.contains("openai/gpt-6.2-sol") && !usage.contains("openai/…") && !usage.contains("native/"), "{usage}");
    models::HOME.set(None);
}

/// A codex member moved to OpenAI goes on with its
/// thread; back on codex, on its next move to OpenAI its old OpenAI rows
/// move to a name of their own first, none removed.
#[test]
fn a_codex_thread_moves_to_openai_and_back() {
    use harness::openai::models::{self, Model};
    let home = tempfile::tempdir().unwrap();
    let sol = Model {
        slug: "gpt-6.2-sol".into(),
        display_name: "GPT-6.2 Sol".into(),
        window: Some(500_000),
        priority: None,
        tiers: None,
        effort_updates: Some(false),
    };
    harness::openai::oauth::sign_in_fake(home.path());
    std::fs::write(home.path().join(models::FILE), serde_json::to_vec(&[sol]).unwrap()).unwrap();
    models::HOME.set(Some(home.path().to_owned()));
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["ann"]);
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    app.paths.make_data().unwrap();
    // a pick kept from the wrapper, which /model offers no more
    let codex = |app: &mut App| {
        (app.agents[0].model, app.agents[0].harness) = (Some("codex/gpt-6.2-astra".into()), harness::Kind::Wrapper);
        app.keep_picks();
    };
    codex(&mut app);
    (app.agents[0].session, app.agents[0].origin) = (Some("t1".into()), Some("joined".into()));
    app.hub.write(|s| s.save_session("ann", "t1", Some("joined"))).unwrap();
    // working: refused, nothing moves
    app.agents[0].status = Status::Working;
    app.submit("/model @ann openai/gpt-6.2-sol");
    assert_eq!(app.agents[0].harness, harness::Kind::Wrapper);
    app.agents[0].status = Status::NotStarted;
    app.submit("/model @ann openai/gpt-6.2-sol");
    let a = &app.agents[0];
    assert_eq!((a.harness, a.session.as_deref(), a.origin.as_deref()), (harness::Kind::OpenAi, Some("t1"), Some("joined")));
    assert_eq!(app.hub.read(|s| s.saved_session("ann")).unwrap(), Some(("t1".into(), Some("joined".into()))));
    assert_eq!(app.entries.last().unwrap().text, "@ann now runs on openai/gpt-6.2-sol; it goes on with its codex thread");
    // its OpenAI turns, as a start reads them from the thread and adds
    let item = serde_json::value::RawValue::from_string(r#"{"type":"message","role":"user"}"#.into()).unwrap();
    app.hub.write(|s| s.items_add("t1", &[item.clone(), item])).unwrap();
    app.hub.write(|s| s.prompt_set("t1", "you are @ann", None)).unwrap();
    codex(&mut app);
    // nothing moves yet: a cut here leaves a member on codex or on OpenAI,
    // each with its own conversation
    let mut left = Vec::new();
    app.hub.read(|s| s.items_of("t1", &mut left)).unwrap();
    assert_eq!(left.len(), 2);
    assert_eq!(app.paths.picks("ann").0.as_deref(), Some("codex/gpt-6.2-astra"));
    // on the next move to OpenAI they move aside first: none left under the
    // thread's name, all under the new one; its model kept
    app.submit("/model @ann openai/gpt-6.2-sol");
    left.clear();
    app.hub.read(|s| s.items_of("t1", &mut left)).unwrap();
    assert!(left.is_empty() && app.hub.read(|s| s.prompt_of("t1")).unwrap().is_none());
    let moved = app.hub.read(|s| s.archived_items("t1")).unwrap();
    assert!(matches!(moved.as_slice(), [(name, 2)] if name.starts_with("t1~openai-")), "{moved:?}");
    assert_eq!(app.paths.picks("ann").0.as_deref(), Some("openai/gpt-6.2-sol"));
    // a model it cannot keep for the next start is said, not hidden
    let picks = app.paths.data.join("models");
    assert!(picks.exists(), "the picks file is not named models");
    std::fs::remove_file(&picks).unwrap();
    std::fs::create_dir(&picks).unwrap();
    app.submit("/model @ann default");
    assert!(app.entries.last().unwrap().text.starts_with("could not keep @ann's model for the next start"), "{}", app.entries.last().unwrap().text);
    std::fs::remove_dir(&picks).unwrap();
    // the old name is the new one's: it stays, its session too
    app.submit("/model @ann openai/gpt-6.2-sol");
    app.agents[0].session = Some("native-1".into());
    app.submit("/model @ann openai/gpt-6.2-sol");
    let a = &app.agents[0];
    assert_eq!((a.harness, a.model.as_deref(), a.session.as_deref()), (harness::Kind::OpenAi, Some("openai/gpt-6.2-sol"), Some("native-1")));
    models::HOME.set(None);
}

/// `--model` is kept as the pick of each member with none, as /model
/// keeps one: a start without it runs them on the same platform, not on
/// Claude Code. A member's own pick stays.
#[test]
fn a_start_model_is_kept_for_the_next_start() {
    use harness::Kind::{Antigravity, Claude, OpenAi};
    let dir = tempfile::tempdir().unwrap();
    let paths = || Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    paths().make_data().unwrap();
    paths().keep_picks(std::iter::once(("ann", Some("opus"), None))).unwrap();
    let hub = App::offline(&["ann"]).hub.clone();
    hub.write(|s| s.save_session("gem", "s-gem", None)).unwrap();
    // a start as `run`'s: each member as the disk and the database keep it
    let start = |model: Option<&str>| {
        let mut app = App::offline(&["ann", "gem"]);
        (app.paths, app.hub) = (paths(), hub.clone());
        app.opts.model = model.map(str::to_owned);
        app.agents = ["ann", "gem"].map(|n| super::kept_agent(&app.paths, &app.hub, &app.opts, harness::provider::Route::Plan, n).0).into();
        app.keep_start_model();
        app
    };
    let on = |app: &App| app.agents.iter().map(|a| (a.harness, a.model.clone().unwrap_or_default(), a.session.clone())).collect::<Vec<_>>();
    let gem = |kind, model: &str| (kind, model.to_owned(), Some("s-gem".to_owned()));
    let mut app = start(Some("google/gemini-4-hydrogen"));
    let expected = vec![(Claude, "opus".to_owned(), None), gem(Antigravity, "google/gemini-4-hydrogen")];
    assert_eq!(on(&app), expected);
    // an /effort after keeps the model with it
    app.agents[1].effort = Some("low".into());
    app.keep_picks();
    assert_eq!(std::fs::read_to_string(dir.path().join(".collab/models")).unwrap(), "ann opus -\ngem google/gemini-4-hydrogen low\n");
    // a start without --model: the same platform and session
    let mut app = start(None);
    assert_eq!(on(&app), expected);
    // the start it asks for, once; one that cannot start stops with the
    // reason, on its own platform
    let tried = |app: &mut App, kind, model: &str| {
        agents::STARTS.take();
        app.tell(1, 0, "go on".into());
        let starts = agents::STARTS.take();
        assert_eq!(starts, [(kind, Some(model.to_owned()), Some("s-gem".to_owned()))]);
        let said = &app.entries.last().unwrap().text;
        assert!(said.contains(&format!("could not reach @gem: a unit test starts no {kind:?} member")), "{said}");
        assert!(app.agents[1].status == Status::NotStarted);
    };
    tried(&mut app, Antigravity, "google/gemini-4-hydrogen");
    assert_eq!(on(&app), expected);
    // a later --model leaves the kept picks alone
    assert_eq!(on(&start(Some("openai/gpt-6.2-sol"))), expected);
    // OpenAI the same
    std::fs::remove_file(dir.path().join(".collab/models")).unwrap();
    start(Some("openai/gpt-6.2-sol"));
    let mut app = start(None);
    assert_eq!(on(&app), [(OpenAi, "openai/gpt-6.2-sol".to_owned(), None), gem(OpenAi, "openai/gpt-6.2-sol")]);
    tried(&mut app, OpenAi, "openai/gpt-6.2-sol");
}

/// At a start, each member on the
/// codex wrapper, its own model or the group's (`--model`, given again
/// at each start), runs on OpenAI with its thread, signed out too; what
/// waits for it stays. Each start here is a new screen on the picks the
/// disk keeps. Not kept: none moves, nor starts. Once: a cut before the
/// picks are kept moves them again with no second archive, and a start
/// after they are puts none of the new OpenAI turns aside.
#[test]
fn a_wrapper_member_moves_to_openai_at_a_start_once() {
    use harness::Kind::{Claude, OpenAi, Wrapper};
    let home = tempfile::tempdir().unwrap();
    // signed out: no plan's list
    harness::openai::models::HOME.set(Some(home.path().to_owned()));
    let dir = tempfile::tempdir().unwrap();
    let paths = || Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    paths().make_data().unwrap();
    // the old picks file, its openai/ the wrapper's; a cut
    // before the new one is kept leaves it alone
    let wrapper = || {
        let _ = std::fs::remove_file(dir.path().join(".collab/models"));
        std::fs::write(dir.path().join(".collab/picks"), "ann openai/gpt-6.2-astra -\ncarol opus -\n").unwrap();
    };
    wrapper();
    let first = App::offline(&["ann"]);
    let hub = first.hub.clone();
    // a start as `run`'s: the kept picks, `--model` the wrapper's; ann and
    // bob have codex threads, dan none
    let start = || {
        let mut app = App::offline(&["ann", "bob", "carol", "dan"]);
        (app.paths, app.hub) = (paths(), hub.clone());
        app.opts.model = Some("codex/gpt-6.2-sol".into());
        (app.agents[0].session, app.agents[1].session) = (Some("t1".into()), Some("t2".into()));
        for a in &mut app.app.agents {
            super::kept_pick(a, &app.app.paths, app.app.opts.model.as_deref());
        }
        app
    };
    let on_wrapper = |app: &App| assert_eq!(app.agents.iter().map(|a| a.harness).collect::<Vec<_>>(), [Wrapper, Wrapper, Claude, Wrapper]);
    // ann's OpenAI turns from before it went back to codex
    let item = serde_json::value::RawValue::from_string(r#"{"type":"message","role":"user"}"#.into()).unwrap();
    hub.write(|s| s.items_add("t1", &[item.clone(), item.clone()])).unwrap();
    let archives = |thread: &str| hub.read(|s| s.archived_items(thread)).unwrap();
    let items = |thread: &str| {
        let mut out = Vec::new();
        hub.read(|s| s.items_of(thread, &mut out)).unwrap();
        out.len()
    };
    let moved = |app: &App| {
        let [ann, bob, carol, dan] = &app.agents[..] else { unreachable!() };
        assert_eq!((ann.harness, ann.model.as_deref(), ann.session.as_deref()), (OpenAi, Some("openai/gpt-6.2-astra"), Some("t1")));
        // the group's model, its thread: the OpenAI one becomes its own
        assert_eq!((bob.harness, bob.model.as_deref(), bob.session.as_deref()), (OpenAi, Some("openai/gpt-6.2-sol"), Some("t2")));
        assert_eq!((carol.harness, carol.model.as_deref()), (Claude, Some("opus")));
        // never on the wrapper: it follows the group's model
        assert_eq!((dan.harness, dan.model.as_deref()), (OpenAi, None));
        assert_eq!(app.opts.model.as_deref(), Some("openai/gpt-6.2-sol"));
        let kept = paths();
        assert_eq!(
            [kept.picks("ann").0, kept.picks("bob").0, kept.picks("dan").0],
            [Some("openai/gpt-6.2-astra".into()), Some("openai/gpt-6.2-sol".into()), None]
        );
        assert_eq!(items("t1"), 0);
        let aside = archives("t1");
        assert!(matches!(aside.as_slice(), [(_, 2)]), "{aside:?}");
    };
    let wrapper_lines = |app: &App| app.entries.iter().filter(|e| e.text.contains("ran on the codex wrapper. It now runs")).count();

    // the old OpenAI turns cannot be put aside: ann and bob stay on the
    // wrapper, which starts not, bob on its own model, kept; dan moves
    hub.write(|s| s.exec("DROP TABLE openai_web")).unwrap();
    let mut app = start();
    app.move_to_openai();
    let a = &app.agents;
    assert_eq!(
        [(a[0].harness, a[0].model.as_deref()), (a[1].harness, a[1].model.as_deref()), (a[3].harness, a[3].model.as_deref())],
        [(Wrapper, Some("codex/gpt-6.2-astra")), (Wrapper, Some("codex/gpt-6.2-sol")), (OpenAi, None)]
    );
    // kept as the wrapper's in the new file: the next start tries again
    assert_eq!(paths().picks("bob").0.as_deref(), Some("codex/gpt-6.2-sol"));
    assert_eq!(paths().picks("ann").0.as_deref(), Some("codex/gpt-6.2-astra"));
    assert!(!dir.path().join(".collab/picks").exists());
    let said: Vec<&str> = app.entries.iter().map(|e| e.text.as_str()).filter(|t| t.contains("does not start")).collect();
    assert!(
        said.len() == 2 && said[0].starts_with("@ann stays on the codex wrapper and does not start: its old turns run in collab could not be kept aside: "),
        "{said:?}"
    );
    assert!(said[1].starts_with("@bob stays on the codex wrapper") && said[1].ends_with(". Restart collab to try again."));
    assert_eq!((items("t1"), wrapper_lines(&app)), (2, 0));
    // mended, the next start moves both, ann's old turns aside first
    hub.write(|s| {
        s.exec("CREATE TABLE openai_web (id INTEGER PRIMARY KEY AUTO_INCREMENT, sign_in TEXT NOT NULL, state TEXT NOT NULL, session TEXT, why TEXT)")
    })
    .unwrap();
    let mut app = start();
    app.move_to_openai();
    moved(&app);
    wrapper();

    // the picks cannot be kept: both stay on the wrapper, which starts not
    let mut app = start();
    on_wrapper(&app);
    std::fs::create_dir(dir.path().join(".collab/models")).unwrap();
    app.move_to_openai();
    let a = &app.agents;
    assert_eq!(
        [(a[0].harness, a[0].model.as_deref()), (a[1].harness, a[1].model.as_deref())],
        [(Wrapper, Some("codex/gpt-6.2-astra")), (Wrapper, Some("codex/gpt-6.2-sol"))]
    );
    let said = &app.entries.last().unwrap().text;
    let end = format!("They do not start. Make {} writable, then restart collab.", dir.path().join(".collab").display());
    assert!(said.starts_with("could not keep the move of @ann, @bob off the codex wrapper: ") && said.ends_with(&end), "{said}");
    assert_eq!(wrapper_lines(&app), 0);
    // the old file stays until the new one is kept
    assert!(dir.path().join(".collab/picks").exists());
    std::fs::remove_dir(dir.path().join(".collab/models")).unwrap();
    wrapper();

    let mut app = start();
    on_wrapper(&app);
    app.agents[0].queue.push((7, "review task 3".into()));
    // what it spent on the wrapper stays in its total
    app.agents[0].carry(&[(1.5, 0)], Some(1.5));
    app.move_to_openai();
    moved(&app);
    assert_eq!((&app.agents[0].queue[..], app.agents[0].cost()), (&[(7, "review task 3".to_owned())][..], 1.5));
    let said: Vec<&str> = app.entries.iter().rev().take(2).map(|e| e.text.as_str()).collect();
    assert_eq!(
        said,
        [
            "@bob ran on the codex wrapper. It now runs on openai/gpt-6.2-sol in collab. It continues its codex thread.",
            "@ann ran on the codex wrapper. It now runs on openai/gpt-6.2-astra in collab. It continues its codex thread."
        ]
    );
    // cut before the picks were kept: the next start moves them again
    wrapper();
    let mut app = start();
    on_wrapper(&app);
    app.move_to_openai();
    moved(&app);
    assert_eq!(wrapper_lines(&app), 2);
    // kept: bob's OpenAI turns, then a start with the same `--model`
    // moves nothing, says nothing, and puts none of them aside
    hub.write(|s| s.items_add("t2", std::slice::from_ref(&item))).unwrap();
    let mut app = start();
    app.move_to_openai();
    moved(&app);
    assert_eq!((wrapper_lines(&app), items("t2")), (0, 1));
    assert!(archives("t2").is_empty());
    drop(first);
    harness::openai::models::HOME.set(None);
}

/// With no sign-in kept at all, a member moved
/// off the wrapper waits signed out: none picks it to review, collab's
/// wake opens no window; the first sign-in sends what waited, once.
#[test]
fn a_moved_member_waits_signed_out_for_the_first_sign_in() {
    use harness::openai::{models, oauth::sign_in_fake};
    let home = tempfile::tempdir().unwrap();
    models::HOME.set(Some(home.path().to_owned()));
    let mut app = App::offline(&["ann", "bob"]);
    (app.agents[0].model, app.agents[0].harness) = (Some("codex/gpt-6.2-astra".into()), harness::Kind::Wrapper);
    app.move_to_openai();
    app.sign_state();
    assert!(app.signed_out && app.agents[0].signed_out && !app.agents[1].signed_out);
    assert_eq!(app.hub.signed_out(), ["ann"]);
    // at work when the sign-in comes, what goes to her waits in her queue
    app.agents[0].status = Status::Working;
    app.tell(0, 5, "[collab] #5 @bob wrote to you".into());
    assert!(app.held.len() == 1 && app.sign_in.is_none());
    sign_in_fake(home.path());
    app.sign_state();
    assert!(!app.agents[0].signed_out && app.hub.signed_out().is_empty() && app.held.is_empty());
    app.sign_state();
    assert_eq!(app.agents[0].queue.iter().map(|q| q.0).collect::<Vec<_>>(), [5]);
    models::HOME.set(None);
}

/// An OpenAI member on a model the plan does not list goes on
/// the plan's first, said once; with no list, none moves.
/// A member moved off the wrapper
/// signed out waits, across a restart, for the plan's list; on a model
/// the plan has no more, it goes on the plan's default, once. A list kept
/// with no order decides nothing; an OpenAI member not moved stays as it
/// is.
#[test]
fn a_moved_member_off_the_plans_list_goes_on_its_default_once() {
    use harness::openai::models::{self, Model};
    let home = tempfile::tempdir().unwrap();
    models::HOME.set(Some(home.path().to_owned()));
    let dir = tempfile::tempdir().unwrap();
    let paths = || Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    paths().make_data().unwrap();
    // the old picks file: ann's the wrapper's, bob's OpenAI's
    std::fs::write(dir.path().join(".collab/picks"), "ann openai/gpt-5.6-terra -\nbob native/gpt-5.6-terra -\n").unwrap();
    let start = || {
        let mut app = App::offline(&["ann", "bob"]);
        app.paths = paths();
        for a in &mut app.app.agents {
            super::kept_pick(a, &app.app.paths, None);
        }
        app.move_to_openai();
        app
    };
    let models_of = |app: &App| app.agents.iter().map(|a| a.model.clone().unwrap_or_default()).collect::<Vec<_>>();
    let terra = ["openai/gpt-5.6-terra", "openai/gpt-5.6-terra"];
    // signed out: no list, ann waits for one
    let app = start();
    assert_eq!(models_of(&app), terra);
    assert_eq!(paths().openai_fit(), ["ann"]);
    // a restart: still waits
    let mut app = start();
    assert_eq!((models_of(&app), &app.picker.openai_fit[..]), (terra.map(String::from).to_vec(), &["ann".to_owned()][..]));
    // a list kept before collab read the plan's order decides nothing
    let model = |slug: &str, priority: Option<i32>| Model {
        slug: slug.into(),
        display_name: slug.into(),
        window: None,
        priority,
        tiers: None,
        effort_updates: Some(false),
    };
    let write = |list: &[Model]| std::fs::write(home.path().join(models::FILE), serde_json::to_vec(list).unwrap()).unwrap();
    write(&[model("gpt-6.2-sol", None), model("gpt-6-luna", None)]);
    app.fit_openai();
    assert_eq!((models_of(&app), paths().openai_fit()), (terra.map(String::from).to_vec(), vec!["ann".to_owned()]));
    // a sign-in outside brings the plan's list: its default, not its
    // first, the slug sorted after
    harness::openai::oauth::sign_in_fake(home.path());
    write(&[model("gpt-6.2-sol", Some(2)), model("gpt-6-luna", Some(1)), model("gpt-6-astra", Some(1))]);
    // the picks cannot be kept: ann runs on the default, and waits on the
    // list
    let picks = dir.path().join(".collab/models");
    std::fs::remove_file(&picks).unwrap();
    std::fs::create_dir(&picks).unwrap();
    app.handle(Ev::SignChanged);
    assert_eq!(models_of(&app), ["openai/gpt-6-astra", "openai/gpt-5.6-terra"]);
    assert_eq!((&app.picker.openai_fit[..], paths().openai_fit()), (&["ann".to_owned()][..], vec!["ann".to_owned()]));
    let said = &app.entries.last().unwrap().text;
    assert!(said.starts_with("could not keep the models of @ann: ") && said.ends_with(". The next list or start checks them again."), "{said}");
    // mended, a restart reads the old model and moves it again, kept
    std::fs::remove_dir(&picks).unwrap();
    paths().keep_picks([("ann", Some("openai/gpt-5.6-terra"), None), ("bob", Some("openai/gpt-5.6-terra"), None)].into_iter()).unwrap();
    let mut app = start();
    assert_eq!(models_of(&app), ["openai/gpt-6-astra", "openai/gpt-5.6-terra"]);
    let line = "@ann was on openai/gpt-5.6-terra. The plan has no gpt-5.6-terra. It now runs on openai/gpt-6-astra.";
    assert_eq!(app.entries.iter().filter(|e| e.text.starts_with('@')).map(|e| e.text.as_str()).collect::<Vec<_>>(), [line]);
    assert_eq!((paths().picks("ann").0.as_deref(), paths().openai_fit()), (Some("openai/gpt-6-astra"), vec![]));
    // once: neither a list again nor a restart moves it
    let said = app.entries.len();
    app.fit_openai();
    assert_eq!(app.entries.len(), said);
    let app = start();
    assert_eq!(models_of(&app), ["openai/gpt-6-astra", "openai/gpt-5.6-terra"]);
    models::HOME.set(None);
}

#[test]
fn wrapper_migration_requires_a_usable_sign_in() {
    use harness::openai::models::{self, Model};
    let home = tempfile::tempdir().unwrap();
    models::HOME.set(Some(home.path().to_owned()));
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["ann"]);
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    app.paths.make_data().unwrap();
    // a pick kept from the wrapper, which /model offers no more
    (app.agents[0].model, app.agents[0].harness) = (Some("codex/gpt-6.2-astra".into()), harness::Kind::Wrapper);
    app.keep_picks();
    (app.agents[0].session, app.agents[0].origin) = (Some("t1".into()), Some("joined".into()));
    app.hub.write(|s| s.save_session("ann", "t1", Some("joined"))).unwrap();
    app.hub.write(|s| s.prompt_set("t1", "you are @ann", None)).unwrap();
    let switch = "/model @ann openai/gpt-6.2-sol";
    let refused = |app: &App, reason: &str| {
        let a = &app.agents[0];
        assert_eq!(a.harness, harness::Kind::Wrapper);
        assert_eq!((a.session.as_deref(), a.origin.as_deref()), (Some("t1"), Some("joined")));
        assert_eq!(app.hub.read(|s| s.saved_session("ann")).unwrap(), Some(("t1".into(), Some("joined".into()))));
        assert!(app.hub.read(|s| s.prompt_of("t1")).unwrap().is_some());
        assert_eq!(app.paths.picks("ann").0.as_deref(), Some("codex/gpt-6.2-astra"));
        assert!(app.sign_in.is_none());
        assert_eq!(app.entries.last().unwrap().text, format!("@ann stays on the Codex wrapper. {reason} Run `collab login openai`."));
    };
    app.submit(switch); // typed command, without a catalog
    refused(&app, "No usable ChatGPT sign-in.");
    harness::openai::oauth::sign_out_fake(home.path(), false); // permanently refused refresh
    app.submit(switch);
    refused(&app, "No usable ChatGPT sign-in.");
    std::fs::write(home.path().join("codex-login.json"), b"malformed").unwrap();
    app.set_model(0, "openai/gpt-6.2-sol"); // stale picker selection
    refused(&app, "Cannot read the ChatGPT sign-in.");

    harness::openai::oauth::sign_in_fake(home.path());
    let sol = Model {
        slug: "gpt-6.2-sol".into(),
        display_name: "GPT-6.2 Sol".into(),
        window: Some(500_000),
        priority: None,
        tiers: None,
        effort_updates: Some(false),
    };
    std::fs::write(home.path().join(models::FILE), serde_json::to_vec(&[sol]).unwrap()).unwrap();
    app.submit(switch);
    assert_eq!(app.agents[0].harness, harness::Kind::OpenAi);
    assert_eq!(app.agents[0].session.as_deref(), Some("t1"));
    assert!(app.hub.read(|s| s.prompt_of("t1")).unwrap().is_none());
    models::HOME.set(None);
}

#[test]
fn an_ended_chatgpt_sign_in_can_still_be_signed_out_in_the_app() {
    use harness::openai::{models, oauth};
    let home = tempfile::tempdir().unwrap();
    oauth::sign_out_fake(home.path(), false);
    models::HOME.set(Some(home.path().to_owned()));
    let mut app = App::offline(&["ann"]);
    app.submit("/logout openai --chatgpt");
    models::HOME.set(None);
    assert!(app.picker.logout_ask.is_some());
    assert!(app.entries.last().unwrap().text.contains("Type /logout openai --chatgpt again"));
}

/// /logout asks first; signed out, here or
/// outside, an OpenAI member stays, is "signed out", is no one's reviewer,
/// and what comes for it waits: only the person's own message opens the
/// window; signed in again, here or outside, each goes once.
#[test]
fn a_sign_out_stops_the_openai_members_and_keeps_what_comes_for_them() {
    use harness::openai::models;
    use harness::openai::oauth::{sign_in_fake, sign_out_fake};
    let home = tempfile::tempdir().unwrap();
    sign_in_fake(home.path());
    models::HOME.set(Some(home.path().to_owned()));
    let mut app = App::offline(&["ann", "bob"]);
    app.agents[0].model = Some("openai/gpt-6.2-sol".into());
    // working: what goes to it waits in its queue, and starts nothing here
    app.agents[0].status = Status::Working;
    // ann reviews cat's task 1
    app.hub.set_roster(vec!["ann".into(), "bob".into(), "cat".into()]);
    app.hub
        .write(|s| {
            s.add_task(1, "lexer", "cat", None, None)?;
            s.claim(1, "cat", &mut String::new())?;
            s.done(1, "cat", None, Some("ann"), &mut String::new()).map(drop)
        })
        .unwrap();
    let reviews = |app: &App, who: &str| {
        let mut out = Vec::new();
        app.hub.write(|s| s.reviews_of(who, &mut out)).unwrap();
        out.into_iter().map(|r| r.0).collect::<Vec<_>>()
    };
    assert_eq!(reviews(&app, "ann"), [1]);
    let last = |app: &App| app.entries.last().unwrap().text.clone();
    app.submit("/logout");
    assert_eq!(last(&app), "Use /logout openai to choose which credential to remove.");
    let asked = "1 OpenAI member stops until you sign in again. Nothing is removed. 1 of them works now: its turn stops. Type /logout openai --chatgpt again in 60 s to confirm.";
    app.submit("/logout openai --chatgpt");
    assert_eq!(last(&app), asked);
    assert!(!app.agents[0].signed_out, "asked only");
    // another command between them, or the time gone: it asks again
    app.submit("/help");
    app.panel = None;
    app.submit("/logout openai --chatgpt");
    assert_eq!(last(&app), asked);
    app.picker.logout_ask = app.picker.logout_ask.map(|(p, _)| (p, Instant::now()));
    app.submit("/logout openai --chatgpt");
    assert_eq!(last(&app), asked);
    assert!(app.picker.logout_ask.is_some() && !app.picker.logging_out);
    // signed out (here, as /logout's end says; or outside): a wake waits
    // and opens no window
    sign_out_fake(home.path(), true);
    // found with the next message to it: its turn under way stops (no
    // process here, so the stop says it reached none)
    app.tell(0, 5, "[collab] #5 @bob wrote to you".into());
    assert_eq!(last(&app), "could not interrupt @ann: not running");
    app.handle(Ev::SignedOut(Provider::Codex, Ok("Signed out.".into())));
    assert_eq!(last(&app), "openai: Signed out.");
    app.tell(1, 6, "[collab] #6 @ann wrote to you".into());
    assert!(app.sign_in.is_none());
    assert_eq!(app.held.iter().map(|h| (h.0.as_str(), h.1)).collect::<Vec<_>>(), [("ann", 5)]);
    assert!(app.agents[0].queue.is_empty() && !app.agents[1].signed_out);
    assert_eq!(app.hub.signed_out(), ["ann"]);
    // its review goes to another member
    assert_eq!((reviews(&app, "ann"), reviews(&app, "bob")), (vec![], vec![1]));
    app.agents[0].status = Status::Idle;
    assert_eq!(activity(&app.agents[0]), "signed out");
    app.agents[0].status = Status::Working;
    // a wake's turn that asks for the sign-in opens none either
    let (reply, _rx) = mpsc::channel();
    app.agent_event(0, AgentEvent::LoginNeeded(Provider::Codex, member_types::sign_in::Need::Missing, reply));
    assert!(app.sign_in.is_none());
    app.submit("/logout openai --chatgpt");
    assert_eq!(last(&app), "openai: not signed in.");
    // the person's own message waits and opens the window
    app.agents[0].asked.push((7, "robin".into()));
    app.tell(0, 7, "[collab] #7 @robin wrote to you".into());
    assert!(app.sign_in.is_some());
    assert_eq!(app.held.len(), 2);
    // signed in again outside (`collab login openai`): with the next
    // message to it, each goes once
    app.sign_in = None;
    sign_in_fake(home.path());
    app.tell(0, 8, "[collab] #8 @bob wrote to you".into());
    assert!(app.held.is_empty() && !app.agents[0].signed_out && app.hub.signed_out().is_empty());
    assert_eq!(app.agents[0].queue.iter().map(|q| q.0).collect::<Vec<_>>(), [5, 7, 8]);
    // a sign-in that ended on its own is not the person's: a new sign-in window opens
    sign_out_fake(home.path(), false);
    let (reply, _rx) = mpsc::channel();
    app.agent_event(0, AgentEvent::LoginNeeded(Provider::Codex, member_types::sign_in::Need::Ended, reply));
    assert!(app.sign_in.is_some() && !app.agents[0].signed_out);
    models::HOME.set(None);
}

/// A sign-out and a sign-in kept by another
/// session or the CLI move this one's OpenAI members with no message to
/// them: its watch on the record wakes it, and what waited goes once.
#[test]
fn a_sign_in_kept_outside_moves_the_members_with_no_message() {
    use harness::openai::models;
    use harness::openai::oauth::{sign_in_fake, sign_out_fake};
    let home = tempfile::tempdir().unwrap();
    sign_in_fake(home.path());
    models::HOME.set(Some(home.path().to_owned()));
    let mut app = App::offline(&["ann", "bob"]);
    app.agents[0].model = Some("openai/gpt-6.2-sol".into());
    app.agents[0].status = Status::Working;
    app.hub.set_roster(vec!["ann".into(), "bob".into(), "cat".into()]);
    app.hub
        .write(|s| {
            s.add_task(1, "lexer", "cat", None, None)?;
            s.claim(1, "cat", &mut String::new())?;
            s.done(1, "cat", None, Some("ann"), &mut String::new()).map(drop)
        })
        .unwrap();
    let reviews = |app: &App, who: &str| {
        let mut out = Vec::new();
        app.hub.write(|s| s.reviews_of(who, &mut out)).unwrap();
        out.into_iter().map(|r| r.0).collect::<Vec<_>>()
    };
    app.sign_state();
    assert!(!app.agents[0].signed_out);
    // the watch reads the record on a thread of its own, as `run` starts it;
    // that thread's first look waits for `go`, sent only after the sign-out
    // below: a change before the thread starts is seen
    let (tx, rx) = mpsc::channel();
    let (go_tx, go) = mpsc::channel::<()>();
    let (go, here) = (std::sync::Mutex::new(Some(go)), std::thread::current().id());
    let dir = home.path().to_owned();
    let mut workers = super::EventWorkers::default();
    workers
        .watch_sign_in(tx, Duration::from_millis(10), move || {
            if std::thread::current().id() != here
                && let Some(go) = go.lock().unwrap().take()
            {
                go.recv().unwrap();
            }
            models::HOME.set(Some(dir.clone()));
            Provider::Codex.changed_at()
        })
        .unwrap();
    let next = |app: &mut App| {
        let ev = rx.recv_timeout(Duration::from_secs(5)).expect("the watch saw the change");
        assert!(matches!(ev, Ev::SignChanged));
        app.handle(ev);
    };
    // signed out in another session: ann stops, her review goes to bob
    sign_out_fake(home.path(), true);
    go_tx.send(()).unwrap();
    next(&mut app);
    assert!(app.agents[0].signed_out && app.hub.signed_out() == ["ann"]);
    assert_eq!((reviews(&app, "ann"), reviews(&app, "bob")), (vec![], vec![1]));
    // working, what goes to her waits in her queue: nothing starts here
    app.tell(0, 5, "[collab] #5 @bob wrote to you".into());
    assert_eq!(app.held.len(), 1);
    // signed in again there: she is back, and what waited goes once
    sign_in_fake(home.path());
    next(&mut app);
    assert!(!app.agents[0].signed_out && app.hub.signed_out().is_empty() && app.held.is_empty());
    assert_eq!(app.agents[0].queue.iter().map(|q| q.0).collect::<Vec<_>>(), [5]);
    // with the record unchanged, the watch sends nothing more
    assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
    models::HOME.set(None);
}

/// With an API key, /logout's ask says the OpenAI members may go on,
/// billed, and names the key's source, read by presence only; with none,
/// that they stop.
#[test]
fn a_logout_ask_says_the_members_go_on_with_an_api_key() {
    use harness::openai::{api_key::TEST_ENV, models, oauth::sign_in_fake};
    let home = tempfile::tempdir().unwrap();
    sign_in_fake(home.path());
    models::HOME.set(Some(home.path().to_owned()));
    let mut app = App::offline(&["ann", "bob"]);
    app.agents[0].model = Some("openai/gpt-6.2-sol".into());
    app.agents[1].model = Some("openai/gpt-6.2-sol".into());
    let ask = |app: &mut App| {
        app.picker.logout_ask = None;
        app.submit("/logout openai --chatgpt");
        app.entries.last().unwrap().text.clone()
    };
    let confirm = "Nothing is removed. Type /logout openai --chatgpt again in 60 s to confirm.";
    assert_eq!(ask(&mut app), format!("2 OpenAI members stop until you sign in again. {confirm}"));
    // only its presence is checked: a file that is no key still names it
    std::fs::write(home.path().join("openai-api-key.json"), "not read").unwrap();
    let saved = ask(&mut app);
    assert_eq!(saved, format!("2 OpenAI members may go on with the saved API key after the sign-out. OpenAI charges for API requests. {confirm}"));
    TEST_ENV.set(Some("fake-env-key".into()));
    let env = ask(&mut app);
    assert_eq!(env, format!("2 OpenAI members may go on with OPENAI_API_KEY after the sign-out. OpenAI charges for API requests. {confirm}"));
    assert!(!env.contains("fake-env-key"));
    // asking signs no one out
    assert!(!app.picker.logging_out && app.agents.iter().all(|a| !a.signed_out));
    TEST_ENV.set(None);
    models::HOME.set(None);
}

/// A signed-out member moved to another company's
/// model works and is picked again, and gets what waited for it; /logout
/// counts a token without the plan's scope, says a record it cannot read,
/// and /stop @all ends its sign-out, the next one on a stop of its own.
#[test]
fn a_logout_reads_any_token_and_a_moved_member_works_again() {
    use harness::openai::models;
    use harness::openai::oauth::{sign_in_fake, sign_out_fake};
    let home = tempfile::tempdir().unwrap();
    models::HOME.set(Some(home.path().to_owned()));
    let mut app = App::offline(&["ann", "bob"]);
    app.agents[0].model = Some("openai/gpt-6.2-sol".into());
    app.hub.set_roster(vec!["ann".into(), "bob".into()]);
    let last = |app: &App| app.entries.last().unwrap().text.clone();
    let file = home.path().join("codex-login.json");
    // a token without the plan's scope: the CLI revokes it, so /logout asks
    std::fs::write(&file, r#"{"host_id":"fake","issuer":"https://auth.openai.com","access_token":"fake","scopes":[]}"#).unwrap();
    app.submit("/logout openai --chatgpt");
    assert!(last(&app).ends_with("Type /logout openai --chatgpt again in 60 s to confirm."), "{}", last(&app));
    std::fs::write(&file, "{").unwrap();
    app.submit("/logout openai --chatgpt");
    assert!(last(&app).starts_with("/logout openai: "), "{}", last(&app));
    // the sign-out runs; /stop @all ends it, and the next has its own stop
    sign_in_fake(home.path());
    let (tx, rx) = mpsc::channel();
    app.tx = Some(tx);
    app.submit("/logout openai --chatgpt");
    app.submit("/logout openai --chatgpt");
    assert!(app.picker.logging_out && app.agents[0].signed_out);
    let first = app.logout_stop.clone();
    // another while it runs starts none, and keeps its stop
    app.submit("/logout openai --chatgpt");
    assert_eq!(app.entries.last().unwrap().text, "openai: the sign-out is under way; /stop @all ends it.");
    app.submit("/logout openai --chatgpt");
    assert!(Arc::ptr_eq(&first, &app.logout_stop) && app.picker.logout_ask.is_none());
    app.submit("/stop @all");
    assert!(first.load(std::sync::atomic::Ordering::Relaxed));
    let ev = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    app.handle(ev);
    assert!(!app.picker.logging_out);
    app.submit("/logout openai --chatgpt");
    app.submit("/logout openai --chatgpt");
    assert!(!app.logout_stop.load(std::sync::atomic::Ordering::Relaxed) && !Arc::ptr_eq(&first, &app.logout_stop));
    let ev = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    app.handle(ev);
    // signed out: a wake waits; moved to Claude, ann works and is picked
    sign_out_fake(home.path(), true);
    app.tell(0, 5, "[collab] #5 @bob wrote to you".into());
    assert!(app.agents[0].signed_out && app.held.len() == 1 && app.hub.signed_out() == ["ann"]);
    app.agents[0].status = Status::Idle;
    app.agents[0].limited = true;
    app.set_model(0, "opus");
    assert!(!app.agents[0].signed_out && app.hub.signed_out().is_empty() && app.held.is_empty());
    assert_eq!(app.agents[0].queue.iter().map(|q| q.0).collect::<Vec<_>>(), [5]);
    models::HOME.set(None);
}

#[cfg(unix)]
#[test]
fn an_openai_main_response_warms_its_hub_member_until_the_deadline() {
    let mut app = App::offline(&["ann"]);
    app.hub.join("ann").unwrap();
    app.agents[0].harness = harness::Kind::OpenAi;
    assert!(app.hub.warm().is_empty());
    let event = harness::openai::turn::tests::context_from_a_fake_main_response();
    app.agent_event(0, event);
    app.publish();
    let (at, ttl) = app.agents[0].cache.unwrap();
    assert_eq!(ttl, Duration::from_secs(300));
    assert_eq!(app.hub.warm(), ["ann"]);
    assert_eq!(app.hub.warm_at(at + ttl - Duration::from_nanos(1)), ["ann"]);
    assert!(app.hub.warm_at(at + ttl).is_empty());

    // A later response below the caching floor does not renew the estimate.
    app.agent_event(0, AgentEvent::Context(105, None));
    app.publish();
    assert!(app.hub.warm().is_empty());

    // A compaction replaces the cached prefix, even before it expires.
    app.agent_event(0, AgentEvent::Context(2053, Some(ttl)));
    app.agent_event(0, AgentEvent::Compacted { auto: true, before: 2053, after: 0, summary: None });
    app.publish();
    assert!(app.hub.warm().is_empty());
}

/// The hub learns which members a plan pays from the route Spend shows: a
/// Claude member once its init said a subscription, the OpenAI members
/// while no API key is selected; not a wrapper member, nor a Claude
/// member before its init. It is told at the start (the roster), on an
/// init, a login and a model change; no frame, no `publish`.
#[test]
fn the_hub_learns_which_members_a_plan_pays_as_their_route_changes() {
    let mut app = App::offline(&["ann", "bob", "cy", "dee"]);
    app.agents[1].model = Some("openai/gpt-6.2-sol".into());
    app.agents[1].harness = harness::Kind::OpenAi;
    app.agents[2].harness = harness::Kind::Wrapper;
    // at the start; dee's login without its init is no route yet
    app.sync_roster();
    assert_eq!(app.hub.on_plan(), ["bob"]);
    let login = |app: &mut App, p| app.agent_event(3, AgentEvent::Login(p, Arc::new(AtomicBool::new(false))));
    let init = |app: &mut App, s: &str| app.agent_event(3, AgentEvent::Init(member_types::Init { key_source: s.into(), ..Default::default() }));
    login(&mut app, Paid::Plan);
    assert_eq!(app.hub.on_plan(), ["bob"]);
    init(&mut app, "none");
    assert_eq!(app.hub.on_plan(), ["bob", "dee"]);
    // the OpenAI login is read when asked
    app.hub.api_spend.select_api(true);
    assert_eq!(app.hub.on_plan(), ["dee"]);
    app.hub.api_spend.select_api(false);
    // the key: no plan; back on it by its login
    init(&mut app, "ANTHROPIC_API_KEY");
    assert_eq!(app.hub.on_plan(), ["bob"]);
    init(&mut app, "none");
    login(&mut app, Paid::Api);
    assert_eq!(app.hub.on_plan(), ["bob"]);
    // bob moved to Claude: not known until its init
    app.set_model(1, "opus");
    assert_eq!(app.agents[1].harness, harness::Kind::Claude);
    assert!(app.hub.on_plan().is_empty());
}

/// An OpenAI response reports plan limits to Spend and the member's card; another's
/// card has none, nor an OpenAI one before any came. A Claude
/// member's limits, another account's, are apart from them: in /spend,
/// and on no OpenAI card.
#[test]
fn an_openai_answer_s_plan_usage_is_on_the_card_and_in_spend() {
    let mut app = App::offline(&["ann", "bob"]);
    app.agents[0].harness = harness::Kind::OpenAi;
    assert_eq!(plan_words(&app.agents[0], &app.limits), None);
    let at = chrono::Utc::now().timestamp() + 3600;
    // only Claude said its account's usage: not the OpenAI card's
    let claude = member_types::Limit { name: "five_hour".into(), used: 0.7, resets: at, status: "allowed".into() };
    app.agent_event(1, AgentEvent::Limits(vec![claude.clone()]));
    assert_eq!(plan_words(&app.agents[0], &app.limits), None);
    let five = member_types::Limit { name: "openai_five_hour".into(), used: 0.125, resets: at - 1800, status: "allowed".into() };
    let week = member_types::Limit { name: "openai_seven_day".into(), used: 0.4, resets: at, status: "allowed".into() };
    app.agent_event(0, AgentEvent::Limits(vec![five.clone(), week.clone()]));
    assert_eq!(app.limits, [claude, five, week]);
    let words = format!("plan 5-hour 12% · 7-day 40% · resets {}", resets_at(at, chrono::Local::now()).unwrap());
    assert_eq!(plan_words(&app.agents[0], &app.limits), Some(words));
    assert_eq!(plan_words(&app.agents[1], &app.limits), None);
    assert_eq!((limit_name("five_hour"), limit_name("openai_five_hour")), ("Claude 5-hour".into(), "OpenAI 5-hour".into()));
    // an OpenAI side answer's usage is taken too
    let side = member_types::Limit { name: "openai_seven_day".into(), used: 0.81, resets: at, status: "allowed".into() };
    app.btw_answer("ann", "q".into(), Ok(harness::SideAnswer::Text { text: "a".into(), cost: None, cached: 0, limits: vec![side] }));
    assert!(plan_words(&app.agents[0], &app.limits).is_some_and(|w| w.contains("7-day 81%")));
    // an empty one too, and it says there was no answer
    let side = member_types::Limit { name: "openai_seven_day".into(), used: 0.85, resets: at, status: "allowed".into() };
    app.btw_answer("ann", "q".into(), Ok(harness::SideAnswer::Text { text: " ".into(), cost: None, cached: 0, limits: vec![side] }));
    assert!(plan_words(&app.agents[0], &app.limits).is_some_and(|w| w.contains("7-day 85%")));
    assert!(app.entries.last().unwrap().text.contains("@ann gave no side answer"));
    // signed out: that account's usage goes, Claude's stays; signed in
    // again, none shows until an answer says it
    app.picker.logging_out = true;
    app.sign_state();
    assert_eq!(app.limits.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["five_hour"]);
    app.picker.logging_out = false;
    app.sign_state();
    assert_eq!(plan_words(&app.agents[0], &app.limits), None);
    // a Claude limit is not the ChatGPT plan's
    app.limits = vec![member_types::Limit { name: "five_hour".into(), used: 0.9, resets: at, status: "allowed".into() }];
    assert_eq!(plan_words(&app.agents[0], &app.limits), None);
}

/// Another account's sign-in kept outside, with no sign-out seen between,
/// takes the plan's usage off the OpenAI card and Spend; the same
/// account's refresh keeps it.
#[test]
fn another_account_s_sign_in_takes_the_plan_usage_a_refresh_keeps_it() {
    use harness::openai::oauth::sign_in_fake_as;
    let home = tempfile::tempdir().unwrap();
    harness::openai::models::HOME.set(Some(home.path().to_owned()));
    sign_in_fake_as(home.path(), "acct-a");
    let mut app = App::offline(&["ann"]);
    app.agents[0].harness = harness::Kind::OpenAi;
    app.sign_read();
    let at = chrono::Utc::now().timestamp() + 3600;
    let claude = member_types::Limit { name: "five_hour".into(), used: 0.7, resets: at, status: "allowed".into() };
    let week = member_types::Limit { name: "openai_seven_day".into(), used: 0.85, resets: at, status: "allowed".into() };
    app.take_limits(vec![claude.clone()]);
    app.agent_event(0, AgentEvent::Limits(vec![week]));
    // the kept sign-in written again, the same account's: a refresh
    app.sign_stamp.0 = None;
    app.sign_state();
    assert!(plan_words(&app.agents[0], &app.limits).is_some_and(|w| w.contains("7-day 85%")));
    // B's sign-in in place of A's: no sign-out, A's usage goes
    sign_in_fake_as(home.path(), "acct-bb");
    app.sign_state();
    assert!(!app.signed_out);
    assert_eq!(plan_words(&app.agents[0], &app.limits), None);
    assert_eq!(app.limits, [claude]);
}

#[test]
fn an_openai_member_s_card_has_its_context_share_and_requests_and_keeps_them_past_a_restart() {
    // The window came only with a turn's end, the count not at all
    use crate::harness::openai::auth::Route;
    use crate::harness::openai::responses::Usage;
    use crate::store::{Ended, Request};
    use harness::openai::models::{self, Model};
    let home = tempfile::tempdir().unwrap();
    let sol =
        Model { slug: "gpt-6-sol".into(), display_name: "GPT-6 Sol".into(), window: Some(272_000), priority: None, tiers: None, effort_updates: Some(false) };
    std::fs::write(home.path().join(models::FILE), serde_json::to_vec(&[sol]).unwrap()).unwrap();
    models::HOME.set(Some(home.path().to_owned()));
    let mut app = App::offline(&["test"]);
    let a = &mut app.agents[0];
    (a.harness, a.model, a.session, a.status) = (harness::Kind::OpenAi, Some("openai/gpt-6-sol".into()), Some("s1".into()), Status::Working);
    let sent = |kind: &'static str, input: u64, output: u64, error: Option<&'static str>| {
        move |s: &crate::store::Session| {
            let usage = Usage { input, cached: input - 1000, output, reasoning: 0, tier: None };
            let r = Request { name: "test", session: "s1", turn: 1, seq: 0, kind, model: "gpt-6-sol", effort: None };
            s.request_add(&r, &Ended { usage: &usage, status: Some(200), error, tries: 1, ms: 9 }).unwrap();
        }
    };
    let request = |input: u64, output: u64| sent("turn", input, output, None);
    // a turn's start gives the window; each request its context and count
    app.agent_event(0, AgentEvent::Window(272_000));
    app.hub.write(request(170_000, 3_000));
    app.agent_event(0, AgentEvent::Context(173_000, None));
    app.hub.write(request(173_500, 500));
    app.agent_event(0, AgentEvent::Context(174_000, None));
    let at = app.agents[0].last_at.expect("the last request has an end time");
    assert!(at > 0 && at <= harness::openai::turn::now_ms());
    let card = |app: &App| (context_span(app.agents[0].context, app.agents[0].window).unwrap().0, requests(&app.agents[0]).unwrap_or_default());
    let now = ("63%".to_owned(), "343K in, 341K cached, 3K out in 2 requests".to_owned());
    assert_eq!(card(&app), now);
    // a restart in the turn, before its end, with an older session's turn
    // kept by the same name: the card as it was, before the member starts;
    // a side question and a failed request leave the context as it was
    app.hub.write(|s| s.add_turn("test", 0.0, 0.0, 20_000, [1, 20_000, 0, 10], None, None, None, false)).unwrap();
    app.hub.write(sent("btw", 250_000, 900, None));
    app.hub.write(sent("turn", 260_000, 0, Some("stopped")));
    let restarted_on = |app: &App, model: &str, route| {
        let mut after = App::offline(&["test"]);
        let a = &mut after.agents[0];
        (a.harness, a.model, a.session) = (harness::Kind::OpenAi, Some(model.into()), Some("s1".into()));
        openai_card(a, &app.hub, None, route);
        (card(&after), after.agents[0].window, spend_context(&after.agents[0]))
    };
    let restarted = |app: &App| restarted_on(app, "openai/gpt-6-sol", Route::Plan).0;
    assert_eq!(restarted(&app).0, now.0);
    // on the API route the API list's window, not the plan catalog's:
    // a model only the catalog knows has none; Spend's
    // Members row has the share too, with no request since
    let ((share, _), window, row) = restarted_on(&app, "openai/gpt-6.2-astra", Route::Api);
    assert_eq!((share.as_str(), window, row.as_str()), ("16%", 1_050_000, "16% · 174k of 1.1m tokens"));
    assert_eq!(restarted_on(&app, "openai/gpt-6-sol", Route::Api).2, "context unknown");
    assert_eq!(restarted_on(&app, "openai/gpt-6.2-astra", Route::Plan).1, 0);
    // its last request's tokens for the Context panel, live and after a restart
    assert_eq!(app.agents[0].last, [173_500, 172_500, 500, 0]);
    let mut after = App::offline(&["test"]);
    (after.agents[0].harness, after.agents[0].session) = (harness::Kind::OpenAi, Some("s1".into()));
    openai_card(&mut after.agents[0], &app.hub, Some("openai/gpt-6-sol"), Route::Plan);
    assert_eq!(after.agents[0].last, [173_500, 172_500, 500, 0]);
    assert_eq!(after.agents[0].last_at, Some(at));
    // not started yet: its panel shows them, not "no context"
    after.submit("/context");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    term.draw(|f| after.draw(f)).unwrap();
    let panel = buffer_text(term.backend().buffer(), false);
    assert!(panel.contains("Messages") && !panel.contains("is not running"), "{panel}");
    // a compaction answered whose summary was not kept: the context as it
    // was; one kept last: none of it is in the context any more
    app.hub.write(sent("compact", 174_000, 2_000, Some("unkept")));
    app.hub.write(sent("compact", 174_000, 2_000, Some("unkept")));
    assert_eq!(restarted(&app).0, now.0);
    app.hub.write(sent("compact", 174_000, 2_000, None));
    let last = app.hub.write(|s| s.last_in("s1")).unwrap();
    assert_eq!((last.compact, last.tokens), (true, [174_000, 173_000, 2_000, 0]));
    assert!(last.at.is_some_and(|t| t >= at));
    // after a restart its card says so, not "?"
    let mut after = App::offline(&["test"]);
    (after.agents[0].harness, after.agents[0].session) = (harness::Kind::OpenAi, Some("s1".into()));
    openai_card(&mut after.agents[0], &app.hub, None, Route::Plan);
    let facts = after.member_facts(&after.agents[0], "", 90).iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n");
    assert!(facts.contains("context compacted") && !facts.contains('?'), "{facts}");
    // one not on OpenAI, or with no session, is left to its turns
    let mut b = Agent::new("bob", std::env::temp_dir(), None, Some("s1".into()));
    openai_card(&mut b, &app.hub, None, Route::Plan);
    assert_eq!((b.window, b.context, b.tokens), (0, 0, [0; 4]));
    assert_eq!(b.last_at, None);
    models::HOME.set(None);
}

/// A member compacting says so, on its card and in
/// the others' `read`, timed from the compaction's start; no tool takes its
/// place; at its end, or a turn's end (/stop, a failure), it does not stay.
#[test]
fn a_member_compacting_says_so_until_it_ends() {
    let mut app = App::offline(&["ann"]);
    app.hub.join("ann");
    let online = |app: &App| {
        app.publish();
        let mut out = String::new();
        app.hub.online(&mut out);
        out
    };
    // before its turn's first request: idle, then compacting
    app.agents[0].status = Status::Idle;
    app.agent_event(0, AgentEvent::Compacting(true));
    assert_eq!((activity(&app.agents[0]), online(&app)), ("compacting".into(), "ann (compacting · 0s)".into()));
    app.agent_event(0, AgentEvent::Compacting(false));
    assert_eq!(activity(&app.agents[0]), "idle");
    // in a turn of 6 minutes: timed from its own start
    app.agents[0].status = Status::Working;
    app.agents[0].since = Some(Instant::now() - Duration::from_secs(360));
    app.agent_event(0, AgentEvent::Compacting(true));
    assert_eq!(online(&app), "ann (compacting · 0s)");
    // a tool, or its answer, does not take its place
    app.agent_event(0, AgentEvent::ToolUse { id: "1".into(), name: "Bash".into(), input: serde_json::json!({"command": "ls"}) });
    app.agent_event(0, AgentEvent::ToolResult { id: "1".into(), is_error: false, text: "a".into() });
    assert_eq!(activity(&app.agents[0]), "compacting");
    // done: it thinks again, timed from its turn's start
    app.agent_event(0, AgentEvent::Compacting(false));
    assert_eq!((activity(&app.agents[0]), online(&app)), ("thinking".into(), "ann (thinking · 6m)".into()));
    // a turn's end with no compaction end (/stop, a failure): not left compacting
    app.agent_event(0, AgentEvent::Compacting(true));
    app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: String::new(), retry: Never });
    assert_eq!((activity(&app.agents[0]), app.agents[0].doing_since), ("idle".into(), None));
}
