use super::super::tests::core_app as app;
use super::review::in_review;
use super::tape::task_lanes;
use super::*;
use crate::app::{AgentEvent, Value};
use crate::runtime::member::TurnRetry::{Never, ProviderText};
use crate::tui::TerminalApp;

pub(super) mod targets;
mod waiting;
mod web_roles;

#[test]
fn shell_prefix_is_only_advertised_to_the_web_composer() {
    let mut app = app();
    let dock = |app: &App| app.view().regions()[1].unwrap().to_json().to_string();
    assert!(!dock(&app).contains("shellPrefix"));
    app.surface.browser = true;
    assert!(dock(&app).contains(r#""shellPrefix":"$ ""#));
    app.searching = Some(String::new());
    assert!(!dock(&app).contains("shellPrefix"));
}

#[test]
fn terminal_personal_shell_keeps_the_draft_and_scrolls_only_its_bounded_output() {
    use crate::app::key::{KeyCode, KeyEvent, KeyModifiers};
    use crate::app::{Ev, Pointer, PointerPhase};
    use ratatui::{Terminal, backend::TestBackend};

    let mut app = TerminalApp::offline(&["ann"]);
    app.shell("seq 500");
    let ix = app.latest_shell.unwrap();
    let text = (1..=500).map(|n| format!("\u{1b}[31moutput row {n}\u{1b}[0m")).collect::<Vec<_>>().join("\n");
    for _ in 0..10 {
        app.entry("ann", Some(0), Kind::Text, "A later stream row".into(), String::new());
    }
    app.input.set("a draft".into());
    let mut term = Terminal::new(TestBackend::new(82, 24)).unwrap();
    let draw = |term: &mut Terminal<TestBackend>, app: &TerminalApp| {
        term.draw(|f| app.draw(f)).unwrap();
        crate::tui::buffer_text(term.backend().buffer(), false)
    };
    let close_at =
        |app: &TerminalApp| app.layout.hits.borrow().iter().find(|(_, m)| matches!(m, Msg::ClosePersonalShell(_))).map(|(rect, _)| (rect.x + 2, rect.y));
    assert!(draw(&mut term, &app).contains("Running"));
    let cursor = term.get_cursor_position().unwrap();
    app.tool_ended(ix, false, &text);
    let tail = draw(&mut term, &app);
    assert!(tail.contains("Exit 0") && tail.contains("output row 500") && !tail.contains("[31m"), "{tail}");
    assert_eq!(term.get_cursor_position().unwrap(), cursor);
    assert_eq!(tail.lines().filter(|line| line.contains("output row")).count(), 7, "{tail}");
    let (column, row) = close_at(&app).unwrap();
    app.handle_drawn(Ev::Mouse(Pointer { phase: PointerPhase::Scroll(-1), column, row: row + 1, modifiers: 0 }));
    let up = draw(&mut term, &app);
    assert!(up.contains("output row 497") && !up.contains("output row 500"));
    assert_eq!(app.lift.get(), 0);
    app.handle(Ev::Key(KeyEvent::new(KeyCode::Down, KeyModifiers::ALT)));
    assert!(draw(&mut term, &app).contains("output row 500"));

    app.detail = Some((ix, 0));
    assert!(draw(&mut term, &app).contains("result") && close_at(&app).is_none());
    app.handle(Ev::Key(KeyCode::Esc.into()));
    assert!(draw(&mut term, &app).contains("output row 500"));
    app.handle(Ev::Key(KeyCode::Esc.into()));
    draw(&mut term, &app);
    assert!(close_at(&app).is_none());
    assert_eq!(app.input.text(), "a draft");

    app.shell("exit 7");
    let ix = app.latest_shell.unwrap();
    app.tool_ended(ix, true, "Exit code 7\nfailed output");
    let failed = draw(&mut term, &app);
    assert!(failed.contains("Exit 7") && failed.contains("failed output"));

    app.input.clear();
    app.agent_event(
        0,
        AgentEvent::Ask {
            request_id: "permit".into(),
            tool: "Read".into(),
            input: serde_json::json!({"file_path": "notes.txt"}),
            suggestions: Value::Null,
            why: String::new(),
        },
    );
    term.draw(|f| app.draw_at(f, Instant::now() - Duration::from_secs(1))).unwrap();
    assert_eq!(app.asks.len(), 1);
    assert!(close_at(&app).is_none());
    app.handle(Ev::Key(KeyCode::Esc.into()));
    assert!(app.asks.is_empty());
    app.input.set("a draft".into());
    assert!(draw(&mut term, &app).contains("Exit 7"));

    let (column, row) = close_at(&app).unwrap();
    app.click(ratatui::layout::Position::new(column, row));
    draw(&mut term, &app);
    assert!(close_at(&app).is_none());
    assert_eq!(app.input.text(), "a draft");
}

#[test]
fn personal_shell_history_breaks_the_work_fold_and_restores_without_a_latest_command() {
    let mut app = App::offline(&["ann", "bob"]);
    app.entry("ann", Some(0), Kind::Tool(ToolState::Ok), "Bash member command".into(), String::new());
    app.shell("printf output");
    let ix = app.latest_shell.unwrap();
    app.tool_ended(ix, false, "the shell result");
    app.entry("bob", Some(1), Kind::Tool(ToolState::Ok), "Read the next file".into(), String::new());
    let check = |app: &mut App| {
        let serial = app.entries.iter().find(|entry| app.is_personal_shell(entry)).unwrap().serial;
        app.on_msg(Msg::Entry(serial, EntryAction::Unfold(true)));
        let now = Instant::now();
        for browser in [false, true] {
            app.surface.browser = browser;
            let view = if browser { app.view_for_web(None, now, &[]) } else { app.view_for_tern(None, now) };
            let main = view.regions()[0].unwrap();
            let history =
                main.child_nodes().iter().find(|node| node.props().get("role").is_some_and(|role| role == screen_role!(browser, "shell.history"))).unwrap();
            let card = history.to_json().to_string();
            assert!(card.contains("the shell result") && !card.contains("member command") && !card.contains("the next file"), "{card}");
        }
    };
    check(&mut app);
    app.keep().unwrap();
    let new_data = app.paths.data.clone();
    let mut reopened = App::offline(&["ann", "bob"]);
    reopened.paths.data = new_data;
    assert!(reopened.restore());
    assert!(reopened.latest_shell.is_none());
    check(&mut reopened);
}

#[test]
fn personal_shell_latest_survives_trim_and_an_older_command_finishing() {
    let mut app = app();
    app.shell("older command");
    let older = app.latest_shell.unwrap();
    app.tools.insert("$ 10".into(), older);
    app.shell("newest command");
    let latest = app.latest_shell.unwrap();
    let serial = app.entries[latest].serial;
    app.tools.insert("$ 11".into(), latest);
    app.handle(super::super::Ev::Shell("$ 11".into(), true, "new result".into()));
    app.handle(super::super::Ev::Shell("$ 10".into(), false, "Exit code 1\nold result".into()));
    assert_eq!(app.latest_shell, Some(latest));
    for _ in 0..super::super::MAX_ENTRIES {
        app.entry("ann", None, Kind::Info, "Later row".into(), String::new());
    }
    let entry = &app.entries[app.latest_shell.unwrap()];
    assert_eq!(entry.serial, serial);
    assert!(entry.detail.ends_with("new result"));
    app.drop_oldest(app.entries.len());
    assert!(app.latest_shell.is_none());
}

#[test]
fn personal_shell_dock_keeps_draft_and_dismisses_only_on_its_own_screen() {
    let mut app = app();
    app.tern = true;
    app.shell("printf 'one\ntwo'");
    let now = Instant::now();
    let ix = app.latest_shell.unwrap();
    let serial = app.entries[ix].serial;
    assert!(app.personal_shell_result(now).unwrap().running);
    app.tool_ended(ix, true, "Exit code 9\n<em>two</em>\n");
    let result = app.personal_shell_result(now).unwrap();
    assert_eq!((&*result.command, &*result.status, result.output), ("printf 'one\ntwo'", "Exit 9", "<em>two</em>\n"));
    let dock = |app: &App| app.view().regions()[1].unwrap().to_json().to_string();
    assert!(dock(&app).contains("omp.shell.result"));
    app.input.set("keep this draft".into());
    app.on_msg(Msg::Keys);
    app.tern_key(KeyCode::Esc.into());
    assert!(dock(&app).contains("omp.shell.result"));
    app.tern_key(KeyCode::Esc.into());
    assert!(!dock(&app).contains("omp.shell.result"));
    assert_eq!(app.input.text(), "keep this draft");

    let local = std::mem::take(&mut app.surface.screen);
    app.surface.browser = true;
    let web = |app: &App| app.view_for_web(None, now, &[]).regions()[1].unwrap().to_json().to_string();
    assert!(web(&app).contains("collab.view.shell.result"));
    app.on_msg(Msg::ClosePersonalShell(serial));
    assert!(!web(&app).contains("collab.view.shell.result"));
    app.shell("another command");
    app.on_msg(Msg::ClosePersonalShell(serial));
    assert!(web(&app).contains("another command"));
    app.surface.screen = local;
    assert!(dock(&app).contains("another command"));
}

#[test]
fn personal_shell_dock_draws_only_a_failed_end_in_the_error_tone() {
    for (end, status) in [
        (None, "Running"),
        (Some((false, "error\n")), "Exit 0"),
        (Some((true, "Exit code 1\n")), "Exit 1"),
        (Some((true, "stopped\n")), "Stopped"),
        (Some((true, "could not run sh: gone")), "Failed"),
    ] {
        let mut app = app();
        app.shell("true");
        if let Some((failed, result)) = end {
            app.tool_ended(app.latest_shell.unwrap(), failed, result);
        }
        for web in [false, true] {
            let dock = app.shell_dock(Instant::now(), web).unwrap().to_json().to_string();
            assert!(dock.contains(status), "{dock}");
            let toned = dock.contains(&format!(r#"{{"t":"{status}","s":"error"}}"#));
            assert_eq!((toned, dock.contains(r#""s":"error""#)), (end.is_some_and(|(failed, _)| failed), toned), "{dock}");
        }
    }
}

#[test]
fn personal_shell_stop_only_ends_the_command_named_by_the_latest_dock() {
    let mut app = app();
    let (tx, rx) = mpsc::channel();
    app.tx = Some(tx);
    app.shell("sleep 30");
    let old = app.personal_shell_result(Instant::now()).unwrap().serial;
    let pid = app.shells[0];
    app.shell("sleep 30");
    let latest = app.personal_shell_result(Instant::now()).unwrap().serial;
    let latest_id = format!("$ {}", app.shells[1]);
    app.on_msg(Msg::StopPersonalShell(old));
    let stale_was_ignored = app.commands.stopped.is_empty();
    app.on_msg(Msg::StopPersonalShell(latest));
    let scoped = app.commands.stopped.len() == 1 && app.commands.stopped.contains(&latest_id);
    let ev = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let stopped_latest = matches!(&ev, Ev::Shell(id, _, _) if id == &latest_id);
    app.handle(ev);
    let old_remained = app.shells == [pid];
    app.stop_shells();
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    assert!(stale_was_ignored && scoped && stopped_latest && old_remained);
    assert!(app.shells.is_empty());
    assert_eq!(app.personal_shell_result(Instant::now()).unwrap().status, "Stopped");
}

#[test]
fn pairing_code_is_only_in_the_local_tern_view() {
    use crate::app::browser_link::{Link, Window};

    let mut app = app();
    let mut link = Link::new(false, None);
    link.window = Some(Window::Invite { address: "http://127.0.0.1:1234/".into(), code: "123 456".into(), forwarding: None });
    app.commands.web = Some(link);
    let now = Instant::now();
    assert!(format!("{:?}", app.local_tern_view(None, now)).contains("123 456"));
    assert!(!format!("{:?}", app.view_for_tern(None, now)).contains("123 456"));
    assert!(!format!("{:?}", app.hidden_view(None, None, now)).contains("123 456"));
    app.surface.browser = true;
    app.submit("/web");
    assert!(format!("{:?}", app.view_for_tern(None, now)).contains("This browser is connected."));
    assert!(!app.entries.iter().any(|entry| entry.text.contains("123 456") || entry.text.contains("This browser is connected.")));
    assert!(matches!(app.commands.web.as_ref().and_then(|link| link.window.as_ref()), Some(Window::Invite { .. })));
}

fn tray_card(a: &Agent, role: Option<crate::runtime::hub::Role>, board: &str) -> Node<Msg> {
    super::cards::tray_card(a, role, board, None, false)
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

/// The node kinds of Tern's element pages (`tern docs elements/*`): their
/// `.sf-<kind>` classes are stable hooks (`tern docs styles/index`).
const TERN_KINDS: &[&str] = &[
    "agent",
    "ansi",
    "attachment",
    "avatar",
    "avatars",
    "badge",
    "block",
    "breadcrumb",
    "button",
    "buttons",
    "calendar",
    "card",
    "carousel",
    "chart",
    "checklist",
    "code",
    "col",
    "date",
    "diff",
    "doc",
    "editor",
    "effort",
    "el",
    "elapsed",
    "empty",
    "field",
    "icon",
    "image",
    "input",
    "item",
    "json",
    "kbd",
    "kv",
    "list",
    "math",
    "md",
    "media",
    "menu",
    "menubar",
    "message",
    "meter",
    "nav",
    "otp",
    "overlay",
    "pager",
    "picker",
    "prefs",
    "progress",
    "questions",
    "rate",
    "row",
    "rows",
    "rule",
    "scroll",
    "section",
    "seg",
    "select",
    "shell",
    "shimmer",
    "skeleton",
    "slider",
    "spacer",
    "spinner",
    "split",
    "stacktrace",
    "stats",
    "status",
    "suggestions",
    "switch",
    "table",
    "tabs",
    "text",
    "toast",
    "tool",
    "trace",
    "tree",
    "web",
];

fn without_css_comments(sheet: &str) -> String {
    sheet.split("/*").enumerate().map(|(i, s)| if i == 0 { s } else { s.split_once("*/").map_or("", |(_, r)| r) }).collect()
}

/// The rules of `sheet` whose selector names a class of Tern's: those with
/// one Tern says may change (its kinds' inner parts and state classes) or
/// does not document, then those with its stable `.sf-<kind>` hooks alone.
fn tern_classes(sheet: &str) -> (usize, usize) {
    let (mut fragile, mut stable) = (0, 0);
    // comments name classes too (".q-*"): they are no selector
    let text = without_css_comments(sheet);
    let mut rest = text.as_str();
    while let Some(open) = rest.find('{') {
        // a selector runs from the end of the rule before it to its brace, over as many lines as it takes
        let selector = rest[..open].rsplit('}').next().unwrap_or_default();
        rest = &rest[open + 1..];
        // an at-rule's own rules follow inside its brace
        if selector.trim_start().starts_with('@') {
            continue;
        }
        rest = rest.split_once('}').map_or("", |(_, r)| r);
        // attribute values ('collab.choice') are not classes
        let bare: String = selector.split('\'').step_by(2).collect();
        // a class starts with a letter: "0.5" is no class
        let classes: Vec<&str> = bare
            .split('.')
            .skip(1)
            .map(|c| c.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')).next().unwrap_or_default())
            .filter(|c| c.starts_with(|ch: char| ch.is_ascii_alphabetic()))
            .collect();
        let stable_hook = |c: &str| c == "sf" || c.strip_prefix("sf-").is_some_and(|k| TERN_KINDS.contains(&k));
        if classes.iter().any(|c| !stable_hook(c)) {
            fragile += 1;
        } else if !classes.is_empty() {
            stable += 1;
        }
    }
    (fragile, stable)
}

/// Keep to Tern's stable hooks (1692). #34244 permits only the rule that
/// moves the small corner beside the avatar: Tern has no stable hook for it.
#[test]
fn collab_css_writes_no_new_rule_on_tern_s_inner_classes() {
    let avatar_corner =
        ".sf-message:not(.cb-message)[data-variant='bubble'][data-side='start'].has-av:not(.continued) > .sf-msg-body { border-radius: 6px 18px 18px; }";
    assert!(SHEET.contains(avatar_corner), "only the avatar corner rule is exempt (#34244)");
    assert_eq!(tern_classes(SHEET), (1, 13), "a rule on a Tern class came or went: lower the count when one goes (1692)");
    // a rule on an inner part counts, as one on a stable hook alone does
    assert_eq!(tern_classes(".sf-tray-card[data-role='a.b'] { top: 0; }\n.sf-message[data-side='end'] { top: 0; }\n"), (1, 1));
    assert_eq!(tern_classes("@media (x) { .sf-tool .sf-tool-head { top: 0; } }\n[data-role='omp.tray.tail'] { top: 0; }\n"), (1, 0));
    // a selector list broken over lines is one rule; a comment is none
    assert_eq!(tern_classes("/* .q-pick */\n.sf-tray-card,\n[data-role='a'] { top: 0; }\n"), (1, 0));
}

/// `tern docs styles/variables` lists the readable theme tokens. The message
/// fill is documented in `elements/work`, and `--tc` under `styles` → Tones.
/// The live web page supplies `--collab-brand`. Tern uses the logo's fallback.
fn undocumented_css_variables(sheet: &str) -> (Vec<String>, Vec<String>) {
    const READ: &[&str] =
        &["accent", "bg-2", "bg-4", "live", "ok", "sf-c-accent", "sf-c-error", "sf-c-muted", "sf-c-success", "sf-c-warning", "t1", "t2", "tc", "warn"];
    const WRITE: &[&str] = &["msg-bubble", "omp-syntaxFunction", "omp-syntaxKeyword", "omp-syntaxNumber", "omp-syntaxString", "omp-syntaxType"];
    // These web text roles do not exist in Tern. Preserve the original Tern values.
    const WEB_FALLBACKS: &[(&str, &str)] =
        &[("theme-detail-size", "13px"), ("theme-detail-line", "inherit"), ("theme-badge-size", "12px"), ("theme-badge-line", "inherit")];
    let local = |name: &str| name.starts_with("collab-");
    let text = without_css_comments(sheet);
    let mut reads = Vec::new();
    let mut writes = Vec::new();
    let mut defined = Vec::new();
    for (i, _) in text.match_indices("--") {
        let suffix = &text[i + 2..];
        let name = suffix.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')).next().unwrap_or_default();
        if let Some(before) = text[..i].trim_end().strip_suffix("var(") {
            if let Some((_, fallback)) = WEB_FALLBACKS.iter().find(|(web, _)| *web == name)
                && suffix[name.len()..].trim_start().strip_prefix(',').and_then(|tail| tail.split_once(')')).is_some_and(|(value, _)| value.trim() == *fallback)
            {
                continue;
            }
            // These two old tokens may only follow their 0.9.57 replacements.
            let replacement = match name {
                "card" => "var(--bg-4",
                "page" => "var(--bg-2",
                _ => "",
            };
            if replacement.is_empty() || !before.trim_end().strip_suffix(',').is_some_and(|first| first.trim_end().ends_with(replacement)) {
                reads.push(name);
            }
        } else if suffix[name.len()..].trim_start().starts_with(':') {
            defined.push(name);
            if !local(name) && !WRITE.contains(&name) {
                writes.push(name.to_owned());
            }
        }
    }
    let reads = reads
        .into_iter()
        .filter(|n| !(*n == "collab-brand" || READ.contains(n) || WRITE.contains(n) || local(n) && defined.contains(n)))
        .map(str::to_owned)
        .collect();
    (reads, writes)
}

#[test]
fn collab_css_uses_documented_tern_variables() {
    assert_eq!(undocumented_css_variables(SHEET), (vec![], vec![]), "undocumented variable reads and writes");
    assert_eq!(
        undocumented_css_variables("a { x: var(--theme-detail-size); y: var(--theme-detail-line, 18px); z: var(--theme-badge-size, 12px); }"),
        (vec!["theme-detail-size".into(), "theme-detail-line".into()], vec![]),
    );
    assert_eq!(
        undocumented_css_variables("a { x: var(--bg-4, var(--card)); y: var(--bg-2, var(--page)); z: var(--card) var(--page); }"),
        (vec!["card".into(), "page".into()], vec![]),
    );
    assert_eq!(
        undocumented_css_variables(
            "/* var(--ignored); --ignored: 0 */ x { --collab-local: 0; --mystery: 1; color: var( --err, var(--t1)); x: var(--collab-local); }"
        ),
        (vec!["err".into()], vec!["mystery".into()]),
    );
}

/// Tern draws the same card as the terminal: its row is written once, as
/// the card opens, not per frame.
#[test]
fn a_tern_card_drawn_again_keeps_one_asks_row() {
    let mut app = app();
    app.tern = true;
    app.agent_event(
        0,
        AgentEvent::Ask {
            request_id: "r".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command": "ls"}),
            suggestions: Value::Null,
            why: String::new(),
        },
    );
    assert_eq!(app.asks.len(), 1);
    for _ in 0..3 {
        let _ = app.view();
    }
    app.ask_log.flush();
    let mut out = String::new();
    app.hub.read(|s| s.query("SELECT COUNT(*) FROM asks", 10_000, &mut out)).unwrap();
    assert_eq!(out, "COUNT(*)\n1");
}

#[test]
fn a_tern_question_shares_answers_across_pages_and_sends_once() {
    use super::super::question::{Action, OTHER};

    let mut app = super::super::preview::staged("question").unwrap();
    app.tern = true;
    app.surface.cols = 36;
    let (tx, rx) = mpsc::channel();
    app.hub.set_listener(tx);
    let id = app.questions[0].id;
    let dock = |app: &App| {
        let view = app.view();
        let dock = view.regions()[1].unwrap().to_json().to_string();
        tern_sdk::reconcile::Doc::from_view(view).unwrap();
        dock
    };
    let mut view = dock(&app);
    for text in ["@alice asks", "Where should the build write its results?", "Easy to inspect and compare.", "Dismiss"] {
        assert!(view.contains(text), "{text} missing: {view}");
    }
    assert!(!view.contains("Allow once"));
    app.on_msg(Msg::Question(id, 0, Action::Toggle(0)));
    let rendered = app.view();
    let question = rendered.regions()[1].unwrap().child_nodes().iter().find(|node| node.props()["key"] == "question").unwrap();
    let foot = question.child_nodes().iter().find(|node| node.props()["key"] == "foot").unwrap();
    assert_eq!(foot.props()["justify"], "end");
    assert_eq!(foot.props()["wrap"], true);
    assert_eq!(foot.child_nodes().iter().map(|node| node.props()["text"].as_str().unwrap()).collect::<Vec<_>>(), ["Clear choice", "Dismiss"]);
    app.on_msg(Msg::Question(id, 0, Action::Go(1)));
    view = dock(&app);
    assert!(view.contains(r#""step":1"#) && view.contains("Checks") && view.contains("Which checks should run before publishing?"));
    assert!(view.contains("Run all three providers with fakes.") && view.contains(r#""submit":"Send answers""#));
    app.on_msg(Msg::Question(id, 1, Action::Send));
    let error_view = app.view();
    let card = error_view.regions()[1].unwrap().child_nodes().iter().find(|node| node.props()["key"] == "question").unwrap();
    let body = card.child_nodes().iter().find(|node| node.props()["key"] == "body").unwrap();
    let error = body.child_nodes().iter().find(|node| node.props()["key"] == "error").unwrap();
    let span = &error.props()["spans"][0];
    assert_eq!(span["s"], "error");
    assert!(!span["t"].as_str().unwrap().is_empty());
    assert!(rx.try_recv().is_err());
    app.on_msg(Msg::Question(id, 1, Action::Toggle(0)));
    app.on_msg(Msg::Question(id, 1, Action::Toggle(1)));
    app.input.set("Keep this group draft".into());
    assert_eq!(app.on_msg(Msg::Question(id, 1, Action::EditOther)).caret, Some(OTHER));
    let editor = dock(&app);
    assert!(app.tern_question_editing() && editor.contains("\"readonly\":true"));
    let editor_view = app.view();
    let card = editor_view.regions()[1].unwrap().child_nodes().iter().find(|node| node.props()["key"] == "question").unwrap();
    let foot = card.child_nodes().iter().find(|node| node.props()["key"] == "foot").unwrap();
    assert_eq!(foot.props()["justify"], "end");
    assert_eq!(foot.props()["wrap"], true);
    app.on_msg(Msg::Question(id, 1, Action::EditText { from: 0, to: 0, text: "Clippy 🙂".into(), cursor: 9, len: 0 }));
    app.on_msg(Msg::Question(id, 1, Action::EditText { from: 0, to: 0, text: "stale".into(), cursor: 5, len: 0 }));
    assert!(dock(&app).contains("Clippy 🙂") && !dock(&app).contains("stale"));
    app.select_question_text();
    app.paste_question("old");
    assert!(dock(&app).contains(r#""text":"old""#));
    app.select_question_text();
    assert!(app.question_edit_key(KeyEvent::from(KeyCode::Char('x'))));
    assert!(dock(&app).contains(r#""text":"x""#));
    for key in [KeyCode::Backspace, KeyCode::Delete] {
        app.select_question_text();
        assert!(app.question_edit_key(KeyEvent::from(key)));
        app.paste_question("Clippy 🙂");
        assert!(dock(&app).contains(r#""text":"Clippy 🙂""#));
    }
    app.select_question_text();
    assert!(app.question_edit_key(KeyEvent::from(KeyCode::Left)));
    assert!(app.question_edit_key(KeyEvent::from(KeyCode::Char('!'))));
    app.on_msg(Msg::Send("Do not send the group draft".into()));
    assert!(rx.try_recv().is_err());
    app.on_msg(Msg::Question(id, 1, Action::SaveOther));
    assert!(!app.tern_question_editing());
    assert_eq!(app.input.text(), "Keep this group draft");
    app.on_msg(Msg::Question(id, 1, Action::Go(0)));
    assert!(dock(&app).contains(r#""answers":{"0":"0","1":["0","1","other"]}"#));
    app.on_msg(Msg::Question(id, 0, Action::Go(1)));
    let view = dock(&app);
    assert!(view.contains(r#""answers":{"0":"0","1":["0","1","other"]}"#));
    assert!(view.contains("Other: Clippy !🙂"));
    // Submit uses the app draft even if the event omits the Other value.
    let submit = serde_json::json!({"ev":"action", "sf":"s1", "id":"dock.question.body.options1", "act":"submit", "value":{"0":"0", "1":["0","1"]}});
    let fake = Fake(Default::default(), [format!("\x1b_tsp;e;{submit}\x1b\\").into_bytes()].into());
    let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    session.render(sf, app.view()).unwrap();
    let Some(Input::Msg(msg, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("native submit did not route") };
    app.on_msg(msg);
    app.on_msg(Msg::Question(id, 1, Action::Send));
    assert!(!dock(&app).contains(r#""key":"question""#));
    let answer = rx.try_recv().unwrap();
    assert_eq!(answer.mentions, ["alice"]);
    assert_eq!(answer.body, format!("The user answered question #{id}.\nStorage:\n- Text files\nChecks:\n- Format\n- Tests\n- Other:\nClippy !🙂"));
    assert!(rx.try_recv().is_err());
}

#[test]
fn tern_choice_events_pick_and_clear_radio_and_checkbox_rows() {
    use super::super::question::Action;

    let mut app = super::super::preview::staged("question").unwrap();
    app.tern = true;
    let change = |page: usize, value: Value| serde_json::json!({"ev": "change", "sf": "s1", "id": format!("dock.question.body.options{page}"), "item": page.to_string(), "value": value});
    let action = |page: usize, act: &str| serde_json::json!({"ev": "action", "sf": "s1", "id": format!("dock.question.body.options{page}"), "item": page.to_string(), "act": act});
    let click = |id: &str| serde_json::json!({"ev": "action", "sf": "s1", "id": id, "act": "click"});
    let id = app.questions[0].id;
    let view = |app: &App| app.view().regions()[1].unwrap().to_json().to_string();
    app.on_msg(Msg::Question(id, 0, Action::Other(" \t".into())));
    let dock = view(&app);
    assert!(dock.contains(r#""answers":{}"#));
    assert_eq!(dock.matches(r#""required":true"#).count(), 2);
    assert_eq!(dock.matches(r#"{"value":"other","label":"Other…"}]"#).count(), 2, "Other must be the last choice: {dock}");

    let picks = [
        (change(0, serde_json::json!("other")), 0, r#"{"0":"other"}"#),
        (click("dock.question.foot.clear"), 0, "{}"),
        (change(0, serde_json::json!("0")), 0, r#"{"0":"0"}"#),
        (click("dock.question.foot.clear"), 0, "{}"),
        (change(0, serde_json::json!("1")), 0, r#"{"0":"1"}"#),
        (action(0, "next"), 1, r#"{"0":"1"}"#),
        (action(1, "back"), 0, r#"{"0":"1"}"#),
        (action(0, "next"), 1, r#"{"0":"1"}"#),
        (change(1, serde_json::json!(["0"])), 1, r#"{"0":"1","1":["0"]}"#),
        (change(1, serde_json::json!(["0", "other"])), 1, r#"{"0":"1","1":["0","other"]}"#),
        (change(1, serde_json::json!(["0", "1", "other"])), 1, r#"{"0":"1","1":["0","1","other"]}"#),
        (change(1, serde_json::json!(["1", "other"])), 1, r#"{"0":"1","1":["1","other"]}"#),
        (change(1, serde_json::json!(["1"])), 1, r#"{"0":"1","1":["1","other"]}"#),
        (click("dock.question.foot.clear"), 1, r#"{"0":"1","1":["1"]}"#),
    ];
    let events = picks.iter().map(|(event, ..)| format!("\x1b_tsp;e;{event}\x1b\\").into_bytes());
    let fake = Fake(Default::default(), events.collect());
    let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    for (event, step, answers) in picks {
        session.render(sf, app.view()).unwrap();
        let Some(Input::Msg(msg, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("no route for {event}") };
        app.on_msg(msg);
        match &event["value"] {
            value if value == "other" => {
                assert!(app.tern_question_editing());
                app.paste_question("Scratch folder\nSecond line");
                app.on_msg(Msg::Question(id, 0, Action::SaveOther));
                assert!(view(&app).contains("Other: Scratch folder…") && !view(&app).contains("Second line"));
            }
            value if value == &serde_json::json!(["0", "other"]) => {
                assert!(app.tern_question_editing());
                app.paste_question("Clippy");
                app.on_msg(Msg::Question(id, 1, Action::SaveOther));
            }
            value if value == &serde_json::json!(["1"]) => {
                assert!(app.tern_question_editing());
                assert!(view(&app).contains("Clippy"));
                app.on_msg(Msg::Question(id, 1, Action::BackOther));
            }
            _ => assert!(!app.tern_question_editing()),
        }
        let dock = view(&app);
        assert!(dock.contains(&format!(r#""step":{step}"#)), "{dock}");
        assert!(dock.contains(&format!(r#""answers":{answers}"#)), "{dock}");
    }
}

#[test]
fn a_tern_question_waits_behind_permission_and_can_be_dismissed() {
    use super::super::question::Action;

    let mut app = super::super::preview::staged("question").unwrap();
    app.tern = true;
    app.submit("/poll Run checks? | yes | no");
    let id = app.questions[0].id;
    let (tx, rx) = mpsc::channel();
    app.hub.set_listener(tx);
    app.agent_event(
        0,
        AgentEvent::Ask {
            request_id: "1".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command":"cargo fmt --check"}),
            suggestions: Value::Null,
            why: String::new(),
        },
    );
    let order = |app: &App| {
        app.view().regions()[1]
            .unwrap()
            .child_nodes()
            .iter()
            .filter_map(|n| match n.props().get("key")?.as_str()? {
                key if key.starts_with("ask") => Some("ask"),
                "question" => Some("question"),
                "ballot" => Some("ballot"),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(order(&app), ["ask", "ballot"]);
    app.answer(false, false);
    assert_eq!(order(&app), ["question", "ballot"]);
    app.on_msg(Msg::Question(id, 0, Action::Close));
    assert_eq!(order(&app), ["ballot"]);
    assert_eq!(rx.try_recv().unwrap().body, format!("The user closed question #{id} without an answer."));
}

fn keyed<'a>(node: &'a Value, key: &str) -> &'a Value {
    node["c"].as_array().and_then(|kids| kids.iter().find(|n| n["p"]["key"] == key)).unwrap_or(&Value::Null)
}

/// The composer bar's facts (`omp.composer.extras`) in the view's dock:
/// the group's segs are there, as omp's status line is.
fn extras(app: &App) -> Value {
    fn find<'a>(v: &'a Value, role: &str) -> Option<&'a Value> {
        if v["p"]["role"] == role {
            return Some(v);
        }
        v["c"].as_array()?.iter().find_map(|v| find(v, role))
    }
    let role = screen_role!(app.surface.browser, "composer.extras");
    let dock = app.view().regions()[1].unwrap().to_json();
    dock.as_array().into_iter().flatten().find_map(|v| find(v, role)).or_else(|| find(&dock, role)).expect("the composer bar's facts").clone()
}

#[test]
fn only_the_empty_composer_shows_the_tab_suggestion() {
    let mut app = App::offline(&["ann"]);
    let dock = |app: &App| app.view().regions()[1].unwrap().to_json().to_string();
    assert!(dock(&app).contains(r#""placeholder":"@name · / menu · $ shell""#));
    app.agent_event(0, AgentEvent::Suggestion("Run the checks".into()));
    let normal = dock(&app);
    assert!(normal.contains(r#""placeholder":"⇥ Tab  @ann Run the checks""#));
    assert!(!normal.contains(r#""k":"suggestions""#));
    app.searching = Some(String::new());
    let search = dock(&app);
    assert!(search.contains(r#""placeholder":"Search what you sent (Esc: your draft back)""#));
    assert!(!search.contains("⇥ Tab"));
}

#[test]
fn suggestions_show_the_newest_three_with_full_activation_text() {
    let mut app = TerminalApp::offline(&["ann", "bob", "carol", "dave", "erin", "fern", "gail"]);
    app.surface.cols = 52;
    let text = "再🙂".repeat(30) + " ending";
    for i in 0..5 {
        app.agent_event(i, AgentEvent::Suggestion(text.clone() + "\nsecond line"));
    }
    let view = app.view();
    let dock = view.regions()[1].unwrap().to_json();
    let nodes = dock["c"].as_array().unwrap();
    let composer = nodes.iter().find(|n| n["p"]["role"] == "omp.editor").unwrap();
    let placeholder = keyed(composer, "ed")["p"]["placeholder"].as_str().unwrap();
    assert!(placeholder.starts_with("⇥ Tab  @erin ") && placeholder.ends_with('…'));
    assert!(unicode_width::UnicodeWidthStr::width(placeholder) <= 40);
    let next = keyed(keyed(&dock, "next"), "chips");
    assert_eq!(next["k"], "suggestions");
    let items = next["p"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    for (item, name) in items.iter().zip(["dave", "carol"]) {
        assert_eq!(item["id"], format!("@{name} {text}"));
        let label = item["text"].as_str().unwrap();
        assert!(label.starts_with(&format!("@{name} ")) && label.ends_with('…'));
        assert!(unicode_width::UnicodeWidthStr::width(label) <= 40);
    }
    app.on_msg(Msg::Suggest(items[0]["id"].as_str().unwrap().into()));
    assert_eq!(app.input.text(), format!("@dave {text}"));
    app.agents[3].status = Status::Working;
    let send = |app: &mut App, expected: String| {
        app.on_msg(Msg::Send(app.input.text().to_owned()));
        let mut recent = Vec::new();
        app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
        assert_eq!(recent[0].body, expected);
    };
    send(&mut app, format!("@dave {text}"));
    app.input.clear();
    let rows = app.queue_lines(48);
    let line = &rows[0].0;
    assert!(line.width() <= 48);
    let line = line.to_string();
    assert!(line.starts_with("  @carol") && line.contains("@bob") && !line.contains("@erin") && !line.contains("@ann"));
    app.key(KeyEvent::from(KeyCode::Tab));
    assert_eq!(app.input.text(), format!("@erin {text}"));
    app.agents[4].status = Status::Working;
    app.input.insert('!');
    send(&mut app, format!("@erin {text}!"));
}

/// The same suggestion inputs for the screenshots and frame measurements.
#[test]
#[ignore = "run in a Tern or terminal pane, or measure on a quiet core"]
fn suggestion_scene_cost() {
    use std::sync::atomic::Ordering::Relaxed;

    let names = ["ann", "bob", "carol"];
    let mut app = TerminalApp::offline(&names);
    app.tern = std::env::var_os("SUGGEST_TERMINAL").is_none();
    app.entry("robin", None, Kind::Mine, "Review the example".into(), String::new());
    let count: usize = std::env::var("SUGGEST_COUNT").map_or(3, |n| n.parse().unwrap());
    let long = "Explain which input reproduces the issue before changing the lexer and add a regression test for it";
    let items = if std::env::var_os("SUGGEST_WRAP").is_some() {
        [
            "Show which Windows workflows would catch a regression in the newest fixture with the change applied",
            "Work through how wide inputs cross the window boundary without hiding the next message in the composer",
            long,
        ]
    } else {
        ["Read the lexer", "Run the tests", long]
    };
    let soon = std::env::var_os("SUGGEST_EXPIRES").map(|_| Instant::now() - (crate::app::SUGGESTION_TTL - Duration::from_secs(5)));
    for (i, text) in items.into_iter().take(count).enumerate() {
        if let Some(received) = soon {
            app.remember_suggestion(names[i], text, received);
        } else {
            app.agent_event(i, AgentEvent::Suggestion(text.into()));
        }
    }
    if let Ok(loops) = std::env::var("COLLAB_BENCH_LOOPS") {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
        let now = Instant::now(); // The loop already reads this clock for recap.
        let mut frame = || {
            std::hint::black_box(app.suggestion_tick(std::hint::black_box(now)));
            if app.tern {
                std::hint::black_box(app.view());
            } else {
                std::hint::black_box(term.draw(|f| app.draw(f)).unwrap());
            }
        };
        frame();
        let (a, b) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
        let start = Instant::now();
        for _ in 0..loops.parse::<usize>().unwrap() {
            frame();
        }
        let elapsed = start.elapsed().as_nanos();
        println!("COLLAB_BENCH {} {} {elapsed}", crate::ALLOCS.load(Relaxed) - a, crate::ALLOC_BYTES.load(Relaxed) - b);
    } else if app.tern {
        let session = connect().expect("run in a Tern pane");
        let (_tx, rx) = mpsc::channel();
        app.run_tsp(session, rx, &mut None, &mut false, None).unwrap();
    } else {
        let mut term = ratatui::init();
        if soon.is_some() {
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(15));
                drop(tx);
            });
            app.run(&mut term, &rx).unwrap();
        } else {
            term.draw(|f| app.draw(f)).unwrap();
            std::thread::sleep(Duration::from_secs(15));
        }
        ratatui::restore();
    }
}

/// Deterministic transcript for Tern's hover and clipboard scenario.
#[test]
#[ignore = "run in a Tern pane"]
fn message_copy_fixture() {
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    app.entry("robin", None, Kind::Mine, "Person fixture".into(), String::new());
    app.entry("alice", None, Kind::Post { to_me: false }, "Group fixture".into(), String::new());
    let reply = app.entry("bob", None, Kind::Post { to_me: true }, "[answer] Reply fixture".into(), "Reply fixture".into());
    let folded = app.entry("bob", None, Kind::Text, "Folded fixture\n\nFull closing text".into(), String::new());
    app.entries[folded].fold = true;
    app.entry("alice", None, Kind::Text, "Latest fixture".into(), String::new());
    if std::env::var_os("COPY_INBOX").is_some() {
        app.on_msg(Msg::Inbox);
        app.on_msg(Msg::Read(Some(reply)));
    }
    let mut session = connect().expect("run in a Tern pane");
    let sf = session.open(SurfaceOptions::inline().title("Message copy").role("omp.session")).unwrap();
    session.stylesheet(sf, "collab", Some(SHEET)).unwrap();
    session.render(sf, app.view()).unwrap();
    std::thread::sleep(Duration::from_secs(20));
}

/// The Tasks sheet with root tasks and working buttons, for
/// tests/tern-plan-delegation.sh: Tern's shot cannot press Ctrl+T.
/// PLANS_ALONE=1: a group of one.
/// PLANS_LAYOUT=1: a delegated root and two long titles for layout shots.
#[test]
#[ignore = "run in a Tern pane"]
fn plan_delegation_fixture() {
    let mut app = App::offline(&["ann", "bob"]);
    app.hub.set_person("robin");
    let mut t = String::new();
    app.hub.add_task("Parser", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.add_task("Lexer: tokens and spans", "robin", Some(1), &[], i64::MAX, &mut t).unwrap();
    app.hub.add_task("Docs: the merge flow, with the review and the restart after it", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.write(|s| s.claim(2, "ann", &mut t)).unwrap();
    if std::env::var_os("PLANS_LAYOUT").is_some() {
        app.hub.add_task("Windows doğrulaması: çıktı, çalışma ağacı ve bağımsız plan incelemesi", "robin", None, &[], i64::MAX, &mut t).unwrap();
        app.change_plan_delegation(1, false);
    }
    if std::env::var_os("PLANS_ALONE").is_some() {
        app.agents[1].removed = true;
    }
    if std::env::var_os("PLANS_UNREAD").is_some() {
        app.hub.write(|s| s.exec("ALTER TABLE tasks RENAME COLUMN plan_delegate_through TO hidden_through")).unwrap();
    }
    app.panel = Some((Panel::Tasks, 0));
    let session = connect().expect("run in a Tern pane");
    let (_tx, rx) = std::sync::mpsc::channel();
    app.run_tsp(session, rx, &mut None, &mut false, None).unwrap();
}

/// The board pill over the composer for the shot of 1640: every task done
/// draws none; BOARD_OPEN=1 adds an open task, which draws it.
#[test]
#[ignore = "run in a Tern pane"]
fn board_pill_fixture() {
    let mut app = App::offline(&["ann", "bob"]);
    let mut t = String::new();
    for (id, title) in [(1, "Lexer: tokens and spans"), (2, "Docs: the merge flow")] {
        app.hub.add_task(title, "robin", None, &[], i64::MAX, &mut t).unwrap();
        app.hub.write(|s| s.claim(id, "ann", &mut t)).unwrap();
        app.hub.write(|s| s.done(id, "ann", Some("n"), None, &mut t)).unwrap();
    }
    if std::env::var_os("BOARD_OPEN").is_some() {
        app.hub.add_task("Parser: the EOF case", "robin", None, &[], i64::MAX, &mut t).unwrap();
    }
    app.panel = None;
    let session = connect().expect("run in a Tern pane");
    let (_tx, rx) = std::sync::mpsc::channel();
    app.run_tsp(session, rx, &mut None, &mut false, None).unwrap();
}

fn file_call(app: &mut App, member: usize, id: &str, name: &str, input: Value) {
    app.agent_event(member, AgentEvent::ToolUse { id: id.into(), name: name.into(), input });
}

#[test]
fn tern_groups_file_reads_by_member_and_merges_ranges() {
    use serde_json::json;

    let mut app = App::offline(&["ann", "bob"]);
    file_call(&mut app, 0, "r1", "Read", json!({"file_path":"src/parser.rs","offset":1,"limit":12}));
    let view = app.view();
    let first = view.regions()[0].unwrap().child_nodes().iter().find(|n| n.kind() == "tool").unwrap();
    assert!(first.props()["title"].as_str().unwrap().ends_with("Read"));
    assert_eq!(first.props()["target"], "src/parser.rs:1-12");
    let key = first.props()["key"].clone();

    file_call(&mut app, 1, "bob", "Read", json!({"file_path":"bob.rs"}));
    file_call(&mut app, 0, "r2", "Read", json!({"file_path":"src/parser.rs","offset":40,"limit":11}));
    file_call(&mut app, 0, "r3", "read_file", json!({"Path":"src/token.rs","StartLine":3,"EndLine":8}));
    app.agent_event(0, AgentEvent::ToolResult { id: "r2".into(), is_error: true, text: "Permission denied".into() });

    let view = app.view();
    let tools: Vec<_> = view.regions()[0].unwrap().child_nodes().iter().filter(|n| n.kind() == "tool").collect();
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0].props()["key"], key);
    assert_eq!(tools[0].props()["status"], "error");
    let group = tools[0].to_json().to_string();
    for expected in ["Read (2)", "src/parser.rs:1-12,40-50", "src/token.rs:3-8", "Permission denied"] {
        assert!(group.contains(expected), "missing {expected}: {group}");
    }
    assert!(!group.contains("bob.rs"));
    assert_eq!(tools[1].props()["target"], "bob.rs");

    let output = |app: &App| {
        let view = app.view();
        let card = view.regions()[0].unwrap().child_nodes().iter().find(|n| n.props()["key"] == key).unwrap();
        card.child_nodes().iter().find(|n| n.props()["key"] == "out").unwrap().child_nodes().len()
    };
    assert_eq!(output(&app), 0);
    app.on_msg(Msg::Entry(key.as_u64().unwrap(), EntryAction::Unfold(true)));
    assert_eq!(output(&app), 3);
}

#[test]
fn tern_read_groups_stop_at_a_members_work_boundaries() {
    use serde_json::json;

    let mut app = App::offline(&["ann"]);
    let read = |app: &mut App, id: &str, path: &str| file_call(app, 0, id, "Read", json!({"file_path":path}));
    read(&mut app, "1", "a.rs");
    file_call(&mut app, 0, "bash", "Bash", json!({"command":"git status"}));
    read(&mut app, "2", "b.rs");
    app.agent_event(0, AgentEvent::Thinking("Next file".into()));
    read(&mut app, "3", "c.rs");
    app.agent_event(0, AgentEvent::Text("One more file.".into()));
    read(&mut app, "4", "d.rs");
    app.entry("robin", None, Kind::Mine, "A new turn.".into(), String::new());
    read(&mut app, "5", "e.rs");
    let view = app.view();
    let targets: Vec<_> = view.regions()[0].unwrap().child_nodes().iter().filter(|n| n.kind() == "tool").map(|n| &n.props()["target"]).collect();
    assert_eq!(targets, ["a.rs", "git status", "b.rs", "c.rs", "d.rs", "e.rs"]);
}

/// Tern's work folds for 1944: ann reads and runs a command, bob replies,
/// then ann reads again and thinks, all while ann works.
#[test]
#[ignore = "run in a Tern pane"]
fn work_fold_fixture() {
    use serde_json::json;

    let mut app = App::offline(&["ann", "bob"]);
    file_call(&mut app, 0, "r1", "Read", json!({"file_path":"src/lexer.rs"}));
    app.agent_event(0, AgentEvent::ToolResult { id: "r1".into(), is_error: false, text: "fn lex() {}".into() });
    app.agent_event(0, AgentEvent::Thinking("The parser needs the tokens first.".into()));
    file_call(&mut app, 0, "r2", "Read", json!({"file_path":"src/token.rs"}));
    app.agent_event(0, AgentEvent::ToolResult { id: "r2".into(), is_error: false, text: "enum Token {}".into() });
    app.agent_event(1, AgentEvent::Text("Done with the docs.".into()));
    file_call(&mut app, 0, "r3", "Read", json!({"file_path":"src/parser.rs"}));
    app.agent_event(0, AgentEvent::ToolResult { id: "r3".into(), is_error: false, text: "fn parse() {}".into() });
    file_call(&mut app, 0, "sh", "Bash", json!({"command":"cargo test"}));
    let session = connect().expect("run in a Tern pane");
    let (_tx, rx) = std::sync::mpsc::channel();
    app.run_tsp(session, rx, &mut None, &mut false, None).unwrap();
}

/// Tern's work folds for 1947: ann reads and starts a thought, bob reads and
/// replies, then ann's thought streams on.
#[test]
#[ignore = "run in a Tern pane"]
fn streaming_thought_fixture() {
    use crate::runtime::member::Preview;
    use serde_json::json;

    let mut app = App::offline(&["ann", "bob"]);
    app.tern = true;
    let delta = |s: &str| AgentEvent::Preview(Preview::ThoughtDelta(s.into()));
    file_call(&mut app, 0, "r1", "Read", json!({"file_path":"src/lexer.rs"}));
    app.agent_event(0, AgentEvent::ToolResult { id: "r1".into(), is_error: false, text: "fn lex() {}".into() });
    app.agent_event(0, delta("**Tracing the parser**\n\nThe parser needs the tokens first."));
    file_call(&mut app, 1, "r2", "Read", json!({"file_path":"README.md"}));
    app.agent_event(1, AgentEvent::ToolResult { id: "r2".into(), is_error: false, text: "# Docs".into() });
    app.agent_event(1, AgentEvent::Text("Done with the docs.".into()));
    app.agent_event(0, delta(" Then the lexer must stop at EOF, and the tokens keep their spans."));
    let session = connect().expect("run in a Tern pane");
    let (_tx, rx) = std::sync::mpsc::channel();
    app.run_tsp(session, rx, &mut None, &mut false, None).unwrap();
}

/// An Edit while ann writes it (1934): its new text's third line is
/// half written. COLLAB_EDIT_DONE ends the call; COLLAB_EDIT_TERM draws
/// the terminal instead of Tern.
#[test]
#[ignore = "capture in Tern or a terminal"]
fn live_edit_fixture() {
    use crate::runtime::member::PartialCall;
    use serde_json::json;

    let mut app = App::offline(&["ann"]);
    app.entry("robin", None, Kind::Mine, "Raise the retry limit and log each retry.".into(), String::new());
    let old = "fn retry(op: &Op) -> Result<()> {\n    let limit = 3;\n    for _ in 0..limit {\n        op.run()?;\n    }\n";
    let new = "fn retry(op: &Op) -> Result<()> {\n    let limit = 5;\n    for n in 0..limit {\n        log::info!(\"retry {n} of {limit}\");\n        op.run()?;\n    }\n";
    let input = json!({ "file_path": "src/retry.rs", "old_string": old, "new_string": new });
    let raw = input.to_string();
    let done = std::env::var_os("COLLAB_EDIT_DONE").is_some();
    let at = raw.find("log::info").unwrap();
    let cut = if done { raw.len() } else { at + 6 };
    app.agents[0].status = Status::Working;
    let mut call = PartialCall::new("Edit");
    for (k, piece) in raw.as_bytes()[..cut].chunks(8).enumerate() {
        if call.feed(std::str::from_utf8(piece).unwrap()) || k == 0 {
            app.agent_event(0, call.preview("e1", "Edit".into(), k == 0));
        }
    }
    if done {
        app.agent_event(0, AgentEvent::ToolUse { id: "e1".into(), name: "Edit".into(), input });
        app.agent_event(0, AgentEvent::ToolResult { id: "e1".into(), is_error: false, text: "ok".into() });
    }
    show_edit(app);
}

/// Two finished edit cards that hide a fake key's body (1963): an Edit
/// whose key keeps its BEGIN line, and a notebook cell with a key after
/// its first line. COLLAB_EDIT_TERM draws the terminal instead of Tern.
#[test]
#[ignore = "capture in Tern or a terminal"]
fn hidden_key_edit_fixture() {
    use serde_json::json;

    let mut app = App::offline(&["ann"]);
    app.entry("robin", None, Kind::Mine, "Rotate the test key.".into(), String::new());
    let pem = |body: &str| format!("-----BEGIN PRIVATE KEY-----\n{body}\n-----END PRIVATE KEY-----\n");
    let calls = [
        ("Edit", json!({ "file_path": "tests/fake.pem", "old_string": pem("FAKEOLDBODYFAKEOLDBODY"), "new_string": pem("FAKENEWBODYFAKENEWBODY") })),
        ("NotebookEdit", json!({ "notebook_path": "tests/fake.ipynb", "new_source": format!("key = '''\n{}'''\n", pem("FAKECELLBODYFAKECELL")) })),
    ];
    for (n, (name, input)) in calls.into_iter().enumerate() {
        let id = format!("e{n}");
        app.agent_event(0, AgentEvent::ToolUse { id: id.clone(), name: name.into(), input });
        app.agent_event(0, AgentEvent::ToolResult { id, is_error: false, text: "ok".into() });
    }
    show_edit(app);
}

/// Shows `app` in Tern, or in the terminal for 12 s with COLLAB_EDIT_TERM.
fn show_edit(app: App) {
    let mut app = TerminalApp::new(app);
    if std::env::var_os("COLLAB_EDIT_TERM").is_some() {
        crossterm::execute!(std::io::stdout(), crossterm::terminal::EnterAlternateScreen).unwrap();
        let mut term = ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(std::io::stdout())).unwrap();
        term.clear().unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        std::thread::sleep(Duration::from_secs(12));
        crossterm::execute!(std::io::stdout(), crossterm::terminal::LeaveAlternateScreen).unwrap();
        return;
    }
    app.tern = true;
    let session = connect().expect("run in a Tern pane");
    let (_tx, rx) = std::sync::mpsc::channel();
    app.run_tsp(session, rx, &mut None, &mut false, None).unwrap();
}

/// Another member's reply or post ends Tern's work fold: a read after it
/// opens a group in the new fold, not one in the fold above (#24547).
#[test]
fn tern_read_groups_end_where_tern_s_work_fold_ends() {
    use serde_json::json;

    for between in ["reply", "post"] {
        let mut app = App::offline(&["ann", "bob"]);
        let read = |app: &mut App, id: &str, path: &str| file_call(app, 0, id, "Read", json!({"file_path":path}));
        read(&mut app, "1", "a.rs");
        match between {
            "reply" => app.agent_event(1, AgentEvent::Text("Done with the lexer.".into())),
            _ => {
                let id = app.hub.post("bob", "finding", "The lexer is done.").unwrap();
                app.posted(crate::app::Posted {
                    id,
                    author: "bob".into(),
                    kind: "finding".into(),
                    body: "The lexer is done.".into(),
                    mentions: Vec::new(),
                    about: Default::default(),
                });
            }
        }
        read(&mut app, "2", "b.rs");
        let view = app.view();
        let nodes = view.regions()[0].unwrap().child_nodes();
        let at = |f: &dyn Fn(&Node<Msg>) -> bool| nodes.iter().position(f).unwrap_or_else(|| panic!("{between}: {nodes:?}"));
        let read = |path: &'static str| move |n: &Node<Msg>| n.kind() == "tool" && n.props().get("target").is_some_and(|t| t == path);
        let (a, b) = (at(&read("a.rs")), at(&read("b.rs")));
        let said = at(&|n| n.to_json().to_string().contains("lexer"));
        assert!(a < said && said < b, "{between}: a.rs {a}, bob {said}, b.rs {b}");
    }
}

/// A thought that streams on after another member's reply ends Tern's work
/// fold goes on at the end, not inside the closed "Worked" group (#24637).
#[test]
fn a_streaming_thought_moves_below_a_reply_that_ends_its_fold() {
    use crate::runtime::member::Preview;

    let mut app = App::offline(&["ann", "bob"]);
    app.tern = true;
    let delta = |s: &str| AgentEvent::Preview(Preview::ThoughtDelta(s.into()));
    let order = |app: &App| {
        let view = app.view();
        let nodes = view.regions()[0].unwrap().child_nodes();
        let at = |s: &str| nodes.iter().position(|n| n.to_json().to_string().contains(s)).unwrap_or_else(|| panic!("{s}: {nodes:?}"));
        (at("Inspecting the parser."), at("Done with the lexer."))
    };
    app.agent_event(0, delta("Inspecting the parser."));
    let first = app.thoughts[0].row.unwrap();
    // bob's read is a step: it keeps Tern's fold open, so the thought stays
    file_call(&mut app, 1, "r1", "Read", serde_json::json!({"file_path":"docs.md"}));
    app.agent_event(0, delta(" Then the lexer."));
    assert_eq!(app.thoughts[0].row, Some(first), "a step after it: the thought stays");
    app.agent_event(1, AgentEvent::Text("Done with the lexer.".into()));
    let (thought, reply) = order(&app);
    assert!(thought < reply);
    app.agent_event(0, delta(" Next the tokens."));
    let (thought, reply) = order(&app);
    assert!(reply < thought, "thought {thought}, reply {reply}");
    let row = app.thoughts[0].row.unwrap();
    assert!(row > first);
    assert_eq!(app.entries[row].text, "Inspecting the parser. Then the lexer. Next the tokens.");
    assert!(app.entries[first].text.is_empty());
    app.agent_event(0, AgentEvent::Thinking("Inspecting the parser. Then the lexer. Next the tokens.".into()));
    assert_eq!(app.entries[row].text, "Inspecting the parser. Then the lexer. Next the tokens.");
}

#[test]
fn tern_read_group_count_and_key_follow_the_drawn_window() {
    use serde_json::json;

    let mut app = App::offline(&["ann"]);
    for i in 0..=SHOWN {
        app.entry("ann", Some(0), Kind::Tool(ToolState::Ok), format!("Read file{i}.rs"), json!({"file_path":format!("file{i}.rs")}).to_string());
    }
    let view = app.view();
    let tools: Vec<_> = view.regions()[0].unwrap().child_nodes().iter().filter(|n| n.kind() == "tool").collect();
    assert_eq!(tools.len(), 1);
    let first = app.entries.len() - SHOWN;
    let serial = app.entries[first].serial;
    assert_eq!(tools[0].props()["title"], format!("Read ({SHOWN})"));
    assert_eq!(tools[0].props()["key"], serial);
    let rows = tools[0].child_nodes().iter().find(|n| n.props()["key"] == "files").unwrap().child_nodes();
    assert_eq!(rows.len(), SHOWN);
    assert!(!tools[0].to_json().to_string().contains("file0.rs"));
    app.drop_oldest(first + 1);

    let view = app.view();
    let card = view.regions()[0].unwrap().child_nodes().iter().find(|n| n.kind() == "tool").unwrap();
    assert_eq!(card.props()["key"], app.entries[0].serial);
}

#[test]
fn a_retired_read_group_toggle_is_discarded_once_after_redraw() {
    use serde_json::json;
    use tern_sdk::reconcile::Doc;

    for nested in [false, true] {
        let mut app = App::offline(&["ann"]);
        file_call(&mut app, 0, "1", "Read", json!({"file_path":"a.rs"}));
        file_call(&mut app, 0, "2", "Read", json!({"file_path":"b.rs"}));
        let first = app.entries.len() - 2;
        let serial = app.entries[first].serial;
        let survivor = app.entries[first + 1].serial;
        let group = format!("main.{serial}");
        let out = format!("{group}.out");
        let child = format!("{out}.{survivor}");
        let id = if nested { &child } else { &out };
        let toggle = |id| format!("\x1b_tsp;e;{}\x1b\\", json!({"ev":"toggle","sf":"s1","id":id,"collapsed":false})).into_bytes();
        let fake = Fake(Default::default(), vec![toggle(&out), toggle(&format!("{child}.unknown")), toggle(id), toggle(id)]);
        let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
        let sf = session.open(SurfaceOptions::inline()).unwrap();
        session.render(sf, app.view()).unwrap();
        let Some(Input::Msg(msg, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("no route for {out}") };
        app.on_msg(msg);
        assert_eq!(app.opened, [first]);

        let view = app.view();
        let doc = Doc::from_view(view.clone()).unwrap();
        let region = doc.regions()[0].as_ref().unwrap();
        let card = region.children().iter().find(|n| n.id() == group).unwrap();
        let output = card.children().iter().find(|n| n.id() == out).unwrap();
        assert!(output.children().iter().any(|n| n.id() == child));
        session.render(sf, view).unwrap();
        app.drop_oldest(first + 1);
        session.render(sf, app.view()).unwrap();
        assert_eq!(app.entries[0].serial, survivor);

        let mut visible = true;
        for expected in [false, true, true] {
            let Some(Input::Event(event)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("stale route for {id}") };
            app.terminal_event(event, session.surface_id(sf), &mut visible);
            assert!(app.opened.is_empty(), "{id} opened the surviving call");
            assert_eq!(app.surface.discarded_entry_actions.len(), usize::from(expected), "{id}");
            assert_eq!(app.surface.discarded_entry_actions.contains(&("unfold", serial)), expected, "{id}");
        }
    }
}

/// Tern's work runs for the shot of 1596: ann's run of seven steps, then
/// a run of ann's and bob's steps mixed.
#[test]
#[ignore = "run in a Tern pane"]
fn work_owner_fixture() {
    use crate::runtime::member::AgentEvent;
    let mut app = App::offline(&["ann", "bob"]);
    let call = |id: &str, name: &str, input: serde_json::Value| AgentEvent::ToolUse { id: id.into(), name: name.into(), input };
    let done = |id: &str| AgentEvent::ToolResult { id: id.into(), is_error: false, text: "ok".into() };
    let bash = |id: &str, cmd: &str| call(id, "Bash", serde_json::json!({ "command": cmd }));
    app.entry("robin", None, Kind::Mine, "@ann go".into(), String::new());
    app.agent_event(0, AgentEvent::Thinking("**Reading the lexer**".into()));
    app.agent_event(0, call("1", "Read", serde_json::json!({ "file_path": "src/lexer.rs" })));
    app.agent_event(0, done("1"));
    app.agent_event(0, call("2", "Grep", serde_json::json!({ "pattern": "Eof", "path": "src" })));
    app.agent_event(0, done("2"));
    app.agent_event(0, AgentEvent::Thinking("**Checking the tests**".into()));
    for (id, cmd) in [("3", "cargo nextest run lexer"), ("4", "git status --short"), ("5", "cargo clippy -q")] {
        app.agent_event(0, bash(id, cmd));
        app.agent_event(0, done(id));
    }
    app.agent_event(0, AgentEvent::Text("The lexer reads EOF once.".into()));
    app.entry("robin", None, Kind::Mine, "@all go".into(), String::new());
    app.agent_event(0, AgentEvent::Thinking("**Reading the parser**".into()));
    app.agent_event(1, AgentEvent::Thinking("**Checking the board**".into()));
    app.agent_event(0, bash("6", "cargo nextest run parser"));
    app.agent_event(1, bash("7", "git log -3 --oneline"));
    app.agent_event(0, done("6"));
    app.agent_event(1, done("7"));
    app.agent_event(1, AgentEvent::Text("The board is clear.".into()));
    let session = connect().expect("run in a Tern pane");
    let (_tx, rx) = std::sync::mpsc::channel();
    app.run_tsp(session, rx, &mut None, &mut false, None).unwrap();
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
    let terminal = super::super::buffer_text(term.backend().buffer(), false);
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

#[test]
#[ignore = "measure one renderer at a time on a quiet core"]
fn permission_frame_cost() {
    use crate::app::{AgentEvent, Value};
    use std::sync::atomic::Ordering::Relaxed;

    let mut app = TerminalApp::offline(&["alice"]);
    app.tern = std::env::var_os("APPROVAL_TERN").is_some();
    app.agent_event(
        0,
        AgentEvent::Ask {
            request_id: "1".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command":"cargo fmt --check"}),
            suggestions: Value::Null,
            why: String::new(),
        },
    );
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    let mut frame = || {
        if app.tern {
            std::hint::black_box(app.view());
        } else {
            std::hint::black_box(terminal.draw(|f| app.draw(f)).unwrap());
        }
    };
    frame();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = std::time::Instant::now();
    let n = 3_000;
    for _ in 0..n {
        frame();
    }
    let elapsed = start.elapsed();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
    eprintln!(
        "{:.1} us / {:.1} allocations / {:.1} bytes per frame",
        elapsed.as_secs_f64() * 1e6 / n as f64,
        allocs as f64 / n as f64,
        bytes as f64 / n as f64
    );
}

type ApprovalCase = (crate::harness::Kind, &'static str, &'static str, &'static str, serde_json::Value);

fn approval_cases() -> Vec<ApprovalCase> {
    use crate::harness::Kind::{Antigravity as A, Claude as C, OpenAi as O};
    use serde_json::{Value, json};

    vec![
        (C, "Bash", "Run a command", "cargo fmt --check", json!({"command":"cargo fmt --check"})),
        (O, "Bash", "Run a command", "git status --short", json!({"command":"git status --short"})),
        (A, "run_command", "Run a command", "cargo check", json!({"CommandLine":"cargo check"})),
        (C, "Read", "Read a file", "notes.txt", json!({"file_path":"notes.txt"})),
        (O, "Read", "Read a file", "outside.png", json!({"file_path":"outside.png"})),
        (A, "read_file", "Read a file", "example.rs:2-4", json!({"Path":"example.rs", "StartLine":2,"EndLine":4})),
        (A, "view_file", "Read a file", "", Value::Null),
        (C, "Write", "Write a file", "notes.txt", json!({"file_path":"notes.txt","content":"A note"})),
        (A, "write_file", "Write a file", "notes.txt", json!({"Path":"notes.txt","Content":"A note"})),
        (C, "Edit", "Edit a file", "notes.txt", json!({"file_path":"notes.txt","old_string":"a","new_string":"b"})),
        (A, "edit_file", "Edit a file", "example.rs", json!({"Path":"example.rs"})),
        (
            O,
            "Write",
            "Change files",
            "add notes.txt, delete old.txt",
            json!({"changes":["add notes.txt","delete old.txt"],
            "patch":"*** Begin Patch\n*** Add File: notes.txt\n+note\n*** Delete File: old.txt\n*** End Patch"}),
        ),
        (
            O,
            "Edit",
            "Change files",
            "move a.rs to b.rs",
            json!({"changes":["move a.rs to b.rs"],
            "patch":"*** Begin Patch\n*** Update File: a.rs\n*** Move to: b.rs\n@@\n-old\n+new\n*** End Patch"}),
        ),
        (C, "MultiEdit", "Edit a file in several places", "notes.txt", json!({"file_path":"notes.txt"})),
        (C, "NotebookEdit", "Edit a notebook", "", json!({"notebook_path":"notes.ipynb"})),
        (C, "Grep", "Search file contents", "needle", json!({"pattern":"needle"})),
        (A, "grep_search", "Search file contents", "", Value::Null),
        (C, "Glob", "Find files", "*.rs", json!({"pattern":"*.rs"})),
        (A, "find_by_name", "Find files", "", Value::Null),
        (A, "glob_search", "Find files", "", Value::Null),
        (A, "list_directory", "List a directory", "", Value::Null),
        (C, "WebFetch", "Fetch a web page", "https://example.test/docs", json!({"url":"https://example.test/docs"})),
        (A, "read_url_content", "Fetch a web page", "", Value::Null),
        (C, "WebSearch", "Search the web", "official Rust docs", json!({"query":"official Rust docs"})),
        (A, "search_web", "Search the web", "official Rust docs", json!({"query":"official Rust docs"})),
        (C, "Agent", "Start a subagent", "Inspect tests", json!({"description":"Inspect tests"})),
        (C, "Task", "Start a subagent", "Inspect tests", json!({"description":"Inspect tests"})),
        (C, "TodoWrite", "Update the task list", "", json!({"todos":[]})),
        (A, "update_steps", "Update the task list", "0 steps", json!({"steps":[]})),
        (A, "call_mcp_tool", "Call an MCP tool", "fixture lookup", json!({"ServerName":"fixture","ToolName":"lookup"})),
        (A, "list_resources", "List MCP resources", "fixture", json!({"ServerName":"fixture"})),
        (A, "read_resource", "Read an MCP resource", "fixture doc://notes", json!({"ServerName":"fixture","Uri":"doc://notes"})),
        (A, "Unnamed tool: Read a file\nOther text", r#""Unnamed tool: Read a file\nOther text""#, "", json!({})),
        (C, "unlisted\u{202e}\u{1b}", r#""unlisted\u{202e}\u{1b}""#, "", json!({})),
        (C, "Write", "Write a file", "notes.txt", json!({"file_path":"notes.txt","changes":["delete other"],"patch":"fixture"})),
        (
            O,
            "MultiEdit",
            "Change files",
            "update a.rs, add b.rs",
            json!({"changes":["update a.rs","add b.rs"],
            "patch":"*** Begin Patch\n*** Update File: a.rs\n@@\n-old\n+new\n@@\n-before\n+after\n*** Add File: b.rs\n+note\n*** End Patch"}),
        ),
        (O, "view_image", "Read a file", "outside.png", json!({"file_path":"outside.png"})),
    ]
}

fn show_approval(app: &mut App, (harness, tool, _, _, input): &ApprovalCase) {
    use crate::app::{AgentEvent, Value};
    app.agents[0].harness = *harness;
    let events = if *harness == crate::harness::Kind::Claude {
        crate::harness::claude::events(serde_json::json!({"type":"control_request","request_id":"r1",
            "request":{"subtype":"can_use_tool","tool_name":tool,"input":input}}))
    } else if let Some(patch) = input["patch"].as_str() {
        let event = crate::harness::native::patch::asked("r1".into(), patch, &app.agents[0].dir);
        assert!(matches!(&event, AgentEvent::FileChangeAsk { tool: actual, .. } if actual == tool));
        vec![event]
    } else {
        vec![AgentEvent::Ask { request_id: "r1".into(), tool: (*tool).into(), input: input.clone(), suggestions: Value::Null, why: String::new() }]
    };
    for event in events {
        app.agent_event(0, event);
    }
}

#[test]
fn approval_titles_and_targets_match_across_both_front_ends() {
    let mut app = TerminalApp::offline(&["alice"]);
    for case in approval_cases() {
        let (harness, tool, title, target, input) = &case;
        show_approval(&mut app, &case);
        let ix = *app.asks.front().unwrap();
        let actual = &app.entries[ix].ask.as_ref().unwrap().input;
        if *harness == crate::harness::Kind::OpenAi && input["patch"].is_string() {
            assert_eq!(actual["changes"], input["changes"]);
            assert_eq!(actual["patch"], input["patch"]);
        } else {
            assert_eq!(actual, input);
        }
        let view = app.view();
        let card = view.regions()[1].unwrap().child_nodes().iter().find(|n| n.kind() == "tool").unwrap();
        assert_eq!(card.props()["title"], *title, "{harness:?}/{tool}");
        let icon = match (*title, *tool) {
            ("Read a file", "view_image") => "image",
            ("Run a command", _) => "bash",
            ("Read a file", _) => "read",
            ("Write a file", _) => "write",
            ("Edit a file" | "Edit a file in several places" | "Edit a notebook" | "Change files", _) => "edit",
            ("Search file contents", _) => "grep",
            ("Find files", _) => "glob",
            ("List a directory", _) => "ls",
            ("Fetch a web page" | "Search the web", _) => "web",
            ("Start a subagent", _) => "task",
            ("Update the task list", _) => "todo",
            _ => "",
        };
        if !icon.is_empty() {
            assert_eq!(card.props()["name"], icon, "{harness:?}/{tool}");
        }
        if matches!(icon, "edit" | "write") {
            assert_eq!(card.props()["access"], "write", "{harness:?}/{tool}");
        } else {
            assert!(!card.props().contains_key("access"), "{harness:?}/{tool}");
        }
        if matches!(*tool, "Bash" | "run_command") {
            assert_eq!(card.props()["target"], "", "{harness:?}/{tool}");
            assert_eq!(card.props()["ask"]["text"], *target, "{harness:?}/{tool}");
            assert_eq!(card.props()["command"], *target, "{harness:?}/{tool}");
        } else {
            assert_eq!(card.props()["target"], *target, "{harness:?}/{tool}");
        }
        let lines = app.ask_lines(100).iter().map(|(l, _)| l.to_string()).collect::<Vec<_>>().join("\n");
        assert!(lines.contains(title) && lines.contains(target), "{harness:?}/{tool}: {lines}");
        app.answer(false, false);
    }
    let old = approval_card(Some("alice"), "Bash git status", None, "cancelled");
    assert_eq!(old.props()["title"], "Bash");
    assert_eq!(old.props()["target"], "git status");
    let kept = approval_card(Some("alice"), "Change files\nadd notes.txt, delete old.txt", None, "cancelled");
    assert_eq!(kept.props()["title"], "Change files");
    assert_eq!(kept.props()["target"], "add notes.txt, delete old.txt");
}

#[test]
fn stream_actor_marks_use_the_browser_palette_even_without_named_rows() {
    use crate::store::About;
    use serde_json::json;

    let mut app = app();
    app.member_palette.insert("alice".into(), 3);
    let read = app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Read report.txt".into(), String::new());
    let write = app.entry("alice", Some(0), Kind::Tool(ToolState::Running), "Write report.txt".into(), String::new());
    app.entries[write].preparing = Some(12);
    let task = app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Agent review".into(), String::new());
    app.entries[task].sub = Some(("reviewer".into(), "Checking the report".into()));
    let thought = app.entry("alice", Some(0), Kind::Thinking, "Check the report.".into(), String::new());
    let ask = app.entry("alice", Some(0), Kind::Ask(AskState::Pending), "Bash\ngit log".into(), String::new());
    let receipt = app.entry("alice", Some(0), Kind::Info, "turn ended".into(), "1 tool call".into());
    app.entries[receipt].topic = "receipt".into();
    let note = app.entry("collab", None, Kind::Notice, "@alice claimed task 1: Check".into(), String::new());
    app.entries[note].about = About::of("alice", Some(1), None);
    let joins = ["alice", "bob"].map(|who| {
        let i = app.entry("collab", None, Kind::Notice, format!("@{who} joined"), String::new());
        app.entries[i].topic = "join".into();
        i
    });

    for named in [false, true] {
        app.surface.browser = false;
        let tool = app.transcript_node(read, false, false, named);
        assert!(tool.props().get("actor").is_none());
        assert_eq!(tool.props()["title"], if named { "@alice · Read" } else { "Read" });
        assert_eq!(tool.props()["meta"], if named { json!([]) } else { json!(["@alice"]) });
        assert!(app.transcript_node(thought, false, false, named).child_nodes()[0].props().get("actor").is_none());
        assert!(app.transcript_node(receipt, false, false, named).child_nodes()[0].props().get("actor").is_none());
        let notice = app.notice_steps(&[note]);
        assert_eq!(notice[0].props()["title"], "@alice · claimed task 1: Check");
        assert!(notice[0].props().get("actor").is_none());
        assert!(notice[0].props().get("chatPart").is_none());

        app.surface.browser = true;
        let mark = json!({"text":"alice", "seed":"alice", "variant":"pixel", "palette":3});
        for i in [read, write, task, ask] {
            let tool = app.transcript_node(i, false, false, named);
            assert_eq!(tool.props()["actor"], mark);
            assert!(!tool.props()["title"].as_str().unwrap().starts_with('@'));
            assert!(!tool.props()["meta"].to_string().contains("@alice"));
        }
        let preparing = app.transcript_node(write, false, false, named);
        assert!(preparing.props()["meta"].to_string().contains("12"));
        let subagent = app.transcript_node(task, false, false, named);
        assert_eq!(subagent.props()["meta"], json!(["reviewer"]));
        let thinking = app.transcript_node(thought, false, false, named);
        assert_eq!(thinking.child_nodes()[0].props()["actor"], mark);
        assert!(thinking.child_nodes()[0].props().get("author").is_none());
        assert_eq!(app.transcript_node(receipt, false, false, named).child_nodes()[0].props()["actor"], mark);
        let notice = app.notice_steps(&[note]);
        assert_eq!(notice[0].props()["title"], "claimed task 1: Check");
        assert_eq!(notice[0].props()["actor"], mark);
        assert_eq!(notice[0].props()["chatPart"], "notice");
        let joint = app.notice_steps(&joins);
        assert_eq!(joint[0].props()["title"], "@alice, @bob joined");
        assert_eq!(joint[0].props()["chatPart"], "notice");
        assert!(joint[0].props().get("actor").is_none());
    }
}

#[test]
fn tool_icons_keep_provider_and_collab_calls_distinct() {
    use crate::app::AgentEvent;
    use serde_json::{Value, json};

    let mut app = App::offline(&["alice"]);
    app.agents[0].status = Status::Working;
    for (tool, input, name, intent) in [
        ("WebFetch", json!({"url":"https://example.test/docs"}), "web", "https://example.test/docs"),
        ("Agent", json!({"description":"Inspect tests"}), "task", "Inspect tests"),
        ("Task", json!({"description":"Inspect tests"}), "task", "Inspect tests"),
        ("TodoWrite", json!({"todos":[]}), "todo", ""),
        ("list_directory", Value::Null, "ls", ""),
        ("Skill", json!({}), "skill", ""),
        ("view_image", json!({"file_path":"outside.png"}), "image", "outside.png"),
        ("mcp__collab__claim", json!({"id":7}), "collab", "Claim task 7"),
        ("mcp__collab__done", json!({"id":7,"note":"tests passed"}), "collab", "Finish task 7: tests passed"),
        ("mcp__collab__review", json!({"id":7,"note":"add coverage"}), "collab", "Send back task 7: add coverage"),
        ("mcp__collab__task", json!({"title":"Inspect tests"}), "collab", "Add task: Inspect tests"),
        ("mcp__collab__query", json!({"sql":"SELECT 1"}), "collab", "Search group history: SELECT 1"),
        ("tools · web", Value::Null, "tools", "· web null"),
        ("web · task", Value::Null, "mcp", "web · task null"),
        ("read · read", Value::Null, "mcp", "read · read null"),
        ("mcp__collab__tools__web", json!({}), "use", "collab tool"),
    ] {
        app.agent_event(0, AgentEvent::ToolUse { id: tool.into(), name: tool.into(), input });
        let tool_row = app.agent_row(&app.agents[0], "");
        assert_eq!(tool_row.props()["tool"], json!({"name": name,"intent": intent}), "{tool}");
        if let Some(&i) = app.tools.get(tool) {
            let live = app.transcript_node(i, false, false, true);
            assert_eq!(live.props()["name"], name, "{tool}");
            assert!(!live.props().contains_key("access"), "{tool}");
            // A saved stream has only the display line, not the event identity.
            if tool != "view_image" {
                app.entries[i].tool_style = None;
                let replayed = app.transcript_node(i, false, false, true);
                assert_eq!(replayed.props()["name"], live.props()["name"], "{tool}");
            }
        }
        app.agent_event(0, AgentEvent::ToolResult { id: tool.into(), is_error: false, text: "fixture result".into() });
    }
}

#[test]
fn antigravity_collab_tool_icons_survive_a_stream_restart() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths.data = dir.path().to_path_buf();
    let cases = [
        ("call_mcp_tool", json!({"ServerName":"collab","ToolName":"read","Arguments":{}}), "read", "collab", false),
        ("call_mcp_tool", json!({"ServerName":"collab","ToolName":"task","Arguments":{}}), "task", "collab", false),
        ("call_mcp_tool", json!({"ServerName":"collab","ToolName":"move_lines","Arguments":{}}), "move_lines", "collab", true),
        ("call_mcp_tool", json!({"ServerName":"outside","ToolName":"task","Arguments":{}}), "call_mcp_tool outside task", "call_mcp_tool", false),
        ("Read", json!({"file_path":"notes.md"}), "Read notes.md", "read", false),
        ("Task", json!({"description":"Inspect tests"}), "Task Inspect tests", "task", false),
    ];
    let check = |app: &App, i, heading: &str, name: &str, writes| {
        let node = app.transcript_node(i, false, false, true);
        assert_eq!(node.props()["name"], name, "{heading}");
        assert_eq!(node.props().get("access").and_then(serde_json::Value::as_str), if writes { Some("write") } else { None }, "{heading}");
    };
    for (tool, input, heading, name, writes) in &cases {
        app.agent_event(0, AgentEvent::ToolUse { id: (*heading).into(), name: (*tool).into(), input: input.clone() });
        let i = app.tools[*heading];
        app.agent_event(0, AgentEvent::ToolResult { id: (*heading).into(), is_error: false, text: "fixture result".into() });
        assert_eq!(app.entries[i].text, *heading);
        check(&app, i, heading, name, *writes);
    }
    app.keep().unwrap();

    let mut resumed = App::offline(&["alice"]);
    resumed.paths.data = dir.path().to_path_buf();
    assert!(resumed.restore());
    for (_, _, heading, name, writes) in cases {
        let i = resumed.entries.iter().position(|e| e.text == heading).unwrap();
        check(&resumed, i, heading, name, writes);
    }
}

#[test]
#[ignore = "run in a Tern pane"]
fn approval_card_shot_fixture() {
    use std::io::Write as _;

    let n = std::env::var("APPROVAL_CASE").unwrap().parse::<usize>().unwrap();
    let mut app = TerminalApp::offline(&["alice"]);
    app.tern = std::env::var_os("APPROVAL_TERN").is_some();
    show_approval(&mut app, &approval_cases()[n]);
    let _surface = if app.tern {
        let mut session = connect().unwrap();
        let sf = session.open(SurfaceOptions::inline().title("Approval request").role("omp.session")).unwrap();
        session.stylesheet(sf, "collab", Some(SHEET)).unwrap();
        session.render(sf, app.view()).unwrap();
        Some(session)
    } else {
        let (cols, rows) = crossterm::terminal::size().unwrap();
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(cols, rows)).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
        let text = super::super::buffer_text(terminal.backend().buffer(), true);
        let mut stdout = std::io::stdout().lock();
        write!(stdout, "\x1b[2J\x1b[H{}", text.trim_end_matches('\n')).unwrap();
        stdout.flush().unwrap();
        None
    };
    std::thread::sleep(Duration::from_secs(5));
}

#[test]
fn a_collab_permission_uses_the_same_plain_action_in_tern() {
    let mut app = app();
    app.tern = true;
    let input = serde_json::json!({"id": 952, "reopen": true, "note": "A different writer takes it"});
    app.agent_event(
        0,
        crate::runtime::member::AgentEvent::Ask {
            request_id: "c1".into(),
            tool: "mcp__collab__drop".into(),
            input,
            suggestions: serde_json::Value::Null,
            why: String::new(),
        },
    );
    let screen = app.view().regions().iter().flatten().map(|n| n.to_json().to_string()).collect::<String>();
    assert!(
        screen.contains("\"title\":\"Return\"")
            && screen.contains("task 952: A different writer takes it")
            && !screen.contains("mcp__collab__")
            && !screen.contains("{\\\"id\\\""),
        "{screen}"
    );
}

/// Tern's MCP card names the server and the tool, not the full name
/// the model calls.
#[test]
fn an_mcp_card_names_the_server_and_the_tool_in_tern() {
    let mut app = app();
    app.tern = true;
    app.agent_event(
        0,
        crate::runtime::member::AgentEvent::McpAsk {
            request_id: "c1".into(),
            tool: "mcp__collab__stoolap__version".into(),
            input: serde_json::json!({}),
            server: "stoolap".into(),
            target: crate::mcp_tools::sent_at("stoolap", "https://mcp.example.invalid/v1", "version"),
            name: "version".into(),
            warning: false,
        },
    );
    let screen = app.view().regions().iter().flatten().map(|n| n.to_json().to_string()).collect::<String>();
    assert!(screen.contains("\"title\":\"stoolap\"") && screen.contains("· version") && !screen.contains("mcp__"), "{screen}");
    assert!(screen.contains("\"always\":\"Always Allow\"") && screen.contains(crate::mcp_tools::APPROVAL_SCOPE), "{screen}");
}

#[test]
fn an_interrupted_openai_attempt_disappears_from_the_tern_stream() {
    use crate::runtime::member::{AgentEvent, ApiAttempt};
    let mut app = app();
    app.tern = true;
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Begin));
    app.agent_event(0, AgentEvent::Delta("Partial response".into()));
    let screen = |app: &App| app.view().regions().iter().flatten().map(|n| n.to_json().to_string()).collect::<String>();
    assert!(screen(&app).contains("Partial response"));
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Discard(None)));
    app.agent_event(0, AgentEvent::RequestRetry("Retry after attempt 1 (server_is_overloaded).".into()));
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Begin));
    app.agent_event(0, AgentEvent::Text("Complete response".into()));
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Commit));
    let shown = screen(&app);
    assert!(!shown.contains("Partial response") && shown.contains("Complete response") && shown.contains("server_is_overloaded"), "{shown}");
}

/// A whole answer the store then refuses: the turn takes it back, so the
/// Tern stream shows why the turn ended, not the answer.
#[test]
fn an_answer_the_store_refuses_leaves_the_tern_stream() {
    use crate::runtime::member::{AgentEvent, ApiAttempt, TurnRetry};
    let mut app = app();
    app.tern = true;
    app.agents[0].works();
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Begin));
    app.agent_event(0, AgentEvent::Delta("Unkept answer".into()));
    app.agent_event(0, AgentEvent::Text("Unkept answer".into()));
    let screen = |app: &App| app.view().regions().iter().flatten().map(|n| n.to_json().to_string()).collect::<String>();
    assert!(screen(&app).contains("Unkept answer"));
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Discard(None)));
    let error = "collab cannot keep the conversation: fixture write refused".to_owned();
    app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error, retry: TurnRetry::Never });
    let shown = screen(&app);
    assert!(!shown.contains("Unkept answer") && shown.contains("collab cannot keep the conversation: fixture write refused"), "{shown}");
}

/// A member's notice after its failed Bash call is collab's reply in the
/// Tern stream, not a notice line, which tern folds among the steps.
#[test]
fn a_members_notice_after_a_failed_call_is_a_reply_in_the_tern_stream() {
    use crate::runtime::member::AgentEvent;
    let mut app = app();
    app.tern = true;
    app.agent_event(0, AgentEvent::ToolUse { id: "t1".into(), name: "Bash".into(), input: serde_json::json!({"command": "ls"}) });
    app.agent_event(0, AgentEvent::ToolResult { id: "t1".into(), is_error: true, text: "Could not start".into() });
    app.agent_event(0, AgentEvent::Notice("Its shell commands do not start".into()));
    let ix = app.entries.len() - 1;
    let node = app.node(ix, false, false).to_json().to_string();
    assert!(node.contains("Its shell commands do not start") && node.contains(r#""chatPart":"reply""#) && node.contains("@collab"), "{node}");
}

#[test]
fn retry_and_mcp_notices_between_tools_stay_visible_in_both_streams() {
    use crate::runtime::member::AgentEvent;

    let mut app = TerminalApp::offline(&["alice"]);
    let call = |app: &mut App, id: &str, file: &str| {
        let input = serde_json::json!({"file_path": file, "old_string": "a", "new_string": "b"});
        app.agent_event(0, AgentEvent::ToolUse { id: id.into(), name: "Edit".into(), input });
        app.agent_event(0, AgentEvent::ToolResult { id: id.into(), is_error: false, text: "OK".into() });
    };
    app.entry("robin", None, Kind::Mine, "Update the fixtures".into(), String::new());
    call(&mut app, "t1", "first.txt");
    app.agent_event(0, AgentEvent::RequestRetry("Retry after attempt 1 (server_is_overloaded).".into()));
    call(&mut app, "t2", "second.txt");
    app.agent_event(0, AgentEvent::McpNotice("fixture · version: Allowed by an Always Allow approval.".into()));
    call(&mut app, "t3", "third.txt");
    app.agent_event(0, AgentEvent::Text("The fixtures are ready.".into()));

    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 32)).unwrap();
    terminal.draw(|f| app.draw(f)).unwrap();
    let screen = super::super::buffer_text(terminal.backend().buffer(), false);
    app.tern = true;
    let view = app.view();
    let stream = view.regions()[0].unwrap().child_nodes();
    let mut at = 0;
    for (text, kind) in
        [("first.txt", "tool"), ("@alice: Retry after attempt 1", "col"), ("second.txt", "tool"), ("@alice: fixture · version", "col"), ("third.txt", "tool")]
    {
        let i = stream[at..].iter().position(|node| node.to_json().to_string().contains(text)).unwrap_or_else(|| panic!("missing {text}"));
        let node = &stream[at + i];
        assert_eq!(node.kind(), kind, "{text}");
        if kind == "col" {
            assert_eq!(node.props()["chatPart"], "reply", "{text}");
            assert!(screen.contains(text), "missing {text} in terminal:\n{screen}");
        }
        at += i + 1;
    }
}

#[test]
fn retry_and_warning_follow_the_member_filter_in_both_frontends() {
    use crate::runtime::member::AgentEvent;
    let mut app = TerminalApp::offline(&["alice", "bob"]);
    for (member, marker) in [(0, "FIRST"), (1, "OTHER")] {
        app.agent_event(member, AgentEvent::RequestRetry(format!("{marker}: Retry after attempt 1")));
        app.agent_event(member, AgentEvent::Notice(format!("{marker}: service warning")));
    }
    app.filter = Filter::Agent(0);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 28)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let terminal = super::super::buffer_text(term.backend().buffer(), false);
    app.tern = true;
    let tern = app.view().regions()[0].unwrap().to_json().to_string();
    for screen in [terminal, tern] {
        assert!(screen.contains("FIRST: Retry") && screen.contains("FIRST: service warning") && !screen.contains("OTHER:"), "{screen}");
    }
}

#[test]
#[ignore]
fn member_notice_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = App::offline(&["alice", "bob"]);
    let n: u32 = std::env::var("N").unwrap().parse().unwrap();
    let (t, a, b) = (Instant::now(), crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    for _ in 0..n {
        app.agent_event(0, AgentEvent::RequestRetry("Retry after attempt 1".into()));
        app.agent_event(1, AgentEvent::Notice("service warning".into()));
    }
    let (elapsed, a, b) = (t.elapsed().as_nanos(), crate::ALLOCS.load(Relaxed) - a, crate::ALLOC_BYTES.load(Relaxed) - b);
    println!("{n} pairs: {elapsed} ns, {a} allocations, {b} B");
}

/// What tern's view costs a frame with collab's quiet notices (tasks added
/// and claimed, joins) among two members' thoughts and tool steps:
/// bash tests/bench-compare.sh --cpu 2 --loops 2000 app::tsp::tests::quiet_notices_view_cost
#[test]
#[ignore]
fn quiet_notices_view_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    for t in 0..20 {
        for a in 0..2 {
            app.agents[a].since = Some(Instant::now());
            app.agent_event(a, AgentEvent::Thinking("Checking the parser tests".into()));
            let id = format!("{t}.{a}");
            app.agent_event(a, AgentEvent::ToolUse { id: id.clone(), name: "Bash".into(), input: serde_json::json!({ "command": "cargo nextest list" }) });
            app.agent_event(a, AgentEvent::ToolResult { id, is_error: false, text: "collab".into() });
        }
        for (topic, text) in [
            ("join", "@cem joined".to_owned()),
            ("task", format!("@cem added task {t} (part of 9): 1509: Re-run the Spend measurement")),
            ("claim", format!("@cem claimed task {t}: 1509: Re-run the Spend measurement")),
        ] {
            let n = app.entry("collab", None, Kind::Notice, text, String::new());
            app.entries[n].topic = topic.into();
        }
    }
    let n: u64 = std::env::var("COLLAB_BENCH_LOOPS").expect("set loop count").parse().unwrap();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        std::hint::black_box(app.view());
    }
    let took = start.elapsed().as_nanos();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
    println!("COLLAB_BENCH {allocs} {bytes} {took}");
}

#[test]
fn actionable_notices_after_a_tool_stay_outside_the_tern_fold() {
    for (kind, topic, text, detail, label) in [
        (Kind::Info, "failed", "Turn failed", "Service unavailable", "Retry"),
        (Kind::Info, "limit", "Usage limit · resets soon", "90 rejected", "Usage limit"),
        (Kind::Error, "", "Could not load status", "", "Could not load status"),
        (Kind::Notice, "done", "@alice finished task 1 (a fix); reviewer reads it", "", "Approve"),
        (Kind::Info, "warned", "@alice: request needs attention", "", "needs attention"),
        (Kind::Info, "receipt", "@alice finished", "4s · 1 tool call", "1 tool call"),
    ] {
        let mut app = app();
        app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Bash ls".into(), String::new());
        let notice = app.entry("alice", None, kind, text.into(), detail.into());
        app.entries[notice].topic = topic.into();
        app.reviews = vec![TaskReview { id: 1, commit: "c1".into(), ..TaskReview::default() }];
        let main = app.view().regions()[0].unwrap().to_json();
        let nodes = main["c"].as_array().unwrap();
        assert_eq!(nodes[0]["k"], "tool", "{topic}");
        let props = &nodes[1]["p"];
        assert!(props.get("chatPart").is_none_or(|p| p == "reply"), "{topic}: {props}");
        assert!(props["role"].as_str().is_none_or(|role| !role.starts_with("omp.notice.")), "{topic}: {props}");
        assert!(nodes[1].to_string().contains(label), "{topic}: {}", nodes[1]);
    }
}

/// A compaction late in a long turn times the
/// card from its own start, as the Online line does; its end gives the
/// turn's age back.
#[test]
fn a_compacting_card_is_timed_from_the_compaction() {
    let mut app = app();
    app.tern = true;
    let time = |app: &App| tray_card(&app.agents[0], None, "").to_json()["c"][0]["c"][2]["p"]["age"].as_u64();
    let age = |app: &App| time(app).unwrap();
    // idle, before its turn's first request: timed only while it compacts
    app.agents[0].status = Status::Idle;
    assert_eq!(time(&app), None);
    app.agent_event(0, crate::runtime::member::AgentEvent::Compacting(true));
    assert!(age(&app) < 60_000, "{}", age(&app));
    app.agent_event(0, crate::runtime::member::AgentEvent::Compacting(false));
    assert_eq!(time(&app), None);
    app.agents[0].status = Status::Working;
    app.agents[0].since = Some(std::time::Instant::now() - std::time::Duration::from_secs(360));
    assert!(age(&app) >= 360_000);
    app.agent_event(0, crate::runtime::member::AgentEvent::Compacting(true));
    assert!(age(&app) < 60_000, "{}", age(&app));
    app.agent_event(0, crate::runtime::member::AgentEvent::Compacting(false));
    assert!(age(&app) >= 360_000);
}

#[test]
fn the_chatgpt_plan_and_usage_link_appear_in_spend_not_on_the_card() {
    let mut app = app();
    app.tern = true;
    app.agents[0].harness = crate::harness::Kind::OpenAi;
    app.agents[0].model = Some("openai/gpt-6-sol".into());
    app.agents[0].tokens = [1, 16_000, 15_000, 324];
    app.sign_stamp.2 = true;
    for status in [Status::Idle, Status::NotStarted] {
        app.agents[0].status = status;
        let card = tray_card(&app.agents[0], None, "").to_json();
        assert_eq!(card["c"].as_array().unwrap().len(), 3, "{card}");
        let card = card.to_string();
        assert!(!card.contains("ChatGPT plan") && !card.contains(crate::harness::openai::MANAGE_USAGE), "{card}");
    }
    app.panel = Some((Panel::Spend, 0));
    let view = |app: &App| app.spend().iter().map(|n| n.to_json().to_string()).collect::<String>();
    let label = "Manage ChatGPT usage";
    let counts = "16K in, 15K cached, 324 out in 1 request";
    let screen = view(&app);
    assert!(screen.contains("ChatGPT plan") && screen.contains(crate::harness::openai::MANAGE_USAGE), "{screen}");
    assert!(screen.find("ChatGPT plan").unwrap() < screen.find(label).unwrap(), "{screen}");
    assert!(!screen.contains(counts), "{screen}");
    app.on_msg(Msg::SpendDetail(0));
    assert!(view(&app).contains(counts));
    app.on_msg(Msg::SpendDetail(0));
    assert!(!view(&app).contains(counts));
    app.on_msg(Msg::SpendDetail(0));
    app.on_msg(Msg::ClosePanel);
    app.on_msg(Msg::Spend);
    assert!(!view(&app).contains(counts));
    app.agents[0].harness = crate::harness::Kind::Claude;
    assert!(!view(&app).contains(label));
}

#[test]
fn a_multiline_collab_post_permission_shows_the_whole_message_in_tern() {
    let mut app = app();
    app.tern = true;
    app.agent_event(
        0,
        crate::runtime::member::AgentEvent::Ask {
            request_id: "p1".into(),
            tool: "mcp__collab__post".into(),
            input: serde_json::json!({"kind": "finding", "body": "First line\nSecond line with the reason"}),
            suggestions: serde_json::Value::Null,
            why: String::new(),
        },
    );
    let screen = app.view().regions().iter().flatten().map(|n| n.to_json().to_string()).collect::<String>();
    assert!(screen.contains("Second line with the reason") && !screen.contains("mcp__collab__"), "{screen}");
}

#[test]
fn a_task_s_cost_is_said_to_the_cent() {
    let m = |unit: &str, values: &[f64]| crate::store::Measured {
        task: 1,
        name: "cost".into(),
        first: values[0],
        last: values[values.len() - 1],
        unit: unit.into(),
        n: values.len() as i64,
        values: values.to_vec(),
        paid: None,
    };
    // "cost 1.4029721999999936 $"
    assert_eq!(measure(&m("$", &[1.4029721999999936])), "cost $1.40");
    assert_eq!(measure(&m("$", &[0.5, 1.4029721999999936])), "cost $0.50 → $1.40 (2)");
    assert_eq!(measure(&m("ms", &[12.5, 7.25])), "cost 12.5 → 7.25 ms (2)");
}

#[test]
fn what_is_typed_is_completed_from_what_was_sent() {
    let mut app = app();
    app.tern = true;
    app.sent = vec!["run the tests again".into(), "review task 9".into(), "run the shots".into()];
    let ghost = |app: &App| {
        let view = app.view();
        let all: String = view.regions().iter().flatten().map(|n| n.to_json().to_string()).collect();
        all.split(r#""ghost":""#).nth(1).map(|g| g[..g.find('"').unwrap()].to_owned())
    };
    // the newest that starts with what is typed
    app.input.set("run the ".into());
    assert_eq!(ghost(&app).as_deref(), Some("shots"));
    app.key(KeyEvent::from(KeyCode::Tab));
    assert_eq!(app.input.text(), "run the shots");
    // written whole, or matching none: no ghost
    assert_eq!(ghost(&app), None);
    app.input.set("deploy".into());
    assert_eq!(ghost(&app), None);
    // → at the end takes it too; not with the caret before the end
    app.input.set("review".into());
    app.input.left();
    assert_eq!(ghost(&app), None);
    app.input.end();
    app.key(KeyEvent::from(KeyCode::Right));
    assert_eq!(app.input.text(), "review task 9");
    // an @ list open completes the name, not the history
    app.sent.push("@alice look".into());
    app.input.set("@al".into());
    assert_eq!(ghost(&app), None);
    // a long paste sent before: its first line's rest, cut, not all of
    // it; Tab takes it whole
    let article = format!("article {}\n{}", "word ".repeat(30), "more lines\n".repeat(20));
    app.sent.push(article.clone());
    app.input.set("art".into());
    assert_eq!(ghost(&app), Some(format!("{}…", &article[3..63])));
    app.key(KeyEvent::from(KeyCode::Tab));
    assert_eq!(app.input.text(), article);
}

#[test]
fn copy_offers_a_message_and_the_blocks_links_and_shas_in_it() {
    let text =
        "Merged at 22786fe, see https://github.com/stoolap/collab/pull/12.\n```\ncargo test -q\ncargo clippy\n```\nAgain 22786fe; not a sha: deadbeef, 1234567";
    assert_eq!(
        copy_pieces(text),
        [
            ("commit", "22786fe".to_owned()),
            ("link", "https://github.com/stoolap/collab/pull/12".to_owned()),
            ("code", "cargo test -q\ncargo clippy".to_owned())
        ]
    );
    // base64 in OSC 52, padded
    assert_eq!(osc52("hello"), "\x1b]52;c;aGVsbG8=\x1b\\");
    assert_eq!((osc52("ab"), osc52("abc")), ("\x1b]52;c;YWI=\x1b\\".to_owned(), "\x1b]52;c;YWJj\x1b\\".to_owned()));
    let mut app = app();
    app.tern = true;
    app.submit("/copy");
    assert!(app.panel == Some((Panel::Copy, 0)));
    app.entry("bob", Some(0), Kind::Post { to_me: false }, format!("[finding] {text}"), String::new());
    let input = serde_json::to_string_pretty(&serde_json::json!({ "command": "cd x &&\ncargo test" })).unwrap();
    app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Bash cd x &&".into(), format!("{input}\n\n── result ──\nok"));
    let rows = app.copy_rows();
    // newest first: the command whole, then the post without its kind and what is in it
    assert_eq!((rows[0].1, rows[0].2.as_str(), rows[0].3.as_str()), ("terminal", "$ cd x &&", "cd x &&\ncargo test"));
    assert_eq!((rows[1].1, rows[1].2.as_str()), ("message", "@bob: Merged at 22786fe, see https://github.com/stoolap/collab/pull/12."));
    assert!(rows[1].3.starts_with("Merged at"));
    assert_eq!(rows[2..].iter().map(|r| (r.0.as_str(), r.1)).collect::<Vec<_>>(), [("0.0", "commit"), ("0.1", "link"), ("0.2", "code")]);
    // the picker lists them, the first picked and shown whole
    let picker = app.copy_picker().to_json().to_string();
    assert!(picker.contains("cargo test") && picker.contains("\"copy\""), "{picker}");
    // tern copies a click on the preview itself, with no OSC 52
    let preview = app.copy_picker().to_json()["c"][0].clone();
    assert_eq!((preview["k"].as_str(), preview["p"]["actions"].clone()), (Some("code"), serde_json::json!({"click": "copy", "dblclick": "copy"})));
}

#[test]
fn a_rewind_row_opened_asks_before_it_goes_back() {
    let mut app = app();
    app.tern = true;
    for t in ["first ask", "second ask", "third ask"] {
        app.agents[0].turns.push(crate::agents::Turn { at: "12:00".into(), text: t.into(), seen: 0, uuid: String::new() });
    }
    app.submit("/rewind @alice");
    let picker = |app: &App| app.rewind_picker(0).to_json();
    assert!(picker(&app)["p"].get("confirm").is_none());
    // a click picks a row; opening it asks, the conversation as it is
    app.on_msg(Msg::RewindPick("0".into()));
    assert!(picker(&app)["p"].get("confirm").is_none());
    app.on_msg(Msg::RewindAsk("0".into()));
    let p = picker(&app)["p"].clone();
    assert_eq!((p["confirm"]["act"].as_str(), p["confirm"]["label"].as_str()), (Some("rewind"), Some("Rewind")));
    // it says what goes: the picked one and every newer one
    assert_eq!(p["confirm"]["text"].as_str(), Some("Take @alice back to before this message? It forgets 3 messages: this one and the 2 after it."));
    assert_eq!((p["selected"].as_str(), p["role"].as_str()), (Some("0"), Some("collab.rewind")));
    assert!(app.panel == Some((Panel::Rewind(0), 0)) && app.agents[0].turns.len() == 3);
    app.on_msg(Msg::RewindAsk("2".into()));
    assert_eq!(picker(&app)["p"]["confirm"]["text"].as_str(), Some("Take @alice back to before this message? It forgets this one message."));
    // Keep closes the strip; the picker stays
    app.on_msg(Msg::RewindPick("0".into()));
    assert!(picker(&app)["p"].get("confirm").is_none() && app.panel.is_some());
    // a new /rewind starts with no strip
    app.on_msg(Msg::RewindAsk("1".into()));
    app.submit("/rewind @alice");
    assert!(picker(&app)["p"].get("confirm").is_none());
    // a message after the question: Rewind asks again with the new count
    app.on_msg(Msg::RewindAsk("2".into()));
    app.agents[0].turns.push(crate::agents::Turn { at: "12:01".into(), text: "fourth ask".into(), seen: 0, uuid: String::new() });
    app.on_msg(Msg::Rewind("2".into()));
    assert!(app.panel.is_some() && app.agents[0].turns.len() == 4);
    assert_eq!(
        picker(&app)["p"]["confirm"]["text"].as_str(),
        Some("Take @alice back to before this message? It forgets 2 messages: this one and the 1 after it.")
    );
}

#[test]
fn the_context_picker_says_a_member_in_a_turn_answers_after_it() {
    let mut app = app();
    app.tern = true;
    app.agents[0].status = Status::Working;
    (app.agents[0].context, app.agents[0].window) = (40_000, 1_000_000);
    app.submit("/context");
    let picker = app.context_picker().to_json().to_string();
    assert!(picker.contains("40k of 1m tokens; its table by category comes once @alice's turn ends") && picker.contains("\"asked\""), "{picker}");
    // compacted, its size is unknown until its next reply counts it, not 0K
    app.agents[0].context = 0;
    let picker = app.context_picker().to_json().to_string();
    assert!(picker.contains("? of 1m tokens; its table") && !picker.contains("\"0 of"), "{picker}");
    app.agents[0].context = 40_000;
    // its close and count are Tern's own: its esc key, Done on phones (1692)
    assert!(picker.contains(r#""role":"collab.context""#) && !SHEET.contains(".pk-esc::before") && !SHEET.contains("\n.pk-count {"), "{picker}");
    // a saved table shows at once, its messages at the count now
    let row = |c: &str, n: u64, s: f64| (c.to_owned(), n, s);
    let u = crate::app::Usage {
        model: "m".into(),
        used: 30_000,
        window: 1_000_000,
        rows: vec![row("System prompt", 20_000, 2.0), row("Messages", 10_000, 1.0), row("Free space", 970_000, 97.0)],
        request_cache: None,
    };
    app.usages.insert("alice".into(), u);
    let picker = app.context_picker().to_json().to_string();
    assert!(!picker.contains("its table by category") && picker.contains("40k of 1m") && picker.contains("20k · 2%"), "{picker}");
}

#[test]
fn the_context_picker_does_not_promise_antigravity_categories() {
    let mut app = app();
    app.tern = true;
    let a = &mut app.agents[0];
    (a.harness, a.status) = (crate::harness::Kind::Antigravity, Status::Working);
    (a.context, a.window) = (326_600, 1_000_000);
    app.submit("/context");
    let picker = app.context_picker().to_json().to_string();
    assert!(picker.contains("326.6k of 1m tokens. Antigravity does not report context by category."), "{picker}");
    assert!(!picker.contains("comes once") && !picker.contains("\"asked\""), "{picker}");
    app.agents[0].window = 0;
    let picker = app.context_picker().to_json().to_string();
    assert!(picker.contains("326.6k tokens. Antigravity does not report context by category."), "{picker}");
}

/// tern's Context list, its table and the
/// member's card say one size, of the model it runs, in one form, where a
/// turn's end says 1m for each.
#[test]
fn the_context_list_its_table_and_the_card_say_one_size() {
    use crate::runtime::member::AgentEvent;
    for (model, window, said) in [("claude-fable-5-2", 1_000_000, "1m"), ("claude-opus-5-5", 400_000, "400k"), ("claude-sonnet-5-5", 200_000, "200k")] {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app();
        app.tern = true;
        app.paths = crate::platform::paths::Paths::new(dir.path().into(), dir.path().join("unused.sock"));
        app.agent_event(0, AgentEvent::Init(crate::runtime::member::Init { model: model.into(), ..Default::default() }));
        app.agents[0].context_asked = true;
        app.agent_event(0, AgentEvent::CommandReply(crate::app::tests::context_table(model, said)));
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 1_000_000, error: String::new(), retry: Never });
        app.submit("/context");
        let picker = app.context_picker().to_json().to_string();
        let size = format!("129.5k of {said}");
        assert!(picker.contains(&format!(r#""{size} tokens""#)) && picker.contains(&format!(r#""{size}""#)), "{model}: {picker}");
        let card = tray_card(&app.agents[0], None, "").to_json();
        let meter = card.to_string();
        let value = 129_500.0 / window as f64;
        assert!(meter.contains(&format!(r#""value":{value}"#)), "{model}: {meter}");
    }
}

/// An OpenAI member's Context is its last request's tokens, not
/// the wrapper's "total tokens only"; compacted or with none, it says why.
#[test]
fn the_context_picker_shows_an_openai_members_last_request() {
    let mut app = app();
    app.tern = true;
    let a = &mut app.agents[0];
    (a.harness, a.model, a.status) = (crate::harness::Kind::OpenAi, Some("openai/gpt-daybreak-blue-latest".into()), Status::Idle);
    (a.context, a.window) = (0, 272_000);
    app.submit("/context");
    let picker = |app: &App| app.context_picker().to_json().to_string();
    let p = picker(&app);
    assert!(p.contains("@alice has sent no request in this conversation") && !p.contains("total tokens only"), "{p}");
    // input 100K of which 80K cached, output 2K of which 1.5K reasoning;
    // its kept prompt's parts by size, the rest its messages
    (app.agents[0].context, app.agents[0].last) = (102_000, [100_000, 80_000, 2_000, 1_500]);
    app.agents[0].session = Some("s1".into());
    app.agents[0].prompt_tokens = Some(("s1".into(), [1_100, 700, 400, 3_200]));
    let p = picker(&app);
    for row in [
        r#""total":"gpt-daybreak-blue-latest""#,
        r#""last request · cached 80K · new 20K""#,
        "102k of 272k",
        "System prompt ~",
        "1.1k · 0.4%",
        "AGENTS.md ~",
        "Skills ~",
        "Tools ~",
        "3.2k · 1.2%",
        "Messages",
        "94.6k · 34.8%",
        "Reasoning",
        "1.5k",
        "Answer",
        "500",
        "Free space",
        "142.8k",
        "Autocompact buffer",
        "27.2k · 10%",
    ] {
        assert!(p.contains(row), "{row}: {p}");
    }
    // after a restart, before its first turn: its session's, not "no context"
    app.agents[0].status = Status::NotStarted;
    let p = picker(&app);
    assert!(p.contains("Messages") && !p.contains("is not running"), "{p}");
    // compacted: the last request held the context before it
    (app.agents[0].context, app.agents[0].last_compact) = (0, true);
    let p = picker(&app);
    assert!(p.contains("@alice's context was compacted: its size comes with its next request") && !p.contains("Messages"), "{p}");
    app.agents[0].status = Status::Idle;
    let p = picker(&app);
    // the word, not "?", in the list and on its card; no empty bar
    assert!(p.contains("compacted · 272k tokens") && !p.contains("? of"), "{p}");
    let card = tray_card(&app.agents[0], None, "").to_json().to_string();
    assert!(card.contains(r#""compacted""#) && !card.contains("\"meter\""), "{card}");
    // its next request counts it: the word goes
    app.agent_event(0, crate::runtime::member::AgentEvent::Context(30_000, None));
    let card = tray_card(&app.agents[0], None, "").to_json().to_string();
    assert!(!card.contains(r#""compacted""#) && card.contains("\"meter\""), "{card}");
    assert!(picker(&app).contains("30k of 272k tokens"));
    // a session with no request at all keeps "?"
    (app.agents[0].context, app.agents[0].last_compact, app.agents[0].last) = (0, false, [0; 4]);
    assert!(picker(&app).contains("? of 272k tokens"));
    app.agents[0].status = Status::NotStarted;
    assert!(picker(&app).contains("@alice has sent no request in this conversation"));
}

#[test]
fn a_saved_context_table_is_brought_to_the_count_now() {
    let row = |c: &str, n: u64, s: f64| (c.to_owned(), n, s);
    let u = crate::app::Usage {
        model: "m".into(),
        used: 30_000,
        window: 1_000_000,
        rows: vec![row("System prompt", 20_000, 2.0), row("Messages", 10_000, 1.0), row("Free space", 970_000, 97.0)],
        request_cache: None,
    };
    let now = super::super::live(&u, 45_000);
    assert_eq!(now.used, 45_000);
    assert_eq!(now.rows, [row("System prompt", 20_000, 2.0), row("Messages", 25_000, 2.5), row("Free space", 955_000, 95.5)]);
    // no count yet: the table as it was
    assert_eq!(super::super::live(&u, 0), u);
}

/// What one screen update costs with a full stream: the view built,
/// diffed with the last one and written as tern gets it, once per
/// streamed token. Run alone:
/// cargo test --release view_cost -- --ignored --nocapture
#[test]
#[ignore]
fn view_cost() {
    use crate::runtime::member::AgentEvent;
    use tern_sdk::reconcile::Doc;
    let mut app = app();
    // a Tern that types the streamed reply out: its md is marked streaming
    app.surface.pace = true;
    let edit = serde_json::json!({ "file_path": "/r/src/tui.rs", "old_string": "a\nb\nc", "new_string": "a\nB\nc\nd" });
    for t in 0..40 {
        app.entry("collab", None, Kind::Notice, format!("@bob approved task {t} by @alice (lexer): ok"), String::new());
        app.agents[0].since = Some(Instant::now());
        app.agent_event(0, AgentEvent::Thinking("Let me look at the lexer first, then the tests.".into()));
        for c in 0..4 {
            let id = format!("{t}.{c}");
            app.agent_event(
                0,
                AgentEvent::ToolUse {
                    id: id.clone(),
                    name: "Bash".into(),
                    input: serde_json::json!({ "command": format!("grep -n token src/lexer.rs | head -{c}") }),
                },
            );
            app.agent_event(0, AgentEvent::ToolResult { id, is_error: false, text: "120: let token = next();\n121: match token {".into() });
        }
        app.agent_event(0, AgentEvent::ToolUse { id: format!("{t}.e"), name: "Edit".into(), input: edit.clone() });
        app.agent_event(0, AgentEvent::ToolResult { id: format!("{t}.e"), is_error: false, text: "ok".into() });
        app.agent_event(0, AgentEvent::Text("Fixed: the lexer now stops at EOF. Tests pass.".into()));
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(0.01), window: 200_000, error: String::new(), retry: Never });
    }
    app.agents[0].since = Some(Instant::now());
    let mut last = Doc::from_view(app.view()).unwrap();
    let (n, mut ops_bytes) = (200u32, 0usize);
    let (allocs, bytes) = (crate::ALLOCS.load(std::sync::atomic::Ordering::Relaxed), crate::ALLOC_BYTES.load(std::sync::atomic::Ordering::Relaxed));
    let mut parts = [std::time::Duration::ZERO; 3];
    let start = Instant::now();
    for i in 0..n {
        app.agent_event(0, AgentEvent::Delta(format!("word{i} ")));
        let t = Instant::now();
        let view = app.view();
        parts[0] += t.elapsed();
        let t = Instant::now();
        let next = Doc::from_view(view).unwrap();
        parts[1] += t.elapsed();
        let t = Instant::now();
        ops_bytes += serde_json::to_string(&last.ops(&next, "s")).unwrap().len();
        parts[2] += t.elapsed();
        last = next;
    }
    let took = start.elapsed() / n;
    let allocs = (crate::ALLOCS.load(std::sync::atomic::Ordering::Relaxed) - allocs) / u64::from(n);
    let bytes = (crate::ALLOC_BYTES.load(std::sync::atomic::Ordering::Relaxed) - bytes) / u64::from(n);
    println!(
        "{} entries: {took:?}, {allocs} allocations, {bytes} bytes allocated and {} bytes sent per streamed token",
        app.entries.len(),
        ops_bytes / n as usize
    );
    println!("view {:?}, tree {:?}, diff {:?}", parts[0] / n, parts[1] / n, parts[2] / n);
}

/// What the member cards cost each frame, three members with roles: tern's
/// tray and the terminal's status line. Run alone:
/// cargo test tray_cost -- --ignored --nocapture
#[test]
#[ignore]
fn tray_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = TerminalApp::new(app());
    // DB=file:///copy: a copy of a group's database, its metrics and turns
    // read as collab reads them
    if let Ok(dsn) = std::env::var("DB") {
        let db = stoolap::Database::open(&dsn).unwrap();
        crate::store::init_schema(&db).unwrap();
        app.hub = std::sync::Arc::new(crate::runtime::hub::Hub::new(crate::store::Session::new(db).unwrap()).unwrap());
        app.hub.load_api_spend().unwrap();
    }
    let openai = std::env::var("OPENAI").as_deref() == Ok("1");
    if openai {
        app.agents[0].harness = crate::harness::Kind::OpenAi;
        app.agents[0].model = Some("openai/gpt-6-sol".into());
        app.agents[0].tokens = [1, 16_000, 15_000, 324];
    }
    if std::env::var("API").as_deref() == Ok("1") {
        app.hub.api_spend.select_api(true);
    }
    if std::env::var("PART").as_deref() == Ok("cache") {
        let a = &mut app.agents[0];
        a.status = crate::agents::Status::Idle;
        a.last = [16_000, 15_000, 324, 0];
        a.last_at = Some(crate::harness::openai::turn::now_ms() - 180_000);
        app.peek = Some(a.name.clone());
    }
    for name in ["bob", "carol"] {
        app.agents.push(Agent::new(name, std::env::temp_dir(), None, None));
    }
    // ROLES=0: none has a role
    let roles = [crate::runtime::hub::Role::Writer, crate::runtime::hub::Role::Reviewer, crate::runtime::hub::Role::Advisor];
    if std::env::var("ROLES").as_deref() != Ok("0") {
        app.hub.set_roles(app.agents.iter().zip(roles).map(|(a, r)| (a.name.clone(), r)).collect());
    }
    let n: u64 = std::env::var("FRAMES").ok().and_then(|n| n.parse().ok()).unwrap_or(2000);
    let area = ratatui::layout::Rect::new(0, 0, 200, 1);
    let measure = |what: &str, f: &mut dyn FnMut()| {
        let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
        let start = Instant::now();
        for _ in 0..n {
            f();
        }
        if n == 0 {
            return;
        }
        let took = start.elapsed() / n as u32;
        let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n, (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n);
        println!("{what}: {allocs} allocations, {bytes} bytes, {took:?} per frame");
    };
    if std::env::var("PART").as_deref() == Ok("cache") {
        match std::env::var("UI").as_deref() {
            Ok("terminal") => {
                let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
                measure("terminal peek", &mut || {
                    term.draw(|f| app.draw_peek(f, f.area())).unwrap();
                });
            }
            _ => measure("tern tray", &mut || drop(app.tray(""))),
        }
        return;
    }
    if std::env::var("PART").as_deref() == Ok("spend") {
        use crate::harness::Kind;
        app.agents[0].harness = Kind::OpenAi;
        app.agents[0].window = 272_000;
        app.agents[0].carry(&[(90.29, 122_300)], None);
        app.agents[0].tokens = [284, 23_700_000, 22_200_000, 26_000];
        app.agents[1].carry(&[(70.35, 32_000)], None);
        app.agents[1].window = 400_000;
        app.agents.push(Agent::new("dave", std::env::temp_dir(), None, None));
        for name in ["eve", "frank"] {
            let mut a = Agent::new(name, std::env::temp_dir(), None, None);
            a.harness = Kind::OpenAi;
            a.window = 500_000;
            a.tokens = [2, 82_400, 77_800, 1_624];
            app.agents.push(a);
        }
        app.agents[4].last_compact = true;
        app.agents[5].context = 41_200;
        measure("tern Spend", &mut || drop(app.spend()));
        return;
    }
    measure("tray", &mut || drop(app.tray("")));
    measure("status line", &mut || drop(app.status_line(area)));
    if openai {
        measure("tern Spend", &mut || drop(app.spend()));
    }
    // the Work Tape's lanes, each frame it is open
    measure("tape lanes", &mut || drop(app.tape_lanes()));
}

/// What the Context panel costs each frame: three members, one
/// with its /context table, tern's picker and tray, the terminal's frame
/// with the panel open. Run alone, FRAMES=0 for the setup alone:
/// cargo test context_panel_cost -- --ignored --nocapture
#[test]
#[ignore]
fn context_panel_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = TerminalApp::new(app());
    for name in ["bob", "carol"] {
        app.agents.push(Agent::new(name, std::env::temp_dir(), None, None));
    }
    for (n, a) in app.agents.iter_mut().enumerate() {
        (a.context, a.window, a.status) = (129_500 + n as u64 * 1_000, 400_000, Status::Idle);
        a.model = Some(if n % 2 == 0 { "openai/gpt-6.2-astra" } else { "claude-opus-5-5" }.into());
    }
    let table = "## Context Usage\n\n**Model:** claude-opus-5-5  \n**Tokens:** 129.5k / 400k (32%)\n\n### Estimated usage by category\n\n\
        | Category | Tokens | Percentage |\n|----------|--------|------------|\n| System prompt | 4.3k | 1.1% |\n| Skills | 4.3k | 1.1% |\n\
        | Messages | 114.3k | 28.6% |\n| Free space | 237.5k | 59.4% |\n| Autocompact buffer | 33k | 8.3% |\n";
    app.usages.insert("alice".into(), crate::app::usage(table).unwrap());
    (app.panel, app.context_pick) = (Some((Panel::Context, 0)), "alice".into());
    let n: u64 = std::env::var("FRAMES").ok().and_then(|n| n.parse().ok()).unwrap_or(2000);
    let measure = |what: &str, f: &mut dyn FnMut()| {
        let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
        let start = Instant::now();
        for _ in 0..n {
            f();
        }
        let took = start.elapsed() / n.max(1) as u32;
        let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n.max(1), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n.max(1));
        println!("{what}: {allocs} allocations, {bytes} bytes, {took:?} per frame");
    };
    match std::env::var("PART").as_deref() {
        Ok("terminal") => {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 30)).unwrap();
            measure("terminal frame", &mut || {
                term.draw(|f| app.draw(f)).unwrap();
            });
        }
        _ => {
            measure("tern Context picker", &mut || drop(app.context_picker()));
            measure("tern tray", &mut || drop(app.tray("")));
            // two members on a task each: the card's task line
            let held = "task 1030 (@alice) [part of 867] Wrapper'ı kaldırma 1/2 (874): Codex üyeleri yalnız OpenAI ile çalışsın\n\
                task 1034 (@bob) Tern üye kartı: görevli üyede yalnız görev numarası yazılsın, başlık yazılmasın";
            measure("tern tray, tasks held", &mut || drop(app.tray(held)));
        }
    }
}

/// What one draw of Tern's Spend panel costs: its nodes and their wire
/// JSON, three Claude API members, three tiles and a merge line.
/// Set BENCH_WITH_RECAP=1 to include a recorded API recap.
#[test]
#[ignore]
fn spend_panel_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = app();
    app.tern = true;
    for name in ["bob", "carol"] {
        app.agents.push(Agent::new(name, std::env::temp_dir(), None, None));
    }
    for (n, a) in app.agents.iter_mut().enumerate() {
        a.init = Some(crate::runtime::member::Init { key_source: "ANTHROPIC_API_KEY".into(), ..Default::default() });
        a.on_turn_end(Some(1.5 + n as f64), 0);
        (a.context, a.window) = (120_000 + n as u64 * 10_000, 400_000);
    }
    for (task, name, v) in [(7, "group cost", 4.0), (8, "group cost", 2.0), (8, "cost", 1.0), (9, "cost", 0.5)] {
        app.hub.add_metric(task, "collab", name, v, Some("$"), None, None).unwrap();
    }
    if std::env::var_os("BENCH_WITH_RECAP").is_some() {
        // Seed the same archived row on commits before and after recap support.
        app.hub.read(|s| {
            s.add_turn("(recap)", 0.0, 0.0, 0, [0; 4], None, Some("claude"), None, false).unwrap();
            s.add_turn("(recap)", 0.25, 0.0, 0, [1, 100, 0, 10], Some(true), Some("claude"), None, false).unwrap();
        });
    }
    app.open_spend();
    let shows_recap = app.spend().iter().any(|node| node.to_json().to_string().contains("Recaps"));
    println!("Spend recap shown: {shows_recap}");
    let n: u64 = std::env::var("COLLAB_BENCH_LOOPS").expect("set loop count").parse().unwrap();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    let mut sent = 0;
    for _ in 0..n {
        sent += app.spend().iter().map(|node| node.to_json().to_string().len()).sum::<usize>();
    }
    let took = start.elapsed().as_nanos();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
    std::hint::black_box(sent);
    println!("COLLAB_BENCH {allocs} {bytes} {took}");
}

/// What a Tern frame costs with Branch open, then with My messages open
/// on its list (1703): the whole view, its layer included.
#[test]
#[ignore]
fn branch_and_inbox_view_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(dir.path()).args(args).output().unwrap().status.success(), "{args:?}");
    git(&["init", "-q", "-b", "main"]);
    git(&["-c", "user.name=test", "-c", "user.email=t@t", "commit", "--allow-empty", "-qm", "base"]);
    let mut app = app();
    app.tern = true;
    app.paths.root = dir.path().into();
    for _ in 0..5 {
        app.entry("alice", Some(0), Kind::Post { to_me: true }, "Does the lexer stop one byte early?".into(), String::new());
    }
    let n: u64 = std::env::var("COLLAB_BENCH_LOOPS").expect("set loop count").parse().unwrap();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        for panel in [Panel::Branch, Panel::Inbox] {
            app.panel = Some((panel, 0));
            std::hint::black_box(app.view());
        }
    }
    let took = start.elapsed().as_nanos();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
    println!("COLLAB_BENCH {allocs} {bytes} {took}");
}

/// What a key in the composer costs with a full stream of 300 replies:
/// the edit and the Tern view it draws, one typed and one erased per loop.
#[test]
#[ignore = "measure on a quiet core"]
fn composer_key_cost_with_long_stream() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    let body = "The lexer stops one byte early. **Cause:** `peek` reads past the end.\n\n- one\n- two\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
    for k in 0..300 {
        app.entry(["alice", "bob"][k % 2], Some(k % 2), Kind::Post { to_me: false }, format!("[finding] {k}: {body}"), String::new());
    }
    let draft = "Hello, group";
    app.input.set(draft.into());
    let end = draft.encode_utf16().count();
    let n: u64 = std::env::var("COLLAB_BENCH_LOOPS").expect("set loop count").parse().unwrap();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        app.on_msg(Msg::Edit(end, end, "!".into(), end + 1, end));
        std::hint::black_box(app.view());
        app.on_msg(Msg::Edit(end, end + 1, String::new(), end, end + 1));
        std::hint::black_box(app.view());
    }
    let took = start.elapsed().as_nanos();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
    println!("COLLAB_BENCH {allocs} {bytes} {took}");
}

/// What the model pickers cost each frame with 20 OpenAI models kept:
/// tern's /model and Members pickers, the terminal's Members
/// window and /model sheet. PART picks one, for `perf stat -e
/// instructions:u` with FRAMES=0 and FRAMES=n. Run alone:
/// cargo test model_pickers_cost -- --ignored --nocapture
#[test]
#[ignore]
fn model_pickers_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let home = tempfile::tempdir().unwrap();
    let models: Vec<_> = (0..20)
        .map(|n| crate::harness::openai::models::Model {
            slug: format!("gpt-6.{n}-sol"),
            display_name: format!("GPT-6.{n} Sol"),
            window: Some(500_000),
            priority: None,
            tiers: None,
        })
        .collect();
    std::fs::write(home.path().join("codex-models.json"), serde_json::to_vec(&models).unwrap()).unwrap();
    // run alone: no other test reads the environment meanwhile
    unsafe { std::env::set_var("COLLAB_HOME", home.path()) };
    // a test's list is read from its own home, not the environment's
    crate::harness::openai::models::HOME.set(Some(home.path().to_owned()));
    let app = TerminalApp::new(app());
    let n: u64 = std::env::var("FRAMES").ok().and_then(|n| n.parse().ok()).unwrap_or(2000);
    let part: Option<usize> = std::env::var("PART").ok().and_then(|p| p.parse().ok());
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 45)).unwrap();
    let area = ratatui::layout::Rect::new(0, 0, 160, 45);
    let measure = |at: usize, what: &str, f: &mut dyn FnMut()| {
        if part.is_some_and(|p| p != at) {
            return;
        }
        let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
        let start = Instant::now();
        for _ in 0..n {
            f();
        }
        let took = start.elapsed() / n.max(1) as u32;
        let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n.max(1), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n.max(1));
        println!("{what}: {allocs} allocations, {bytes} bytes, {took:?} per frame");
    };
    measure(0, "tern /model", &mut || drop(app.model_picker(0)));
    measure(1, "tern members", &mut || drop(app.members_picker()));
    measure(2, "terminal members", &mut || {
        term.draw(|f| app.draw_members(f, area, 0)).unwrap();
    });
    measure(3, "terminal /model", &mut || {
        term.draw(|f| app.draw_pick(f, area, crate::app::Panel::Model(0), 0)).unwrap();
    });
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
        let sol = models::Model { slug: "gpt-6.2-sol".into(), display_name: "GPT-6.2 Sol".into(), window: None, priority: None, tiers: None };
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

#[test]
fn waiting_chip_events_cannot_overwrite_a_draft_or_take_a_replaced_suggestion() {
    let dock = |app: &App| app.view().regions()[1].unwrap().to_json().to_string();
    let mut app = App::offline(&["ann", "bob", "carol"]);
    app.agent_event(0, AgentEvent::Suggestion("look at the lexer".into()));
    app.agent_event(1, AgentEvent::Suggestion("run the tests".into()));
    app.agent_event(2, AgentEvent::Suggestion("merge it".into()));
    let bob = || Msg::Suggest("@bob run the tests".into());
    assert!(dock(&app).contains("@bob run the tests"));
    app.input.set("hi".into());
    assert!(!dock(&app).contains(r#""k":"suggestions""#));
    app.on_msg(bob());
    assert_eq!(app.input.text(), "hi");
    app.input.clear();
    assert!(dock(&app).contains("@bob run the tests"));
    app.agent_event(1, AgentEvent::Suggestion("run the lints".into()));
    app.on_msg(bob());
    assert!(app.input.is_empty());
    app.key(KeyEvent::from(KeyCode::Tab));
    assert_eq!(app.input.text(), "@bob run the lints");
    app.input.clear();
    assert!(dock(&app).contains(r#""placeholder":"⇥ Tab  @carol merge it""#));
}

#[test]
fn the_endpoint_window_hides_suggestions_and_ignores_waiting_chip_events() {
    let mut app = App::offline(&["ann", "bob"]);
    app.agent_event(0, AgentEvent::Suggestion("read the code".into()));
    app.agent_event(1, AgentEvent::Suggestion("run the tests".into()));
    let dock = |app: &App| app.view().regions()[1].unwrap().to_json().to_string();
    assert!(dock(&app).contains(r#""k":"suggestions""#));
    let home = tempfile::tempdir().unwrap();
    app.other_endpoints = Some(crate::app::other_endpoints::Window::new(home.path().into(), false));
    assert!(!dock(&app).contains(r#""k":"suggestions""#));
    let suggestions = app.ghosts.clone();
    let effect = app.on_msg(Msg::Suggest("@ann read the code".into()));
    assert!(app.input.is_empty());
    assert_eq!(app.ghosts, suggestions);
    assert!(effect.caret.is_none());
}

#[test]
fn a_todo_list_shows_as_a_checklist() {
    use crate::runtime::member::AgentEvent;
    let mut app = app();
    let todos = serde_json::json!({ "todos": [
        { "content": "Read the code", "activeForm": "Reading the code", "status": "completed" },
        { "content": "Run the tests", "activeForm": "Running the tests", "status": "in_progress" },
        { "content": "Commit", "activeForm": "Committing", "status": "pending" },
    ]});
    app.agent_event(0, AgentEvent::ToolUse { id: "1".into(), name: "Bash".into(), input: serde_json::json!({ "command": "ls" }) });
    app.agent_event(0, AgentEvent::ToolUse { id: "2".into(), name: "TodoWrite".into(), input: todos });
    app.agent_event(0, AgentEvent::ToolResult { id: "2".into(), is_error: false, text: "Todos have been modified successfully".into() });
    let n = app.entries.len() - 1;
    // out of the run: the call before stays, the plan is not hidden by the next
    app.agent_event(0, AgentEvent::ToolUse { id: "3".into(), name: "Bash".into(), input: serde_json::json!({ "command": "cargo test" }) });
    assert!(!app.entries[n].hidden && app.entries[n].run == 0);
    let c = app.node(n, false, false).to_json();
    assert_eq!((&c["p"]["target"], &c["p"]["note"]), (&serde_json::json!("Running the tests"), &serde_json::json!("1/3 done")));
    let list = c["c"].as_array().unwrap().iter().find(|k| k["k"] == "checklist").unwrap();
    let status: Vec<_> = list["p"]["phases"][0]["items"].as_array().unwrap().iter().map(|i| i["status"].as_str().unwrap()).collect();
    assert_eq!(status, ["done", "active", "pending"]);
    // its result's words are not shown
    assert!(!c.to_string().contains("modified successfully"));
    // the plan written again: the latest shows, the earlier one hides
    let again = serde_json::json!({ "todos": [{ "content": "Commit", "activeForm": "Committing", "status": "in_progress" }] });
    app.agent_event(0, AgentEvent::ToolUse { id: "4".into(), name: "TodoWrite".into(), input: again });
    let last = app.entries.len() - 1;
    assert!(app.entries[n].hidden && !app.entries[last].hidden);
    // the member's tray card says where it is in it
    assert_eq!(app.agents[0].plan.as_deref(), Some("0/1 · Committing"));
    app.agents[0].status = Status::Working;
    assert!(tray_card(&app.agents[0], None, "").to_json().to_string().contains("0/1 · Committing"));
    // idle, its plan left open says nothing: it is not at work on it
    app.agents[0].status = Status::Idle;
    assert!(!tray_card(&app.agents[0], None, "").to_json().to_string().contains("Committing"));
    // another member's plan leaves this one's be
    let theirs = serde_json::json!({ "todos": [{ "content": "Review", "activeForm": "Reviewing", "status": "in_progress" }] });
    app.spawn("bob");
    app.agent_event(1, AgentEvent::ToolUse { id: "5".into(), name: "TodoWrite".into(), input: theirs });
    assert!(!app.entries[last].hidden);
}

#[test]
fn a_turn_ends_with_a_receipt() {
    use crate::runtime::member::AgentEvent;
    let mut app = app();
    // a turn without a tool call leaves none
    app.agents[0].since = Some(Instant::now());
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    assert!(!app.entries.iter().any(|e| e.topic.starts_with("receipt")));
    app.agents[0].since = Some(Instant::now());
    let input = serde_json::json!({ "file_path": "/r/src/tui.rs", "old_string": "a", "new_string": "b" });
    app.agent_event(0, AgentEvent::ToolUse { id: "1".into(), name: "Edit".into(), input: input.clone() });
    app.agent_event(0, AgentEvent::ToolUse { id: "2".into(), name: "Edit".into(), input });
    app.agent_event(0, AgentEvent::ToolUse { id: "3".into(), name: "Bash".into(), input: serde_json::json!({ "command": "cargo test" }) });
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    let e = app.entries.last().unwrap();
    assert_eq!(e.topic, "receipt");
    assert!(e.text.starts_with("@alice · turn ended · ") && e.text.ends_with(" · 3 tool calls · changed tui.rs"), "{}", e.text);
    // in tern, omp's receipt: name, verb, the numbers, the file, Show
    let n = app.entries.len() - 1;
    let row = app.node(n, false, false).to_json();
    let r = &row["c"][0];
    assert_eq!(
        (&r["p"]["role"], &r["p"]["ref"], &r["p"]["status"]),
        (&serde_json::json!("omp.fleet.receipt"), &serde_json::json!("alice"), &serde_json::json!("done"))
    );
    let s = r.to_string();
    for want in [r#""text":"@alice""#, r#""text":"· turn ended""#, "3 tool calls", r#""text":"changed tui.rs""#, r#""text":"Show""#] {
        assert!(s.contains(want), "{want} missing: {s}");
    }
    // a turn ended on an error: failed, in red; one the person stopped: stopped
    let ended = |app: &mut App, stopped: bool, error: &str| {
        app.agents[0].since = Some(Instant::now());
        app.agents[0].stopped = stopped;
        app.agent_event(0, AgentEvent::Text("Partial reply.".into()));
        app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: error.into(), retry: Never });
        let n = app.entries.iter().rposition(|e| e.topic.starts_with("receipt")).unwrap();
        let r = app.node(n, false, false).to_json();
        (app.entries[n].text.split(" · ").next().unwrap().to_owned(), r["c"][0]["p"]["status"].as_str().unwrap().to_owned())
    };
    assert_eq!(ended(&mut app, false, "API Error: 529 Overloaded"), ("@alice failed".into(), "failed".into()));
    assert_eq!(ended(&mut app, true, "Interrupted"), ("@alice stopped".into(), "stopped".into()));
}

#[test]
fn a_reply_without_tools_keeps_its_usage_without_a_receipt() {
    let mut app = App::offline(&["alice", "bob"]);
    app.read_days();
    for (text, cost) in [("", 0.0), ("Nothing else to add.", 0.42)] {
        app.agents[0].since = Some(Instant::now());
        app.agent_event(0, AgentEvent::Text(text.into()));
        app.agent_event(0, AgentEvent::Thinking("Consider the result.".into()));
        app.entry("alice", None, Kind::Post { to_me: false }, "A group update.".into(), String::new());
        app.agent_event(1, AgentEvent::ToolUse { id: "other".into(), name: "Bash".into(), input: serde_json::json!({ "command": "pwd" }) });
        app.agent_event(0, AgentEvent::Used([1, 30_000, 28_000, 500]));
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(cost), window: 0, error: String::new(), retry: Never });
    }
    assert!(!app.entries.iter().any(|e| e.topic == "receipt"));
    assert_eq!(app.hub.read(|s| s.turns("alice", 1)).unwrap()[0].0, 0.42);
    let used = app.hub.read(|s| s.turns_between("alice", chrono::DateTime::UNIX_EPOCH, chrono::Utc::now())).unwrap();
    assert_eq!(used, [2, 60_000, 56_000, 1_000]);
    assert_eq!(app.days.last().unwrap().1, 0.42);
}

fn receipt_tool(app: &mut App) {
    app.agent_event(0, AgentEvent::ToolUse { id: "receipt-tool".into(), name: "Bash".into(), input: serde_json::json!({ "command": "pwd" }) });
}

#[test]
fn a_receipt_counts_the_turns_tokens_and_spend_where_known() {
    let mut app = app();
    // the receipt of member 0's turn: a reply, `used` in it, and its
    // session's spend at its end
    let turn = |app: &mut App, used: Option<[u64; 4]>, cost: f64| {
        app.agents[0].since = Some(Instant::now());
        app.agents[0].turn_from.0 = app.agents[0].cost();
        receipt_tool(app);
        if let Some(used) = used {
            app.agent_event(0, AgentEvent::Used(used));
        }
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(cost), window: 0, error: String::new(), retry: Never });
        let e = app.entries.iter().rfind(|e| e.topic == "receipt").unwrap();
        e.detail.lines().next().unwrap().split_once(" · ").map_or(String::new(), |(_, rest)| rest.to_owned())
    };
    let messages = app.hub.write(|s| s.message_count()).unwrap();
    // Claude Code: what it read uncached and wrote, and its dollars.
    assert_eq!(turn(&mut app, Some([3, 30_000, 28_000, 500]), 0.02), "2k tok · $0.02 · 1 tool call");
    assert_eq!(turn(&mut app, Some([1, 1_200_000, 1_100_000, 4_000]), 0.52), "104k tok · $0.50 · 1 tool call");
    // a screen line only: no message, nothing to the member
    assert_eq!(app.hub.write(|s| s.message_count()).unwrap(), messages);
    assert!(app.agents[0].queue.is_empty());
    // Antigravity: its quota, no dollars
    app.agents[0].harness = crate::harness::Kind::Antigravity;
    assert_eq!(turn(&mut app, Some([0, 5_000, 1_000, 200]), 0.0), "4k tok · 1 tool call");
    // OpenAI, on its plan: its turn's own requests, as kept
    use crate::harness::openai::responses::Usage;
    use crate::store::{Ended, Request};
    app.agents[0].harness = crate::harness::Kind::OpenAi;
    app.agents[0].session = Some("s1".into());
    let add = |app: &App, turn: i64, kind: &str, input: u64, cached: u64, output: u64| {
        let r = Request { name: "alice", session: "s1", turn, seq: 0, kind, model: "m", effort: None };
        let usage = Usage { input, cached, output, reasoning: 0, tier: None };
        app.hub.write(|s| s.request_add(&r, &Ended { usage: &usage, status: Some(200), error: None, tries: 1, ms: 1 })).unwrap();
    };
    // the requests are kept as the turn runs: `rows` before its end
    let receipt = |app: &mut App, rows: &[(i64, &str, u64, u64, u64)]| {
        app.agents[0].since = Some(Instant::now());
        app.agents[0].turn_from = (app.agents[0].cost(), app.agents[0].tokens_to.as_ref().map_or(0, |t| t.1));
        for &(turn, kind, input, cached, output) in rows {
            add(app, turn, kind, input, cached, output);
        }
        receipt_tool(app);
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
        let detail = app.entries.iter().rfind(|e| e.topic == "receipt").unwrap().detail.lines().next().unwrap();
        detail.strip_suffix(" · 1 tool call").unwrap().to_owned()
    };
    // a compaction in it counts; its suggestion, kept before its end, not
    let r = receipt(&mut app, &[(10, "turn", 30_000, 25_000, 900), (10, "compact", 1_000, 600, 0), (11, "suggest", 40_000, 0, 50)]);
    assert!(r.ends_with("s · 6k tok"), "{r}");
    // the suggestion kept after its end is not in the next turn's
    add(&app, 12, "suggest", 40_000, 0, 50);
    let r = receipt(&mut app, &[(20, "turn", 9_000, 8_000, 1_000)]);
    assert!(r.ends_with("s · 2k tok"), "{r}");
    // the next turn began before this one's end was read: not in it
    let r = receipt(&mut app, &[(30, "turn", 4_000, 1_000, 0), (31, "turn", 90_000, 0, 0)]);
    assert!(r.ends_with("s · 3k tok"), "{r}");
    // the side question of /btw is not the turn's either; none: not known
    let r = receipt(&mut app, &[(40, "btw", 9_000, 0, 100)]);
    assert!(!r.contains('·'), "{r}");
    // and the Spend count of the session has every request
    assert_eq!(app.agents[0].tokens[0], 8);
    // a turn with neither a call nor a reply leaves none
    let n = app.entries.len();
    app.agents[0].since = Some(Instant::now());
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    assert_eq!(app.entries.len(), n);
}

#[test]
fn a_turn_the_member_began_itself_counts_its_spend_from_its_start() {
    // as Claude Code's own turn on a background shell's end: nothing
    // collab sent starts it, and two come one after the other
    let mut app = app();
    app.agents[0].status = Status::Idle;
    let turn = |app: &mut App, cost: f64| {
        receipt_tool(app);
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(cost), window: 0, error: String::new(), retry: Never });
        let e = app.entries.iter().rfind(|e| e.topic == "receipt").unwrap();
        e.detail.lines().next().unwrap().rsplit(" · ").nth(1).unwrap().to_owned()
    };
    assert_eq!(turn(&mut app, 0.42), "$0.42");
    assert!(app.agents[0].status == Status::Idle);
    assert_eq!(turn(&mut app, 0.45), "$0.03");
}

#[test]
fn a_receipt_comes_back_the_same_after_a_restart() {
    let mut app = app();
    // A receipt from before the rule changed, and one with a kept tool.
    let old = app.entry("alice", Some(0), Kind::Info, "@alice finished · 4.0s".into(), "4.0s\n".into());
    app.entries[old].topic = "receipt".into();
    app.agents[0].since = Some(Instant::now());
    receipt_tool(&mut app);
    app.agent_event(0, AgentEvent::Used([1, 30_000, 28_000, 500]));
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(0.02), window: 0, error: String::new(), retry: Never });
    let kept = |app: &App| app.entries.iter().filter(|e| e.topic == "receipt").map(|e| (e.text.clone(), e.detail.clone())).collect::<Vec<_>>();
    let before = kept(&app);
    assert_eq!(before.len(), 2);
    assert!(before[1].0.contains(" · 2k tok · $0.02"), "{:?}", before[1]);
    app.keep().unwrap();
    let mut resumed = App::offline(&["alice"]);
    std::mem::swap(&mut resumed.paths, &mut app.paths);
    resumed.hub = app.hub.clone();
    assert!(resumed.replay());
    assert_eq!(kept(&resumed), before);
    for (ix, _) in resumed.entries.iter().enumerate().filter(|(_, e)| e.topic == "receipt") {
        assert!(resumed.node(ix, false, false).to_json().to_string().contains(crate::app::TURN_ENDED));
    }
    let lines = TerminalApp::new(resumed).stream_lines(12, 100);
    assert_eq!(lines.iter().filter(|row| row.spans.iter().any(|s| s.content == crate::app::TURN_ENDED)).count(), 2);
}

/// What a turn's end with its receipt costs (`DRAW=0`), or drawing that
/// receipt in both front ends (`DRAW=1`), `N` times: `DRAW=0 N=2000 cargo
/// nextest run --run-ignored only turn_receipt_cost --no-capture`. The
/// CPU instructions of one are the difference of two N over theirs.
#[test]
#[ignore = "measure on a quiet core"]
fn turn_receipt_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = app();
    let env = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<u32>().ok());
    let (n, draw, reply) = (env("N").unwrap_or(2000), env("DRAW") == Some(1), env("REPLY") == Some(1));
    let input = serde_json::json!({ "file_path": "/r/src/tui.rs", "old_string": "a", "new_string": "b" });
    let counts = || (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let report = |what: &str, t: Instant, (allocs, bytes): (u64, u64)| {
        let (a, b) = counts();
        println!("{what}: {:?}, {:.2} allocations, {:.2} bytes", t.elapsed() / n, (a - allocs) as f64 / f64::from(n), (b - bytes) as f64 / f64::from(n));
    };
    let turn = |app: &mut App, k: u32| {
        // as send_user begins it
        app.agents[0].since = Some(Instant::now());
        app.agents[0].turn_from.0 = app.agents[0].cost();
        if reply {
            app.agent_event(0, AgentEvent::Text("Nothing else to add.".into()));
        } else {
            app.agent_event(0, AgentEvent::ToolUse { id: k.to_string(), name: "Edit".into(), input: input.clone() });
        }
        app.agent_event(0, AgentEvent::Used([1, 30_000, 28_000, 500]));
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(0.02 * f64::from(k + 1)), window: 0, error: String::new(), retry: Never });
    };
    if !draw {
        let (t, before) = (Instant::now(), counts());
        for k in 0..n {
            turn(&mut app, k);
        }
        report(if reply { "reply and turn end" } else { "tool call and turn end" }, t, before);
        if !reply && n > 0 {
            let e = app.entries.iter().rfind(|e| e.topic.starts_with("receipt")).unwrap();
            assert!(e.text.contains(" · 2k tok · $0.02 · "), "{}", e.text);
        }
        return;
    }
    turn(&mut app, 0);
    let app = TerminalApp::new(app);
    let ix = app.entries.iter().rposition(|e| e.topic.starts_with("receipt")).unwrap();
    let (t, before) = (Instant::now(), counts());
    for _ in 0..n {
        std::hint::black_box(app.node(ix, false, false).to_json());
        std::hint::black_box(app.render_entry(&app.entries[ix], false, false, 12, 100));
    }
    report("receipt in tern and terminal", t, before);
}

#[test]
fn the_board_lists_the_last_tasks_done_under_finished() {
    // A task done alone left the board, and no panel showed it
    let app = App::offline(&["alice"]);
    let mut t = String::new();
    app.hub.add_task("Lexer: the EOF case", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.add_task("Docs", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.add_task("Docs: the panel", "robin", Some(2), &[], i64::MAX, &mut t).unwrap();
    for id in [1, 3] {
        app.hub.write(|s| s.claim(id, "alice", &mut t)).unwrap();
        app.hub.write(|s| s.done(id, "alice", Some("n"), None, &mut t)).unwrap();
    }
    let mut board = String::new();
    app.hub.board(&mut board).unwrap();
    // a member's read is as it was: only the open task
    assert!(!board.contains("Lexer") && board.contains("Docs"), "{board}");
    let phases = app.board_phases(&board).unwrap();
    let titles: Vec<&str> = phases.as_array().unwrap().iter().map(|p| p["title"].as_str().unwrap()).collect();
    // a part done stays under its task; only the one done alone is finished
    assert_eq!(titles, ["task 2 · open · Docs", "finished"]);
    assert_eq!(phases[1]["items"], serde_json::json!([{ "id": "1", "text": "1 · Lexer: the EOF case", "status": "done", "note": "@alice" }]));
    assert_eq!(app.open_task_rows(&board), 0, "an open parent with all parts done stays a heading");
    // with nothing open, the finished ones still show
    assert_eq!(app.board_phases("").unwrap()[0]["title"], "finished");
}

#[test]
fn task_groups_show_open_parts_before_closed_parts() {
    let mut app = TerminalApp::offline(&["alice", "bob"]);
    app.hub.write(|s| {
        let mut text = String::new();
        s.add_task(1, "Parser", "robin", None, None).unwrap();
        s.add_task(2, "Check input", "robin", Some(1), None).unwrap();
        s.add_task_due(3, "Check corner cases", "robin", Some(1), None, Some((2_000_000_000, Some("bob")))).unwrap();
        s.add_task(4, "Validate the grammar", "robin", Some(1), None).unwrap();
        s.add_task(5, "Try the old grammar", "robin", Some(1), None).unwrap();
        s.add_task(6, "Review the error messages", "robin", Some(1), None).unwrap();
        s.claim(4, "alice", &mut text).unwrap();
        s.drop_task(5, "robin", "No longer needed", &mut text).unwrap();
        s.claim(6, "alice", &mut text).unwrap();
        s.done(6, "alice", None, Some("bob"), &mut text).unwrap();
        for id in 7..=20 {
            s.add_task(id, &format!("Check fixture {}", id - 6), "robin", Some(1), None).unwrap();
            s.claim(id, "alice", &mut text).unwrap();
            s.done(id, "alice", None, None, &mut text).unwrap();
        }
    });
    app.panel = Some((Panel::Tasks, 0));

    let mut board = String::new();
    app.hub.board(&mut board).unwrap();
    let phases = app.board_phases(&board).unwrap();
    assert_eq!(phases.as_array().unwrap().len(), 1, "{phases}");
    let items = phases[0]["items"].as_array().unwrap();
    let ids: Vec<_> = items.iter().map(|item| number(&item["id"]).unwrap()).collect();
    assert_eq!(ids, [6, 4, 3, 2, 20, 19, 18, 17, 16, 15, 14, 13, 12, 11, 10, 9, 8, 7, 5]);
    assert_eq!(items[0]["note"], "@alice, in review by @bob");
    assert_eq!(items[1]["note"], "@alice");
    assert!(items[2]["note"].as_str().unwrap().starts_with("scheduled for "));
    assert_eq!(items[3]["status"], "pending");
    assert_eq!(items[18]["status"], "dropped");
    assert_eq!(app.open_task_rows(&board), 4, "the scheduled part counts, but the heading and settled parts do not");

    for mode in ["full", "hud"] {
        assert_eq!(app.checklist(&board, mode).unwrap().props()["phases"], phases);
    }
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 28)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let text = super::super::buffer_text(term.backend().buffer(), false);
    assert!(text.contains("14/19 done"), "{text}");
    assert!(text.find("Check input").unwrap() < text.find("Check fixture 14").unwrap(), "{text}");
    let plans = app.plan_approval(&board).unwrap().to_json().to_string();
    assert!(plans.contains("task 1 · Parser") && !plans.contains("Check corner cases"), "{plans}");
}

fn task_wait_scene() -> (App, i64) {
    let mut app = App::offline(&["alice", "bob"]);
    app.opts.human = "robin".into();
    app.hub.set_person("robin");
    let question = "@robin Should the new task view show the project check below the title?";
    let post = app.hub.post("alice", "question", question).unwrap();
    let i = app.entry("alice", None, Kind::Post { to_me: true }, format!("[question] {question}"), question.into());
    app.entries[i].post = post;
    app.hub.write(|s| {
        use crate::store::TaskWait;
        s.add_task(1, "Add the project check", "alice", None, None).unwrap();
        s.add_task(2, "Update the task view", "alice", None, None).unwrap();
        s.add_task(3, "Finish the task delivery", "bob", None, None).unwrap();
        s.claim(2, "alice", &mut String::new()).unwrap();
        s.claim(3, "bob", &mut String::new()).unwrap();
        s.set_task_wait(1, TaskWait::Reply(post)).unwrap();
        s.set_task_wait(2, TaskWait::Task(3)).unwrap();
    });
    app.panel = Some((Panel::Tasks, 0));
    (app, post)
}

fn held_task_wait_scene() -> (App, i64) {
    let (mut app, question) = task_wait_scene();
    app.sync_roster();
    app.hub.write(|s| s.set_task_wait(1, crate::store::TaskWait::HeldReply { question, reply: None })).unwrap();
    assert!(app.open_task_question(1, question));
    app.submit_text("Not yet. Wait for the merge.", true);
    let Some(crate::store::TaskWait::HeldReply { reply: Some(reply), .. }) = app.hub.read(|s| s.task_wait(1)).unwrap() else {
        panic!("expected the held reply")
    };
    app.panel = Some((Panel::Tasks, 0));
    (app, reply)
}

fn pr_wait_scene(pr_mode: bool) -> App {
    use crate::runtime::hub::Hub;
    use crate::store::{PrObservation, Session, TaskWait};
    use std::sync::Arc;
    let mut app = App::offline(&["alice", "bob"]);
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    app.hub = Arc::new(Hub::with_main_flow(Session::new(db).unwrap(), pr_mode).unwrap());
    app.hub.set_person("robin");
    app.panel = Some((Panel::Tasks, 0));
    let approved = "abc1234".to_owned() + &"a".repeat(33);
    let merged = "def5678".to_owned() + &"b".repeat(33);
    for (task, pr, title, observed) in [
        (4, 71, "Check the release notes", PrObservation::Open),
        (5, 72, "Update the packaged example", PrObservation::Closed),
        (6, 73, "Publish the reader guide", PrObservation::Different(&merged)),
    ] {
        let base = task - 3;
        let base = app.hub.write(|s| {
            s.add_task(base, "Deliver the PR", "alice", None, None).unwrap();
            s.claim(base, "alice", &mut String::new()).unwrap();
            s.done_delivery(base, "alice", None, None, false, Some(&approved), None, Some(pr), false, &mut String::new()).unwrap();
            s.add_task(task, title, "bob", None, None).unwrap();
            s.set_task_wait(task, TaskWait::Task(base)).unwrap();
            s.wait_target(base).unwrap().unwrap()
        });
        app.hub.observe_pr_wait(&base, observed, &|| false).unwrap();
    }
    app
}

const PR_WAIT_LABELS: [&str; 3] = ["waits for PR #71 to merge", "PR #72 closed without a merge", "PR #73 merged a different commit"];

#[test]
fn pr_wait_states_are_projected_on_all_boards_and_refresh_on_reopen() {
    let mut app = TerminalApp::new(pr_wait_scene(true));
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 32)).unwrap();
    terminal.draw(|f| app.draw(f)).unwrap();
    let terminal = super::super::buffer_text(terminal.backend().buffer(), false);
    app.tern = true;
    let tern = format!("{:?}", app.view());
    app.surface.browser = true;
    let props = |app: &App| {
        let mut board = String::new();
        app.hub.board(&mut board).unwrap();
        app.web_tasks_panel(&board).to_json()["c"][0]["p"].clone()
    };
    let list = props(&app);
    for (i, label) in PR_WAIT_LABELS.iter().enumerate() {
        assert!(terminal.contains(label), "{terminal}");
        assert!(tern.contains(label), "{tern}");
        let row = list["rows"].as_array().unwrap().iter().find(|r| r["id"] == i + 4).unwrap();
        assert_eq!(row["prWait"], *label);
        assert_eq!(row["needsYou"], false);
    }
    app.on_msg(Msg::WebTask(web_tasks::Action::Detail(5)));
    let closed = &props(&app)["detail"]["prWait"];
    assert_eq!(closed["release"], true);
    assert!(closed["url"].is_null() && closed["commits"].is_null());
    app.review.prs = vec![["73".into(), "alice".into(), "https://github.com/fixture/project/pull/73".into(), String::new()]];
    app.on_msg(Msg::WebTask(web_tasks::Action::Detail(6)));
    let detail = &props(&app)["detail"];
    assert_eq!(detail["prWait"]["commits"], serde_json::json!(["abc1234", "def5678"]));
    assert_eq!(detail["prWait"]["release"], true);
    assert_eq!(detail["prWait"]["url"], "https://github.com/fixture/project/pull/73");
    assert!(detail["history"].as_array().unwrap().iter().any(|row| row["step"] == "task.wait.pr"));
    let target = app.hub.read(|s| s.wait_target(3)).unwrap().unwrap();
    app.hub.observe_pr_wait(&target, crate::store::PrObservation::Open, &|| false).unwrap();
    let detail = &props(&app)["detail"];
    assert_eq!(detail["row"]["prWait"], "waits for PR #73 to merge");
    assert_eq!(detail["prWait"]["release"], false);

    let local = pr_wait_scene(false);
    let before = serde_json::to_vec(&props(&local)).unwrap();
    let target = local.hub.read(|s| s.wait_target(1)).unwrap().unwrap();
    local.hub.observe_pr_wait(&target, crate::store::PrObservation::Closed, &|| false).unwrap();
    local.surface.web_tasks.borrow_mut().clear();
    assert_eq!(serde_json::to_vec(&props(&local)).unwrap(), before);
    assert!(props(&local)["rows"].as_array().unwrap().iter().all(|row| row.get("prWait").is_none()));
}

#[test]
#[ignore = "capture PR waits in a terminal or Tern pane"]
fn pr_wait_fixture() {
    let mut app = TerminalApp::new(pr_wait_scene(true));
    if std::env::var_os("COLLAB_PR_WAIT_TERMINAL").is_some() {
        let mut term = ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(std::io::stdout())).unwrap();
        term.clear().unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        std::thread::sleep(Duration::from_secs(15));
    } else {
        let session = connect().expect("run in a Tern pane");
        let (_tx, rx) = std::sync::mpsc::channel();
        app.run_tsp(session, rx, &mut None, &mut false, None).unwrap();
    }
}

#[test]
fn answered_task_waits_show_the_reply_and_author_on_all_boards() {
    let (app, reply) = held_task_wait_scene();
    let mut app = TerminalApp::new(app);
    let note = format!("Reply #{reply} received; waits for @alice to release");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 32)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let terminal = super::super::buffer_text(term.backend().buffer(), false);
    assert!(terminal.contains(&note), "{terminal}");
    app.tern = true;
    let tern = format!("{:?}", app.view());
    assert!(tern.contains(&note) && !tern.contains("Open question"), "{tern}");
    app.surface.browser = true;
    let props = |app: &App| {
        let mut board = String::new();
        app.hub.board(&mut board).unwrap();
        app.web_tasks_panel(&board).to_json()["c"][0]["p"].clone()
    };
    let panel = props(&app);
    let row = panel["rows"].as_array().unwrap().iter().find(|r| r["id"] == 1).unwrap();
    assert_eq!(row["heldReply"], reply);
    assert_eq!(row["releaseBy"], "alice");
    assert_eq!(row["needsYou"], false);
    assert!(row["question"].is_null());
    app.on_msg(Msg::WebTask(web_tasks::Action::Detail(1)));
    assert!(!props(&app)["detail"]["actions"].as_array().unwrap().iter().any(|a| a == "assign"));
    app.agents[0].removed = true;
    app.sync_roster();
    assert!(props(&app)["detail"]["row"].get("releaseBy").is_none());
    let mut board = String::new();
    app.hub.board(&mut board).unwrap();
    assert!(board.contains(&format!("Reply #{reply} received; waits for the user to release")), "{board}");
}

#[test]
#[ignore = "capture the answered wait in a Tern pane"]
fn held_task_wait_fixture() {
    let (app, _) = held_task_wait_scene();
    let mut app = TerminalApp::new(app);
    if std::env::var_os("COLLAB_TASK_WAIT_TERMINAL").is_some() {
        let mut term = ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(std::io::stdout())).unwrap();
        term.clear().unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        std::thread::sleep(Duration::from_secs(15));
    } else {
        let session = connect().expect("run in a Tern pane");
        let (_tx, rx) = std::sync::mpsc::channel();
        app.run_tsp(session, rx, &mut None, &mut false, None).unwrap();
    }
}

#[test]
fn task_waits_show_on_both_boards_and_disappear_only_for_the_right_reply() {
    let (app, question) = task_wait_scene();
    let mut app = TerminalApp::new(app);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 28)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let text = super::super::buffer_text(term.backend().buffer(), false);
    assert!(text.contains("Waiting for robin’s answer"), "{text}");
    assert!(text.contains("Waiting for task 3 to merge"), "{text}");
    app.tern = true;
    let board = format!("{:?}", app.view());
    assert!(board.contains("Open question") && board.contains("Waiting for task 3 to merge"), "{board}");
    app.on_msg(Msg::OpenTaskQuestion(1, question));
    assert_eq!(app.replying().map(|e| e.post), Some(question));
    app.submit_text("Please move it down", true);
    assert_eq!(app.hub.read(|s| s.task_wait(1)).unwrap(), None);
    assert!(app.hub.read(|s| s.task_wait(2)).unwrap().is_some());
    assert!(!app.open_task_question(1, question));
}

#[test]
fn task_waits_answer_the_old_question_from_both_inboxes() {
    for tern in [false, true] {
        let (mut app, question) = task_wait_scene();
        app.tern = tern;
        let later = format!("re://{question} @robin Another detail about the layout");
        let posted = app.hub.post("alice", "finding", &later).unwrap();
        let i = app.entry("alice", None, Kind::Post { to_me: true }, format!("[finding] {later}"), later);
        app.entries[i].post = posted;
        app.submit(&format!("@alice re://{posted} Noted"));
        assert!(app.hub.read(|s| s.task_wait(1)).unwrap().is_some());
        app.panel = Some((Panel::Inbox, 0));
        // one row for the conversation: the question it waits on
        let rows = app.inbox();
        assert_eq!(app.entries[rows[0].0].post, question);
        assert!(rows.iter().all(|r| r.0 != i));
        if tern {
            app.on_msg(Msg::Entry(app.entries[i].serial, EntryAction::Read));
        } else {
            app.key(KeyCode::Enter.into());
        }
        assert_eq!(app.replying().map(|e| e.post), Some(question));
        app.submit_text("Please move the check down.", true);
        assert!(app.hub.read(|s| s.task_wait(1)).unwrap().is_none());
    }
}

#[test]
#[ignore = "capture in Tern or a terminal"]
fn task_wait_fixture() {
    let (app, question) = task_wait_scene();
    let mut app = TerminalApp::new(app);
    if std::env::var_os("COLLAB_WAIT_TERM").is_some() {
        crossterm::execute!(std::io::stdout(), crossterm::terminal::EnterAlternateScreen).unwrap();
        let mut term = ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(std::io::stdout())).unwrap();
        term.clear().unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        std::thread::sleep(Duration::from_secs(12));
        crossterm::execute!(std::io::stdout(), crossterm::terminal::LeaveAlternateScreen).unwrap();
        return;
    }
    app.tern = true;
    let mut session = connect().expect("run in a Tern pane");
    let sf = session.open(SurfaceOptions::inline().title("Task waits").role("omp.session")).unwrap();
    session.stylesheet(sf, "collab", Some(SHEET)).unwrap();
    app.surface.cols = session.caps().cols;
    if std::env::var_os("COLLAB_WAIT_QUESTION").is_some() {
        assert!(app.open_task_question(1, question));
    }
    session.render(sf, app.view()).unwrap();
    while let Ok(Some(event)) = session.next(Some(Duration::from_secs(12))) {
        if let Input::Msg(msg, _) = event {
            app.on_msg(msg);
        }
        app.surface.cols = session.caps().cols;
        session.render(sf, app.view()).unwrap();
    }
}

#[test]
fn the_board_pill_shows_only_while_a_task_waits() {
    // With every task done, the pill over the composer said "All done 10/10"
    let mut app = App::offline(&["alice"]);
    app.panel = None;
    let pill = |app: &App| app.view().regions()[1].unwrap().to_json().to_string().contains("omp.hud.todo");
    let mut t = String::new();
    app.hub.add_task("Lexer", "robin", None, &[], i64::MAX, &mut t).unwrap();
    assert!(pill(&app));
    app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
    // held, it still waits
    assert!(pill(&app));
    app.hub.write(|s| s.done(1, "alice", Some("n"), None, &mut t)).unwrap();
    assert!(!pill(&app));
    // the full list keeps the finished one
    assert_eq!(app.board_phases("").unwrap()[0]["title"], "finished");
    // a scheduled task waits too
    let due = chrono::Utc::now().timestamp() + 3600;
    app.hub.add_task_due("Later", "robin", None, &[], i64::MAX, Some((due, None)), None, &mut t).unwrap();
    assert!(pill(&app));
}

#[test]
fn help_opens_the_keys_panel() {
    let mut app = app();
    app.tern = true;
    // past the welcome, which has no Keys seg
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    // a seg in the bar opens it too
    let bar = extras(&app);
    assert!(bar["c"].as_array().unwrap().iter().any(|s| s["p"]["key"] == "keys" && s["p"]["text"] == "Help" && s["p"]["icon"] == "help"));
    // in the composer's bar, as omp's status line: no status row of its
    // own in the dock, which collab's sheet would place
    assert!(!app.view().regions()[1].unwrap().child_nodes().iter().any(|n| n.kind() == "status"));
    assert!(!SHEET.contains("collab.beside") && !SHEET.contains("dock.bar"));
    // a word with no space ("open_branch/pick_branch_row/…") breaks in
    // its box, the task list's popup too, rather than run past it;
    // with no weight, any rule of the kit's wins
    assert!(SHEET.contains("\n:where(*) { overflow-wrap: break-word; }"));
    app.submit("/help");
    assert!(app.panel == Some((Panel::Keys, 0)));
    let view = app.view();
    let o = view.regions()[2].expect("the layer").child_nodes()[0].to_json();
    assert_eq!((&o["p"]["role"], &o["p"]["actions"]["outside"]), (&serde_json::json!("omp.overlay.hotkeys"), &serde_json::json!("close")));
    let layout = keyed(&o, "layout");
    let sections = keyed(layout, "sections")["c"].as_array().unwrap().iter().filter(|node| node["p"]["role"] == "collab.help.section").collect::<Vec<_>>();
    assert_eq!(
        sections.iter().map(|node| node["p"]["text"].as_str().unwrap()).collect::<Vec<_>>(),
        ["Writing  11", "Panels  6", "A member asks  3", "Group  9", "Members  16", "Tasks  13", "Session  4", "Rules  5"]
    );
    assert_eq!(sections[0]["p"]["on"], true);
    let writing = keyed(layout, "detail0").to_string();
    assert!(writing.contains("Send to the group") && !o.to_string().contains("Antigravity has no category breakdown"));

    app.on_msg(Msg::HelpSection(1));
    let view = app.view();
    let panels = view.regions()[2].unwrap().to_json().to_string();
    assert!(panels.contains(r#"{"t":"ctrl+t","s":"key"}"#) && panels.contains(r#"{"t":"ctrl+d","s":"key"}"#));
    app.on_msg(Msg::HelpSection(4));
    let view = app.view();
    let members = view.regions()[2].unwrap().to_json().to_string();
    assert!(members.contains("Antigravity has no category breakdown") && members.contains(" [platform]"));
    assert!(!members.contains("Browse what you sent"));

    app.on_msg(Msg::HelpSection(u16::MAX));
    let rules = serde_json::Value::from(app.paths.data.join(crate::rules::FILE).display().to_string()).to_string();
    let allowed = serde_json::Value::from(app.paths.data.join(crate::runtime::member::permissions::ALLOWED).display().to_string()).to_string();
    let view = app.view();
    let help = view.regions()[2].unwrap().to_json().to_string();
    assert!(help.contains(&rules) && help.contains(&allowed) && help.contains("refuses a member's tool call") && help.contains("Bash | git stash pop"));
    app.tsp_input(Input::Key(Key::named("escape")), "s1", &mut true);
    assert!(app.panel.is_none());
}

#[test]
fn help_arrows_choose_a_section_without_recalling_history() {
    let mut app = app();
    app.tern = true;
    app.input.set("sent before".into());
    app.key(KeyEvent::from(KeyCode::Enter));
    app.input.set("unsent draft".into());
    app.panel = Some((Panel::Keys, 20));
    app.on_msg(Msg::Keys);
    app.on_msg(Msg::Keys);
    assert!(app.panel == Some((Panel::Keys, 0)));
    for (key, expected) in [("up", Some(0)), ("down", Some(1)), ("down", Some(2)), ("up", Some(1)), ("escape", None)] {
        app.tsp_input(Input::Key(Key::named(key)), "s1", &mut true);
        assert!(app.panel == expected.map(|i| (Panel::Keys, i)), "{key}");
        assert_eq!(app.input.text(), "unsent draft");
    }
    assert!(app.recall(&KeyEvent::from(KeyCode::Up)));
    assert_eq!(app.input.text(), "sent before");
}

#[test]
fn spend_thresholds_include_antigravity_context_history() {
    let mut app = TerminalApp::offline(&["alice", "olga", "gemini"]);
    app.agents[0].contexts.extend([100_000, 30_000]);
    app.agents[1].harness = crate::harness::Kind::OpenAi;
    app.agents[1].contexts.extend([60_000, 120_000, 80_000]);
    let a = &mut app.agents[2];
    a.harness = crate::harness::Kind::Antigravity;
    a.contexts.extend([40_000, 20_000]);
    app.panel = Some((Panel::Spend, 0));
    app.spend_detail = Some(2);

    // collab compacts every platform's members alike: one chart, a series
    // each, its thresholds said for all
    let nodes: Vec<_> = app.spend().iter().map(Node::to_json).collect();
    let all = &nodes.iter().find(|n| n["p"]["key"] == "contexts").unwrap()["p"];
    assert_eq!(
        all["series"],
        serde_json::json!([
            {"label": "@alice", "token": "accent", "values": [100.0, 30.0]},
            {"label": "@olga", "token": "syntaxNumber", "values": [60.0, 120.0, 80.0]},
            {"label": "@gemini", "token": "warning", "values": [40.0, 20.0]}
        ])
    );
    assert_eq!(all["marks"][0]["value"], 100.0);
    assert_eq!(
        all["summary"],
        "context at each turn's end; a merge compacts past 100K, a turn past 150K (200K with a task); each only 20K above the size after a compaction"
    );
    assert_eq!(nodes.iter().filter(|n| n["p"]["key"].as_str().is_some_and(|k| k.starts_with("contexts"))).count(), 1);

    // the terminal: the same words once, a legend, and one plot with a dot color a member
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 60)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = super::super::buffer_text(term.backend().buffer(), false);
    assert_eq!(s.matches("context at each turn's end").count(), 1, "{s}");
    assert!(s.contains("each only 20K above the size after a compaction") && !s.contains("collab does not auto-compact"), "{s}");
    assert!(s.contains("● @alice 30K  ● @olga 80K  ● @gemini 20K"), "{s}");
    assert!(s.contains("120K ") && s.contains("100K ") && s.contains("┄") && s.contains("  0K "), "{s}");
    let dots: std::collections::HashSet<_> = term.backend().buffer().content.iter().filter(|c| c.symbol() == "•").map(|c| c.fg).collect();
    assert_eq!(dots.len(), 3, "{s}");
}

#[test]
fn spend_context_menu_keeps_colors_and_picks_only_charted_members() {
    let mut app = App::offline(&["alice", "bob", "carol", "dave"]);
    for (a, v) in app.agents.iter_mut().zip([[20_000, 40_000], [300_000, 280_000], [50_000, 20_000]]) {
        a.contexts.extend(v);
    }
    app.on_msg(Msg::Spend);
    // the drawn series, and each checkbox's label and state while Members is open
    let graph = |app: &App| {
        let nodes: Vec<_> = app.spend().iter().map(Node::to_json).collect();
        let node = |key| nodes.iter().find(|n| n["p"]["key"] == key).unwrap();
        let menu = node("context-menu");
        let boxes = menu["c"][1]["c"].as_array().map_or(Vec::new(), |labels| {
            labels.iter().map(|l| (l["c"][1]["p"]["text"].as_str().unwrap().to_owned(), l["c"][0]["p"]["checked"].as_bool().unwrap())).collect()
        });
        (node("contexts")["p"]["series"].as_array().unwrap().clone(), boxes)
    };
    let button = |app: &App| app.spend().iter().map(Node::to_json).find(|n| n["p"]["key"] == "context-menu").unwrap()["c"][0]["p"]["text"].clone();
    assert_eq!(button(&app), "Members");
    let (all, boxes) = graph(&app);
    assert_eq!((all.len(), boxes.len()), (3, 0));
    // tern's own legend names the lines: no buttons of collab's, no rule
    assert_eq!(all.iter().map(|s| s["label"].as_str().unwrap()).collect::<Vec<_>>(), ["@alice", "@bob", "@carol"]);
    assert!(!SHEET.contains("context-legend") && !SHEET.contains(".lg"));
    app.on_msg(Msg::SpendContext(3));
    assert_eq!(graph(&app).0, all);
    app.on_msg(Msg::SpendMembers(true));
    let boxes = graph(&app).1;
    assert_eq!(boxes, [("@alice".to_owned(), false), ("@bob".to_owned(), false), ("@carol".to_owned(), false)]);
    app.on_msg(Msg::SpendMembers(false));

    // Members opens and closes the row of tern's checkboxes; a flip in it
    // reaches collab as the terminal legend's click does
    let events = [
        (r#"{"ev":"action","sf":"s1","id":"layer.context-menu.members","act":"click"}"#, true),
        (r#"{"ev":"action","sf":"s1","id":"layer.context-menu.members","act":"click"}"#, false),
        (r#"{"ev":"action","sf":"s1","id":"layer.context-menu.members","act":"click"}"#, true),
        (r#"{"ev":"change","sf":"s1","id":"layer.context-menu.context-members.0.0","name":"member","value":"0","checked":true}"#, true),
    ];
    let fake = Fake(Default::default(), events.iter().map(|(e, _)| format!("\x1b_tsp;e;{e}\x1b\\").into_bytes()).collect());
    let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    for (event, open) in events {
        let menu = app.spend().into_iter().find(|n| n.to_json()["p"]["key"] == "context-menu").unwrap();
        session.render(sf, View::new().main(ui::col()).layer(ui::col().child(menu))).unwrap();
        let Some(Input::Msg(msg, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("no route for {event}") };
        app.on_msg(msg);
        assert_eq!(app.spend.context_menu, open, "{event}");
    }
    assert_eq!(graph(&app).0, [all[0].clone()]);
    app.on_msg(Msg::SpendContext(2));
    let (drawn, boxes) = graph(&app);
    assert_eq!(drawn, [all[0].clone(), all[2].clone()]);
    assert_eq!(boxes.iter().map(|(_, on)| *on).collect::<Vec<_>>(), [true, false, true]);
    // the closed button tells the chart is narrowed
    app.on_msg(Msg::SpendMembers(false));
    assert_eq!(graph(&app).1, []);
    assert_eq!(button(&app), "Members · 2");

    app.on_msg(Msg::SpendContext(0));
    assert_eq!(graph(&app).0, [all[2].clone()]);
    app.on_msg(Msg::SpendContext(2));
    assert_eq!(graph(&app).0, all);

    app.on_msg(Msg::SpendContext(0));
    app.on_msg(Msg::ClosePanel);
    app.on_msg(Msg::SpendContext(1));
    app.on_msg(Msg::Spend);
    assert_eq!(graph(&app).0, all);

    app.on_msg(Msg::SpendContext(0));
    app.agents[0].contexts.clear();
    assert_eq!(graph(&app).0, [all[1].clone(), all[2].clone()]);
    app.on_msg(Msg::SpendContext(2));
    app.remove("carol");
    assert_eq!(graph(&app).0, [all[1].clone()]);
    app.agents[2].removed = false;
    assert_eq!(graph(&app).0, [all[1].clone(), all[2].clone()]);

    app.agents[2].contexts[1] = 22_000;
    assert_eq!(graph(&app).0[1]["values"], serde_json::json!([50.0, 22.0]));
}

#[test]
fn clicking_the_terminal_context_legend_filters_the_plot_and_its_scale() {
    let mut app = TerminalApp::offline(&["alice", "bob", "gemini", "carol"]);
    for (a, c) in app.agents.iter_mut().zip([50_000, 300_000, 20_000, 240_000]) {
        a.contexts.push(c);
    }
    app.panel = Some((Panel::Spend, 0));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(42, 25)).unwrap();
    let draw = |term: &mut ratatui::Terminal<ratatui::backend::TestBackend>, app: &TerminalApp| {
        term.draw(|f| app.draw(f)).unwrap();
        super::super::buffer_text(term.backend().buffer(), false)
    };
    let click = |screen: &str, name: &str, app: &mut TerminalApp| {
        let (y, x) = screen.lines().enumerate().find_map(|(y, s)| s.find(name).map(|x| (y, s[..x].chars().count()))).expect("visible legend name");
        app.click(ratatui::layout::Position::new(x as u16, y as u16));
    };
    let all = draw(&mut term, &app);
    assert!(all.contains("300K "));
    click(&all, "@alice 50K", &mut app);
    assert_eq!(app.context_selection(), [0]);
    let filtered = draw(&mut term, &app);
    assert!(filtered.contains("│100K ") || filtered.contains("│ 100K "), "{filtered}");
    assert!(!filtered.contains("│300K ") && !filtered.contains("│ 300K "), "{filtered}");
    click(&filtered, "@gemini 20K", &mut app);
    assert_eq!(app.context_selection(), [0, 2]);
    let _ = draw(&mut term, &app);
    app.panel = Some((Panel::Spend, 3));
    let scrolled = draw(&mut term, &app);
    click(&scrolled, "@gemini 20K", &mut app);
    assert_eq!(app.context_selection(), [0]);
    let scrolled = draw(&mut term, &app);
    click(&scrolled, "@alice 50K", &mut app);
    assert!(app.context_selection().is_empty());
}

#[test]
fn the_terminal_context_chart_draws_one_sample_once_and_keeps_every_key() {
    // a new member's one turn is one dot, not a line across the chart
    let one = [40.0];
    let plotted = super::super::render::plot(&[(ratatui::style::Color::Cyan, &one)], Some(100.0), "K", 60, 6);
    let dots: usize = plotted.iter().flat_map(|l| &l.spans).filter(|s| s.content.starts_with('•')).map(|s| s.content.chars().count()).sum();
    assert_eq!(dots, 1);

    // a narrow terminal wraps the legend: the last member's key stays
    let mut app = TerminalApp::offline(&["alice", "olga", "gemini"]);
    for (a, c) in app.agents.iter_mut().zip([30_000, 80_000, 20_000]) {
        a.contexts.push(c);
    }
    app.panel = Some((Panel::Spend, 0));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(40, 60)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = super::super::buffer_text(term.backend().buffer(), false);
    assert!(s.contains("● @gemini 20K"), "{s}");
    let dots = term.backend().buffer().content.iter().filter(|c| c.symbol() == "•").count();
    assert_eq!(dots, 3, "{s}");
}

/// The Spend sheet's frame with a Claude, an OpenAI and an Antigravity
/// member's context histories: FRAMES frames (10000), Tern's nodes or, with
/// TERMINAL set, the terminal's draw.
#[test]
#[ignore]
fn spend_contexts_frame() {
    use std::sync::atomic::Ordering::Relaxed;

    let mut app = TerminalApp::offline(&["alice", "olga", "gemini"]);
    app.agents[1].harness = crate::harness::Kind::OpenAi;
    app.agents[2].harness = crate::harness::Kind::Antigravity;
    for (i, a) in app.agents.iter_mut().enumerate() {
        a.contexts.extend((0..50u64).map(|t| 20_000 + (t * 7_919 + i as u64 * 13_000) % 180_000));
    }
    app.panel = Some((Panel::Spend, 0));
    let n: u32 = std::env::var("FRAMES").ok().and_then(|n| n.parse().ok()).unwrap_or(10_000);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 50)).unwrap();
    let terminal = std::env::var_os("TERMINAL").is_some();
    let mut frame = || {
        if terminal {
            term.draw(|f| app.draw(f)).unwrap();
        } else {
            drop(std::hint::black_box(app.spend()));
        }
    };
    frame();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        frame();
    }
    let took = start.elapsed();
    if n > 0 {
        let (allocs, bytes) = (crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
        println!("{:.2} allocations, {:.2} bytes, {:?} per frame", allocs as f64 / n as f64, bytes as f64 / n as f64, took / n);
    }
}

#[test]
fn the_spend_seg_opens_what_the_group_spent() {
    let mut app = app();
    app.tern = true;
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    let sheet = |app: &App| {
        let view = app.view();
        let mut o = view.regions()[2].expect("the layer").child_nodes()[0].to_json();
        assert_eq!((&o["p"]["head"], &o["p"]["actions"]["outside"]), (&serde_json::json!("Usage"), &serde_json::json!("close")));
        // the provider sections are spend_puts_each_provider_under_its_heading's
        if let Some(c) = o["c"].as_array_mut() {
            c.retain(|n| !n["p"]["key"].as_str().is_some_and(|k| k.starts_with("limits-")));
        }
        // a window in the middle, as the Branch picker: no side, large, dimmed behind
        assert_eq!((&o["p"]["side"], &o["p"]["size"], &o["p"]["modal"]), (&serde_json::Value::Null, &serde_json::json!("lg"), &serde_json::json!(true)));
        o
    };
    // nothing measured yet: the spend tile and the members, no means
    app.agents[0].on_turn_end(Some(1.5), 0);
    (app.agents[0].context, app.agents[0].window) = (130_000, 1_000_000);
    app.open_spend();
    let o = sheet(&app);
    // tern's documented stat tiles, not omp's usage roles
    assert_eq!(o["c"][0]["k"], serde_json::json!("stats"));
    let tiles = o["c"][0]["p"]["items"].as_array().unwrap();
    assert_eq!(tiles.len(), 1);
    assert_eq!(tiles[0]["value"], serde_json::json!("$1.50"));
    let members = o["c"].as_array().unwrap().iter().find(|n| n["p"]["key"] == "members").unwrap().to_string();
    // Alice's login route is unknown but her reported USD is known.
    assert!(members.contains("@alice") && members.contains("$1.50 reported") && members.contains("login not known"), "{members}");
    // each merge's group cost and each task's cost: their means, and
    // the merges in task order as a line
    // a cost never counted, $0, is no task's cost
    for (task, name, v) in [(7, "group cost", 4.0), (8, "group cost", 2.0), (8, "cost", 1.0), (9, "cost", 0.0), (9, "group cost", 0.0)] {
        app.hub.add_metric(task, "collab", name, v, Some("$"), None, None).unwrap();
    }
    // a part a member gave back is no task's cost
    app.hub.add_cost_part(8, 50.0, crate::store::Paid::Api).unwrap();
    let o = sheet(&app);
    let tiles = o["c"][0]["p"]["items"].as_array().unwrap();
    let said: Vec<_> = tiles.iter().map(|t| (t["label"].clone(), t["value"].clone(), t["sub"].clone())).collect();
    assert_eq!(
        said,
        [
            (serde_json::json!("Reported USD"), serde_json::json!("$1.50"), serde_json::json!("from reports")),
            (serde_json::json!("USD per merge"), serde_json::json!("$3.00"), serde_json::json!("mean of 2")),
            (serde_json::json!("USD per task"), serde_json::json!("$1.00"), serde_json::json!("mean of 1")),
        ]
    );
    let chart = o["c"].as_array().unwrap().iter().find(|n| n["p"]["key"] == "merges").unwrap().to_string();
    assert!(chart.contains("Reported USD per merge · $4.00 → $2.00"), "{chart}");
    // each member's context at its turns' ends: a compaction is a drop,
    // the merge's threshold a mark
    app.agents[0].on_turn_end(Some(1.5), 0);
    app.agents[0].context = 40_000;
    app.agents[0].on_turn_end(Some(1.6), 0);
    let o = sheet(&app);
    let p = &o["c"].as_array().unwrap().iter().find(|n| n["p"]["key"] == "contexts").expect("the context chart")["p"];
    assert_eq!(p["series"], serde_json::json!([{"label": "@alice", "token": "accent", "values": [130.0, 40.0]}]));
    assert_eq!(p["marks"][0]["value"], serde_json::json!(100.0));
    let ix = app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Bash x".into(), String::new());
    app.entries[ix].at = "14:03".into();
    let o = sheet(&app);
    let keys: Vec<_> = o["c"].as_array().unwrap().iter().filter_map(|n| n["p"]["key"].as_str()).collect();
    assert!(!keys.contains(&"activity"), "old tool-call map is present");
    assert!(keys.windows(2).any(|pair| pair == ["activity-calendar", "members"]), "{keys:?}");
    // past MERGE_POINTS merges the line has the last ones, the tile all
    // of them
    for task in 10..10 + MERGE_POINTS as i64 {
        app.hub.add_metric(task, "collab", "group cost", task as f64, Some("$"), None, None).unwrap();
    }
    let o = sheet(&app);
    assert_eq!(o["c"][0]["p"]["items"][1]["sub"], serde_json::json!(format!("mean of {}", MERGE_POINTS + 2)));
    let merge = |o: &serde_json::Value| o["c"].as_array().unwrap().iter().find(|n| n["p"]["key"] == "merges").unwrap()["p"].clone();
    let p = merge(&o);
    assert_eq!(p["series"].as_array().unwrap().len(), MERGE_POINTS);
    assert!(p["series"].as_array().unwrap().iter().all(|point| point.get("title").is_none()));
    let summary = format!("Reported USD per merge, the {MERGE_POINTS} highest-numbered tasks · $10.00 → ${:.2}", (9 + MERGE_POINTS) as f64);
    assert_eq!(p["summary"], serde_json::json!(summary));
    // a low-numbered task merged last: in the tile's mean, not in the
    // line of the highest-numbered tasks, as its summary says
    app.hub.add_metric(5, "collab", "group cost", 50.0, Some("$"), None, None).unwrap();
    let o = sheet(&app);
    assert_eq!(o["c"][0]["p"]["items"][1]["sub"], serde_json::json!(format!("mean of {}", MERGE_POINTS + 3)));
    let p = merge(&o);
    assert_eq!((p["series"].as_array().unwrap().len(), &p["summary"]), (MERGE_POINTS, &serde_json::json!(summary)));
    app.surface.browser = true;
    let web = app.spend().into_iter().map(|node| node.to_json()).find(|node| node["p"]["key"] == "merges").unwrap();
    let points = web["p"]["series"].as_array().unwrap();
    for (task, point) in (10..10 + MERGE_POINTS).zip(points) {
        assert_eq!(point["value"], serde_json::json!(task as f64));
        assert_eq!(point["title"], serde_json::json!(format!("Task {task}")));
        assert!(point.get("label").is_none());
    }
    app.surface.browser = false;
    app.key(KeyEvent::from(KeyCode::Esc));
    assert!(app.panel.is_none());
}

#[test]
fn spend_lists_members_in_name_order() {
    let names = ["claude", "z", "clara"];
    let app = App::offline(&names);
    let spend = app.spend();
    let list = spend.iter().find(|node| node.props()["key"] == "members").unwrap();
    let listed: Vec<_> = list.child_nodes().iter().map(|node| node.props()["label"].as_str().unwrap()).collect();
    assert_eq!(listed, ["@clara", "@claude", "@z"]);
}

#[test]
fn a_running_check_has_its_row_over_the_composer() {
    let app = App::offline(&["alice"]);
    let checks = |app: &App| {
        app.view().regions()[1].unwrap().child_nodes().iter().find(|n| n.props().get("role") == Some(&serde_json::json!("collab.checks"))).map(|n| n.to_json())
    };
    assert!(checks(&app).is_none());
    app.hub.check_start(4, "1a2b3c4");
    let s = checks(&app).unwrap().to_string();
    assert!(s.contains("omp.hud.progress") && s.contains("check · task 4") && s.contains("\"elapsed\""), "{s}");
    assert!(!s.contains("\"value\"") && !s.contains("/1710"), "{s}");
    // its nextest run's place fills the bar, a failure in red
    let progress = |done, failed| Some(crate::nextest::Progress { done, total: 1710, failed });
    app.hub.check_progress(4, "1a2b3c4", progress(812, 1));
    let s = checks(&app).unwrap().to_string();
    assert!(s.contains(" · 812/1710") && s.contains(" · 1 failed") && s.contains("\"error\""), "{s}");
    assert!(s.contains(&format!("\"value\":{}", 812.0 / 1710.0)), "{s}");
    // at the summary it sweeps again
    app.hub.check_progress(4, "1a2b3c4", None);
    assert!(!checks(&app).unwrap().to_string().contains("\"value\""));
    // gone once it ends
    assert!(app.hub.check_end(4, "1a2b3c4"));
    assert!(checks(&app).is_none());
}

#[test]
fn the_persons_posts_a_member_has_not_got_wait_in_the_queue() {
    let mut app = App::offline(&["alice", "bob"]);
    let queue = |app: &App| {
        app.view().regions()[1].unwrap().child_nodes().iter().find(|n| n.props().get("role") == Some(&serde_json::json!("omp.queue"))).map(|n| n.to_json())
    };
    assert!(queue(&app).is_none());
    app.agents[0].status = Status::Working;
    app.agents[1].status = Status::Working;
    app.agents[0].harness = crate::harness::Kind::Claude;
    // an OpenAI member moves its command too (`Live::steer`); Antigravity's does not
    app.agents[1].harness = crate::harness::Kind::Antigravity;
    let post = |id: i64, author: &str, body: &str| crate::runtime::hub::Posted {
        id,
        author: author.into(),
        kind: "say".into(),
        body: body.into(),
        mentions: Vec::new(),
        about: Default::default(),
    };
    app.posted(post(7, "robin", "hello all\nsecond line"));
    // a member's post is no queue of the person's
    app.posted(crate::runtime::hub::Posted { mentions: vec!["alice".into()], ..post(8, "bob", "@alice look") });
    let q = queue(&app).expect("the queue");
    let items = q["c"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{q}");
    assert_eq!(
        (&items[0]["p"]["role"], &items[0]["c"][1]["p"]["text"], &items[0]["c"][2]["p"]["text"]),
        (&serde_json::json!("omp.queue.item"), &serde_json::json!("hello all"), &serde_json::json!("waits for @alice @bob"))
    );
    // Steer at the row's end cuts in, so it goes now, a
    // quiet icon, not a loud button
    let steer = &items[0]["c"][3]["p"];
    assert_eq!(
        (&steer["key"], &steer["icon"], &steer["variant"]),
        (&serde_json::json!("steer"), &serde_json::json!("send"), &serde_json::json!("quiet")),
        "{q}"
    );
    assert_eq!(steer["title"], "Steer: deliver this now. A running command stops for @bob.");
    // once alice has read it in the group, mid-turn, it waits for bob
    // alone, though her queue still holds it till her turn ends
    let slot = app.hub.join("alice").expect("a slot");
    app.hub.set_seen(slot, 7);
    assert_eq!(app.hub.seen("alice"), 7);
    assert_eq!(queue(&app).unwrap()["c"][0]["c"][2]["p"]["text"], "waits for @bob");
    assert_eq!(queue(&app).unwrap()["c"][0]["c"][3]["p"]["title"], "Steer: interrupt the turn and deliver this now. A running command stops.");
    app.agents[0].queue.clear();
    assert_eq!(queue(&app).unwrap()["c"][0]["c"][2]["p"]["text"], "waits for @bob");
    app.agents[1].queue.clear();
    assert!(queue(&app).is_none());
    // "waits for" sits on the post's line, not above its middle
    assert!(SHEET.contains("[data-role='omp.queue.count'] { flex: none; position: relative; top: 3px; }"));
}

#[test]
fn a_queued_post_cancelled_reaches_no_one_and_leaves_the_group() {
    let mut app = App::offline(&["alice", "bob"]);
    app.agents[0].status = Status::Working;
    let id = app.hub.post("robin", "say", "@alice wait, not that").unwrap();
    app.posted(crate::runtime::hub::Posted {
        id,
        author: "robin".into(),
        kind: "say".into(),
        body: "@alice wait, not that".into(),
        mentions: vec!["alice".into()],
        about: Default::default(),
    });
    app.held.push(("bob".into(), id, format!("[collab] #{id} @robin wrote to you:\n@alice wait, not that")));
    let q = app.view().regions()[1]
        .unwrap()
        .child_nodes()
        .iter()
        .find(|n| n.props().get("role") == Some(&serde_json::json!("omp.queue")))
        .map(|n| n.to_json())
        .expect("the queue");
    // the newest one no member has: "⌥ ↑ Edit" after Steer at the row's end
    assert_eq!(q["c"][0]["c"][4]["p"]["key"], "edit", "{q}");
    assert_eq!(q["c"][0]["c"][4]["c"][0]["p"]["keys"], serde_json::json!(["alt", "up"]), "{q}");
    // Alt+↑ takes it back, only into an empty composer
    let alt_up = KeyEvent::new(KeyCode::Up, KeyModifiers::ALT);
    app.input.set("draft".into());
    assert!(!app.edit_queued(&alt_up));
    app.input.clear();
    assert!(app.edit_queued(&alt_up));
    assert!(app.agents[0].queue.is_empty() && app.held.is_empty());
    assert!(app.queued().is_empty());
    // the stream says so; the group has it no more; its text is back to mend
    let e = app.entries.iter().find(|e| e.post == id).unwrap();
    assert!(e.kind == Kind::Info && e.text == "taken back: @alice wait, not that", "{}", e.text);
    let mut recent = Vec::new();
    app.hub.write(|s| s.recent(10, &mut recent)).unwrap();
    assert!(recent.iter().all(|r| r.id != id));
    assert_eq!(app.input.text(), "@alice wait, not that");
    // Edit's click with a draft written meanwhile: back over it, nothing lost
    let again = app.hub.post("robin", "say", "@alice once more").unwrap();
    app.posted(crate::runtime::hub::Posted {
        id: again,
        author: "robin".into(),
        kind: "say".into(),
        body: "@alice once more".into(),
        mentions: vec!["alice".into()],
        about: Default::default(),
    });
    app.input.set("a draft".into());
    app.unsend(again);
    assert_eq!(app.input.text(), "@alice once more\na draft");
    app.input.clear();
    // one an idle member got at once, or one a member read, has no
    // Cancel and stays
    let cancel = |app: &App| app.view().regions()[1].unwrap().to_json().to_string().contains(r#""key":"edit""#);
    let to_all = app.hub.post("robin", "say", "both of you").unwrap();
    app.posted(crate::runtime::hub::Posted {
        id: to_all,
        author: "robin".into(),
        kind: "say".into(),
        body: "both of you".into(),
        mentions: Vec::new(),
        about: Default::default(),
    });
    assert_eq!(app.queued().len(), 1);
    assert!(!cancel(&app));
    app.unsend(to_all);
    assert_eq!(app.agents[0].queue.len(), 1);
    app.agents[0].queue.clear();
    let read = app.hub.post("robin", "say", "@alice and this").unwrap();
    app.posted(crate::runtime::hub::Posted {
        id: read,
        author: "robin".into(),
        kind: "say".into(),
        body: "@alice and this".into(),
        mentions: vec!["alice".into()],
        about: Default::default(),
    });
    assert!(cancel(&app));
    let slot = app.hub.join("alice").expect("a slot");
    app.hub.set_seen(slot, read);
    app.held.push(("bob".into(), read, format!("[collab] #{read} @robin wrote to you:\n@alice and this")));
    assert!(!cancel(&app));
}

#[test]
fn a_tool_card_is_folded_so_a_long_command_is_one_line() {
    let mut app = app();
    // running, nothing in it yet: folded all the same
    let run = app.entry("alice", Some(0), Kind::Tool(ToolState::Running), "Bash cd /a; git show x | grep -n key; cargo test".into(), String::new());
    // an edit's head is one line too: the person opens its diff
    let edit = app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Edit src/lib.rs".into(), String::new());
    app.entries[edit].diff = vec![(Mark::Del, "a".into()), (Mark::Add, "b".into())];
    let card = |i: usize| app.node(i, false, false).to_json();
    let folded = (&serde_json::json!(true), &serde_json::json!(true));
    assert_eq!((&card(run)["p"]["collapsible"], &card(run)["p"]["collapsed"]), folded);
    assert_eq!((&card(edit)["p"]["collapsible"], &card(edit)["p"]["collapsed"]), folded);
}

#[test]
fn recorded_multi_file_patch_keeps_legacy_diff_and_reads_back_every_file() {
    use crate::runtime::member::{RecordedFile, RecordedHunk, RecordedPatch};

    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths.data = dir.path().to_path_buf();
    let event =
        |id: &str, path: &str| AgentEvent::ToolUse { id: id.into(), name: "Write".into(), input: serde_json::json!({"file_path": path, "content": "one\n"}) };
    let result = |id: &str| AgentEvent::ToolResult { id: id.into(), is_error: false, text: "ok".into() };
    app.agent_event(0, event("old", "old.txt"));
    app.agent_event(0, result("old"));
    app.agent_event(0, event("patch", "one.txt"));
    let file = |path: &str, lines: &[&str]| {
        RecordedFile::new(path.into(), vec![RecordedHunk { old_start: 1, new_start: 1, lines: lines.iter().map(|l| (*l).to_owned()).collect() }])
    };
    let mut moved = RecordedFile::new("moved.txt".into(), vec![]);
    moved.from = Some("before.txt".into());
    app.agent_event(
        0,
        AgentEvent::PatchRecorded {
            id: "patch".into(),
            patch: RecordedPatch { files: vec![file("one.txt", &["+one"]), file("two.txt", &["-old", "+two"]), moved], uncertain: false },
        },
    );
    app.agent_event(0, result("patch"));

    let assert_card = |app: &App| {
        let ix = app.entries.iter().position(|e| e.text.starts_with("Write one.txt")).unwrap();
        let view = app.transcript_node(ix, false, false, false);
        assert_eq!(view.props()["meta"], serde_json::json!(["@alice", "+2 −1"]));
        let files = view.child_nodes().iter().find(|n| n.props()["key"] == "patch").unwrap();
        let diffs: Vec<_> = files.child_nodes().iter().map(|n| &n.child_nodes()[1].props()["path"]).collect();
        assert_eq!(diffs, [&serde_json::json!("one.txt"), &serde_json::json!("two.txt"), &serde_json::json!("moved.txt")]);
        assert_eq!(files.child_nodes()[1].child_nodes()[1].props()["text"], "@@ -1,1 +1,1 @@\n-old\n+two\n");
        assert_eq!(files.child_nodes()[2].child_nodes()[0].props()["text"], "before.txt → moved.txt");
        assert_eq!(files.child_nodes()[2].child_nodes()[1].props()["text"], "rename from before.txt\nrename to moved.txt\n");
    };
    assert_card(&app);
    app.keep().unwrap();
    let disk = std::fs::read_to_string(dir.path().join(super::super::STREAM_FILE)).unwrap();
    let lines: Vec<serde_json::Value> = disk.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let old = lines.iter().find(|l| l["text"].as_str().is_some_and(|s| s.starts_with("Write old.txt"))).unwrap();
    assert!(old.get("patch").is_none());
    // An old reader gets the same first file and ignores the added field.
    #[derive(serde::Deserialize)]
    struct Legacy {
        diff: Vec<(Mark, String)>,
    }
    let new = lines.iter().find(|l| l.get("patch").is_some()).unwrap();
    let legacy: Legacy = serde_json::from_value(new.clone()).unwrap();
    assert_eq!(legacy.diff, [(Mark::At, "@@ line 1".into()), (Mark::Add, "one".into())]);
    let mut reopened = App::offline(&["alice"]);
    reopened.paths.data = dir.path().to_path_buf();
    assert!(reopened.restore());
    assert!(reopened.entries.iter().any(|e| e.text.starts_with("Write old.txt") && e.patch.is_none() && !e.diff.is_empty()));
    assert_card(&reopened);
}

#[test]
fn refused_native_patches_keep_the_owner_not_the_proposed_count() {
    use crate::harness::native::patch::shown;
    use crate::runtime::member::{RecordedFile, RecordedHunk, RecordedPatch};

    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["luna", "sol"]);
    app.agents[0].harness = crate::harness::Kind::OpenAi;
    app.paths.data = dir.path().to_path_buf();
    let why = "apply_patch refused: the file changed before the patch ran.";
    let confirmed = RecordedFile::new("confirmed.txt".into(), vec![RecordedHunk { old_start: 1, new_start: 1, lines: vec!["+one".into()] }]);
    for (member, path, record, result) in [
        (0, "old.txt", None, why),
        (0, "denied.txt", Some(RecordedPatch::default()), "Denied"),
        (0, "uncertain.txt", Some(RecordedPatch { files: vec![], uncertain: true }), why),
        (0, "confirmed.txt", Some(RecordedPatch { files: vec![confirmed], uncertain: true }), why),
        (1, "other.txt", None, why),
    ] {
        let patch = format!("*** Begin Patch\n*** Add File: {path}\n+one\n*** End Patch");
        let (name, input) = shown(&patch, std::path::Path::new(""));
        app.agent_event(member, AgentEvent::ToolUse { id: "patch".into(), name, input });
        let ix = app.tools["patch"];
        assert_eq!(app.transcript_node(ix, false, false, true).props()["meta"], serde_json::json!(["+1"]));
        if let Some(patch) = record {
            app.agent_event(member, AgentEvent::PatchRecorded { id: "patch".into(), patch });
        }
        app.agent_event(member, AgentEvent::ToolResult { id: "patch".into(), is_error: true, text: result.into() });
    }
    let cards = |app: &App| {
        for (ix, e) in app.entries.iter().enumerate().filter(|(_, e)| matches!(e.kind, Kind::Tool(_))) {
            let other = e.text.starts_with("Write other.txt");
            let confirmed = e.text.starts_with("Write confirmed.txt");
            let uncertain = confirmed || e.text.starts_with("Write uncertain.txt");
            for named in [false, true] {
                let card = app.transcript_node(ix, false, false, named);
                assert_eq!(card.props()["title"], if named { format!("@{} · Write", e.who) } else { "Write".into() });
                let mut meta = Vec::new();
                if !named {
                    meta.push(format!("@{}", e.who));
                }
                if confirmed || other {
                    meta.push("+1".into());
                }
                assert_eq!(card.props()["meta"], serde_json::json!(meta), "{}", e.text);
                assert_eq!(card.props().get("note").is_some(), other);
                let body = card.to_json()["c"].to_string();
                assert_eq!(body.contains("\"k\":\"diff\""), confirmed || other, "{body}");
                assert_eq!(body.contains("Some file changes could not be verified."), uncertain);
                if !other {
                    assert!(body.contains(if e.text.starts_with("Write denied.txt") { "Denied" } else { why }));
                }
            }
        }
    };
    cards(&app);
    app.keep().unwrap();
    let mut reopened = App::offline(&["luna", "sol"]);
    reopened.agents[0].harness = crate::harness::Kind::OpenAi;
    reopened.paths.data = dir.path().to_path_buf();
    assert!(reopened.restore());
    assert!(reopened.entries.iter().find(|e| e.text.starts_with("Write old.txt")).unwrap().patch.is_none());
    let denied = reopened.entries.iter().find(|e| e.text.starts_with("Write denied.txt")).unwrap();
    assert!(denied.patch.as_ref().is_some_and(|p| p.files.is_empty() && !p.uncertain));
    assert!(!denied.diff.is_empty(), "legacy readers retain the first file's proposed diff");
    cards(&reopened);
}

#[test]
fn an_edit_is_a_numbered_diff_and_a_long_one_folds() {
    let s = |m: Mark, l: &str| (m, l.to_owned());
    // two lines of context before line 5, the change, one after
    let d = vec![s(Mark::At, "@@ line 5"), s(Mark::Same, "a"), s(Mark::Same, "b"), s(Mark::Del, "c"), s(Mark::Add, "C"), s(Mark::Same, "d")];
    let h = diff_hunks(&d);
    assert_eq!(h.len(), 1);
    assert_eq!((h[0].old_start, h[0].new_start), (Some(3), Some(3)));
    assert_eq!(h[0].lines, [" a", " b", "-c", "+C", " d"]);
    // a MultiEdit's second hunk: on its new side past the 2 lines the first added
    let multi = vec![s(Mark::At, "@@ line 2"), s(Mark::Add, "x"), s(Mark::Add, "y"), s(Mark::At, "@@ line 9"), s(Mark::Del, "z")];
    let h = diff_hunks(&multi);
    assert_eq!(h.iter().map(|h| (h.old_start, h.new_start)).collect::<Vec<_>>(), [(Some(2), Some(2)), (Some(9), Some(11))]);
    // a change not found in its file: one hunk, unnumbered
    let h = diff_hunks(&[s(Mark::Add, "x")]);
    assert_eq!((h.len(), h[0].old_start, h[0].lines.clone()), (1, None, vec!["+x".to_owned()]));
    let mut app = app();
    let edit = app.entry("ann", Some(0), Kind::Tool(ToolState::Ok), "Edit src/lib.rs".into(), String::new());
    app.entries[edit].diff = d;
    let c = app.node(edit, false, false).to_json();
    let diff = c["c"].as_array().unwrap().iter().find(|n| n["k"] == "diff").expect("a diff");
    assert_eq!((&diff["p"]["path"], &diff["p"]["hunks"][0]["oldStart"]), (&serde_json::json!("src/lib.rs"), &serde_json::json!(3)));
    // the head names the line the change starts at
    assert_eq!(c["p"]["target"], "src/lib.rs:5");
    // its head is laid out as Tern lays out a tool's (1692)
    assert!(!SHEET.contains(".sf-tool-head"));
    // short or long, its head is one line: the person opens the diff
    for len in [1, 30] {
        app.entries[edit].diff = (0..len).map(|n| s(Mark::Add, &n.to_string())).collect();
        let c = app.node(edit, false, false).to_json();
        assert!(c["p"]["collapsed"] == serde_json::json!(true) && c["p"].get("preview").is_none(), "{len}: {c}");
    }
}

#[test]
fn an_old_call_carries_its_output_once_opened() {
    let mut app = app();
    let call = app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Bash ls".into(), "{}\n\n── result ──\nCargo.toml".into());
    let has_out = |app: &App| app.node(call, false, false).to_json().to_string().contains("Cargo.toml");
    assert!(has_out(&app));
    // past the last WITH_OUTPUT entries the frame does not copy it
    for n in 0..WITH_OUTPUT {
        app.entry("bob", None, Kind::Text, n.to_string(), String::new());
    }
    assert!(!has_out(&app));
    // tern says it opened: it is there from then on
    let card = format!("{:?}", app.node(call, false, false));
    assert!(card.contains(r#"Event("toggle")"#), "{card}");
    app.opened.push(call);
    assert!(has_out(&app));
}

#[test]
fn the_ask_card_counts_the_asks_behind_it() {
    let mut app = app();
    let note = |app: &App| {
        let view = app.view();
        let dock = view.regions()[1].unwrap();
        dock.child_nodes().iter().find(|n| n.kind() == "tool").expect("the ask card").props()["note"].clone()
    };
    for (who, what) in [("alice", "Bash git push"), ("carol", "Bash rm -rf target")] {
        let ix = app.entry(who, None, Kind::Ask(AskState::Pending), what.into(), String::new());
        app.asks.push_back(ix);
    }
    assert_eq!(note(&app), "+1 more · Ctrl+Y allow · Ctrl+A always · Ctrl+N deny");
    app.asks.pop_back();
    assert_eq!(note(&app), "Ctrl+Y allow · Ctrl+A always · Ctrl+N deny");
}

#[test]
fn tern_approval_labels_match_the_terminal_choices() {
    use crate::app::{AGY_COMMAND_ANSWERS, ANSWERS, MCP_ANSWERS, RULE_ANSWERS};
    use serde_json::json;

    for (case, choices) in
        [("default", ANSWERS.as_slice()), ("rule", RULE_ANSWERS.as_slice()), ("antigravity", AGY_COMMAND_ANSWERS.as_slice()), ("mcp", MCP_ANSWERS.as_slice())]
    {
        let mut app = app();
        match case {
            "default" => show_approval(&mut app, &approval_cases()[0]),
            "rule" => app.agent_event(
                0,
                AgentEvent::RuleAsk { request_id: "r1".into(), tool: "Bash".into(), input: json!({"command":"git status"}), rule: "rule".into() },
            ),
            "antigravity" => {
                app.agents[0].harness = crate::harness::Kind::Antigravity;
                app.agent_event(
                    0,
                    AgentEvent::GroupCommandAsk { request_id: "r1".into(), tool: "run_command".into(), input: json!({"CommandLine":"git status"}) },
                );
            }
            "mcp" => {
                let _answer = decision_ask(&mut app, "r1");
            }
            _ => unreachable!(),
        }
        let view = app.view();
        let card = view.regions()[1].unwrap().child_nodes().iter().find(|n| n.kind() == "tool").unwrap();
        let ask = &card.props()["ask"];
        assert_eq!(app.answers(), choices, "{case}");
        assert_eq!(ask["allow"], choices[0].0, "{case}");
        assert_eq!(ask["deny"], choices.last().unwrap().0, "{case}");
        assert_eq!(ask["always"], choices.iter().find(|c| c.2).map_or(json!(false), |c| json!(c.0)), "{case}");
    }
}

#[test]
fn antigravity_command_card_states_the_scope_of_saved_approval() {
    use crate::app::{AGY_COMMAND_ANSWERS, AGY_COMMAND_WARNING, AgentEvent};
    use serde_json::json;

    let mut app = app();
    app.agents[0].harness = crate::harness::Kind::Antigravity;
    app.agent_event(0, AgentEvent::GroupCommandAsk { request_id: "1".into(), tool: "run_command".into(), input: json!({"CommandLine":"git status"}) });
    let view = app.view();
    let dock = view.regions()[1].unwrap();
    let card = dock.child_nodes().iter().find(|n| n.kind() == "tool").unwrap();
    assert_eq!(card.props()["ask"]["always"], AGY_COMMAND_ANSWERS[1].0);
    assert_eq!(card.props()["ask"]["text"], format!("git status\n\n{AGY_COMMAND_WARNING}"));
    assert!(AGY_COMMAND_ANSWERS[1].0.contains(card.props()["title"].as_str().unwrap()));
}

#[test]
fn only_completed_member_pipe_tables_use_the_stream_width() {
    let mut app = app();
    app.tern = true;
    app.surface.pace = true;
    let table = "| Module | Provider |\n| --- | :---: |\n| Terminal | Tern |";
    for (body, variant) in [
        (table.to_owned(), "auto"),
        ("a short reply".to_owned(), "bubble"),
        ("a | b\nordinary prose".to_owned(), "bubble"),
        ("a | b | c\n--- | ---".to_owned(), "bubble"),
        (format!("````md\n```\n{table}\n````"), "bubble"),
        (format!("~~~md\n{table}\n~~~"), "bubble"),
        ("    | a | b |\n    | --- | --- |".to_owned(), "bubble"),
        (r"a \| example | b".to_owned() + "\n---|---", "auto"),
    ] {
        let ix = app.entry("alice", Some(0), Kind::Text, body, String::new());
        assert!(app.entries[ix].wide_table.get().is_none());
        let msg = app.transcript_node(ix, false, true, true);
        assert_eq!(msg.props()["variant"], variant);
        assert_eq!(msg.props()["actions"][0]["act"], "copy");
        assert_eq!(app.entries[ix].wide_table.get(), Some(&(variant == "auto")));
    }
    app.agent_event(0, AgentEvent::Delta(table.into()));
    let ix = app.live[0].unwrap();
    let message = app.transcript_node(ix, false, true, true);
    assert_eq!(message.props()["variant"], "bubble");
    assert_eq!(message.child_nodes().iter().find(|n| n.kind() == "md").unwrap().props()["stream"], true);
    app.agent_event(0, AgentEvent::Text(table.into()));
    let message = app.transcript_node(ix, false, true, true);
    assert_eq!(message.props()["variant"], "bubble");
    assert!(app.entries[ix].wide_table.get().is_none());
    let now = Instant::now();
    app.surface.replies.submitted(now, None);
    assert!(app.surface.replies.tick(now + Duration::from_secs(3)));
    let message = app.transcript_node(ix, false, true, true);
    assert_eq!(message.props()["variant"], "auto");
    assert_eq!(message.child_nodes().iter().find(|n| n.kind() == "md").unwrap().props()["text"], table);

    let post = app.entry("bob", Some(1), Kind::Post { to_me: true }, format!("[answer] {table}"), String::new());
    app.unread.push(post);
    let message = app.transcript_node(post, false, true, true);
    assert_eq!(message.props()["variant"], "auto");
    assert_eq!(message.props()["status"], "for you");
    assert_eq!(message.props()["reveal"], "always");
    assert_eq!(message.child_nodes().iter().find(|n| n.kind() == "md").unwrap().props()["text"], table);
}

#[test]
fn member_messages_use_the_stream_width_only_when_the_pane_is_narrow() {
    let mut app = app();
    let body = "Plain text.\n\n- A list item.\n\n```rust\nlet c = next_char();\n```";
    let post = app.entry("alice", Some(0), Kind::Post { to_me: false }, body.into(), String::new());
    let quoted = "> A note from Alice.\n\nHere is my reply.";
    let reply = app.entry("bob", Some(1), Kind::Text, quoted.into(), String::new());
    let mine = app.entry("robin", None, Kind::Mine, "Keep both tests.".into(), String::new());
    for (cols, variant) in [(0, "bubble"), (47, "auto"), (150, "bubble")] {
        app.surface.cols = cols;
        let view = app.view();
        let main = view.regions()[0].unwrap();
        let message = |i: usize| main.child_nodes().iter().find(|n| n.kind() == "message" && n.props()["key"] == app.entries[i].serial).unwrap();
        for (i, who) in [(post, "@alice"), (reply, "@bob")] {
            assert_eq!(message(i).props()["variant"], variant);
            assert_eq!(message(i).props()["author"], who);
            assert_eq!(message(i).props()["continued"], false);
        }
        assert!(message(reply).child_nodes().iter().any(|n| n.kind() == "md" && n.props()["text"] == quoted));
        assert_eq!(message(mine).props()["side"], "end");
        assert_ne!(message(mine).props().get("variant").and_then(|v| v.as_str()), Some("auto"));
    }
}

#[test]
fn a_message_for_the_person_stands_out() {
    let mut app = app();
    let post = |id: i64, to: &str, body: &str| crate::runtime::hub::Posted {
        id,
        author: "bob".into(),
        kind: "question".into(),
        body: body.into(),
        mentions: vec![to.into()],
        about: Default::default(),
    };
    app.posted(post(1, "robin", "@robin which way?\nthe second line"));
    app.posted(post(2, "carol", "@carol ok"));
    let view = app.view();
    let dock = view.regions()[1].unwrap();
    // a toast says who wrote, its first line under it
    let toast = dock.child_nodes().iter().find(|n| n.kind() == "toast").expect("a toast");
    let p = toast.props();
    assert_eq!(
        (&p["text"], &p["sub"], &p["tone"]),
        (&serde_json::json!("@bob wrote to you"), &serde_json::json!("@robin which way?"), &serde_json::json!("info"))
    );
    // the message says it is for the person until read; the other does not
    let stream = view.regions()[0].unwrap();
    let main = stream.to_json().to_string();
    assert_eq!(main.matches(r#""status":"for you""#).count(), 1, "{main}");
    // and it has collab's quiet accent bar, no yellow, the other not
    assert_eq!(main.matches(FOR_ME).count(), 1, "{main}");
    let text = stream.child_nodes()[0].child_nodes().iter().find(|n| n.kind() == "md").unwrap();
    assert_eq!(text.props()["role"].as_str(), Some(FOR_ME));
    // both posts in a bubble, as the person's own are
    assert_eq!(main.matches(r#""variant":"bubble""#).count(), 2, "{main}");
    assert!(SHEET.contains(FOR_ME) && SHEET.contains("font-size: 14px") && SHEET.contains("border-left: 2px solid var(--sf-c-accent)"));
    // a member's Copy stays where tern puts it, under its message: moved
    // beside it, tern 0.9.55 left it at the row's far right
    assert!(!SHEET.contains(".sf-msg-foot"));
    // the stream's text is tern's own 13px: 12 and 12.5 were too small
    assert!(!SHEET.contains(".sf-message, .sf-tool:not(.ask-card), .sf-card"));
    assert!(!SHEET.contains("var(--warn) r g b"));
    // the seg shows its tone on a bell, and a click goes to it; first
    // under the prompt
    let bar = app.composer_bar(true, Vec::new(), None, None).to_json();
    let seg = &bar["c"][0]["c"][0];
    assert_eq!((&bar["c"][0]["p"]["key"], &seg["p"]["key"]), (&serde_json::json!("extras"), &serde_json::json!("unread")), "{bar}");
    assert_eq!(seg["p"]["spans"], serde_json::json!([{ "t": "messages · 1 new", "s": "warning" }]));
    // tern's inbox icon in the icon slot, as the other segs have theirs, the seg in the warning tone
    assert_eq!((&seg["p"]["icon"], &seg["p"]["tone"]), (&serde_json::json!("inbox"), &serde_json::json!("warning")), "{seg}");
    // its key is in its hover tip, not on the bar
    assert_eq!(seg["p"]["title"], "My Messages  Ctrl+P");
    // a click on it opens the person's inbox: the posts to it, newest first
    app.posted(post(3, "robin", "@robin and this?"));
    app.panel = Some((Panel::Inbox, 0));
    let view = app.view();
    let sheet = view.regions()[2].expect("the layer").child_nodes()[0].to_json();
    assert_eq!(sheet["p"]["head"], "My messages");
    assert_eq!(sheet["p"]["side"], "right");
    assert_eq!(sheet["p"]["size"], "md");
    // not modal, as the Tasks sheet: a modal one pauses the stream's animations
    assert_eq!(sheet["p"]["modal"], serde_json::Value::Null);
    assert_eq!(sheet["p"]["actions"]["outside"], "close");
    assert!(!SHEET.contains("collab.inbox"));
    // Ctrl+P closes it, and opens it again
    let ctrl_p = KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL);
    app.tern_key(ctrl_p);
    assert!(app.panel.is_none());
    app.tern_key(ctrl_p);
    assert!(matches!(app.panel, Some((Panel::Inbox, _))));
    // Tern hides key hints in phone mode. The close button needs visible text.
    let close = keyed(keyed(&sheet, "end"), "x");
    assert_eq!(close["k"], "button");
    assert_eq!(close["p"]["text"], "esc");
    assert_eq!(close["p"]["title"], "Close");
    assert_eq!(close["p"]["aria"], "Close");
    assert!(close["p"]["keys"].is_null() && close["p"]["icon"].is_null(), "{close}");
    let event = concat!("\x1b_tsp;e;", r#"{"ev":"action","sf":"s1","id":"layer.inbox.end.x","act":"click"}"#, "\x1b\\");
    let fake = Fake(Default::default(), [event.as_bytes().to_vec()].into());
    let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    session.render(sf, app.view()).unwrap();
    let Some(Input::Msg(msg, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("no route for inbox close") };
    assert!(matches!(msg, Msg::ClosePanel));
    app.on_msg(msg);
    assert!(app.panel.is_none());
    // a mail list: who and the kind, the first line, "new" while unread,
    // and a dot before its who in bold
    let posts = keyed(&sheet, "posts")["c"].as_array().unwrap();
    let rows: Vec<(&str, &str, bool, &str, &str)> = posts
        .iter()
        .map(|p| {
            let label = &p["p"]["label"];
            (
                label[0]["t"].as_str().unwrap(),
                label[1]["t"].as_str().unwrap(),
                label[1]["s"] == "strong",
                p["p"]["detail"].as_str().unwrap(),
                p["p"]["value"][0]["t"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(rows, [("● ", "@bob · question", true, "and this?", "new"), ("● ", "@bob · question", true, "which way?", "new")]);
    let newest = app.entries.len() - 1;
    // sending a message in tern reads none of them: My messages does;
    // closed, as Enter on its list opens a row
    app.tern = true;
    app.panel = None;
    app.input.set("@bob on it".into());
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(app.unread.len(), 2);
    app.panel = Some((Panel::Inbox, 0));
    // a click on one reads it whole in the sheet, read
    app.read(Some(newest));
    assert!(!app.unread.contains(&newest) && app.unread.len() == 1);
    let sheet = app.view().regions()[2].unwrap().child_nodes()[0].to_json();
    let s = sheet.to_string();
    for want in [r#""author":"@bob""#, "question", "@robin and this?"] {
        assert!(s.contains(want), "{want} missing: {s}");
    }
    // Keep the controls in the head and the reply below the scrolling thread.
    assert_eq!(sheet["p"]["side"], "right");
    assert_eq!(keyed(&sheet, "thread")["k"], "scroll");
    assert_eq!(keyed(&sheet, "foot")["p"]["placeholder"], "Reply to @bob");
    let wire = tern_sdk::reconcile::Doc::from_view(app.view()).unwrap();
    let overlay = &wire.regions()[2].as_ref().unwrap().children()[0];
    assert_eq!(overlay.props()["foot"], REPLY);
    assert!(overlay.children().iter().any(|node| node.id() == REPLY && node.kind() == "editor"));
    // Only the reply recipient's suggestion appears, without the address.
    let now = Instant::now();
    app.remember_suggestion("bob", "either way", now);
    app.remember_suggestion("alice", "wrong reply", now);
    let sheet = app.view().regions()[2].unwrap().child_nodes()[0].to_json();
    assert_eq!(keyed(&sheet, "foot")["p"]["placeholder"], "⇥ Tab  either way");
    app.ghosts.clear();
    // Back returns to the list.
    app.read(None);
    assert!(app.view().regions()[2].unwrap().to_json().to_string().contains(r#""label":[{"t":"@bob · question","s":"muted"}]"#));
    app.goto(newest);
    assert!(app.panel.is_none());
    // with nothing unread the seg stays, quiet: the inbox is always a click away
    app.next_mention();
    assert_eq!(app.sel, Some(0));
    let view = app.view();
    assert!(!view.regions()[0].unwrap().to_json().to_string().contains("for you"));
    let bar = app.composer_bar(true, Vec::new(), None, None).to_json();
    let seg = &bar["c"][0]["c"][0];
    assert_eq!((&seg["p"]["text"], seg["p"].get("tone")), (&serde_json::json!("messages"), None));
    assert_eq!(seg["p"]["icon"], "inbox");
    // the reply under a post read whole takes the keys; sent, it names
    // the post and quotes it without waking anyone
    // a draft in the composer waits aside, not sent as the reply, and
    // the composer does not show the reply too
    app.panel = Some((Panel::Inbox, 0));
    app.input.set("half a draft".into());
    app.read(Some(newest));
    let (tx, rx) = std::sync::mpsc::channel();
    app.hub.set_listener(tx);
    for c in "yes, @carol".chars() {
        app.key(KeyEvent::from(KeyCode::Char(c)));
    }
    let dock = app.view().regions()[1].unwrap().to_json().to_string();
    assert!(!dock.contains("yes, @carol") && !dock.contains("half a draft"), "{dock}");
    // nor whom it goes to: the reply goes to the post's writer
    assert!(!dock.contains(r#""key":"to""#), "{dock}");
    app.key(KeyEvent::from(KeyCode::Enter));
    let sent: Vec<String> = rx.try_iter().map(|p| p.body).collect();
    assert_eq!(sent, ["@bob re #3 (\"and this?\"): yes, @carol"]);
    // sent, the conversation stays open: the reply joins it, and so
    // does bob's answer to that, read as it comes; the draft still aside
    assert!(app.reading == Some(newest) && app.input.is_empty());
    app.posted(crate::runtime::hub::Posted { author: "robin".into(), kind: "say".into(), ..post(4, "bob", &sent[0]) });
    app.posted(post(5, "robin", "@robin re #4 carol agrees"));
    assert_eq!(app.thread(newest), [newest, newest + 1, newest + 2]);
    assert!(!app.unread.contains(&(newest + 2)));
    let s = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
    for want in ["@robin and this?", r#""author":"you","side":"end""#, r#""text":"yes, @carol""#, "carol agrees"] {
        assert!(s.contains(want), "{want} missing: {s}");
    }
    // the reply without its head: the conversation says what it answers
    assert!(!s.contains("re #3 (") && s.contains(r#""text":"carol agrees""#), "{s}");
    // the next reply answers bob's newest
    assert_eq!(app.replying().map(|e| e.post), Some(5));
    // the list: a row a conversation, its newest post and how many
    app.read(None);
    assert_eq!(app.input.text(), "half a draft");
    let s = app.view().regions()[2].unwrap().to_json().to_string();
    assert!(s.contains("@bob · question · 3 messages") && s.contains("carol agrees") && !s.contains("and this?"), "{s}");
    // "re #N" and re://N name what a post answers, as a word of its own
    assert_eq!([text::answers("ok, re #12 and re #3"), text::answers("x (re://7)"), text::answers("more #5")], [Some(12), Some(7), None]);
    // a reply's head, of one name, goes in a conversation; the quote's
    // end is the last `"): ` within its reach, a reply's own stays
    let long = format!("@bob re #3 (\"{}…\"): {}f(\"x\"): ok", "q".repeat(60), "w".repeat(10));
    let heads =
        ["@robin re #4547: yes", "@bob re #3 (\"a \"): b\"): yes", "@robin re #4 yes", "@robin @bob re #4: yes", "@robin yes", "@robin re #x: yes", &long];
    let want = ["yes", "yes", "yes", "@robin @bob re #4: yes", "@robin yes", "@robin re #x: yes", &format!("{}f(\"x\"): ok", "w".repeat(10))];
    assert_eq!(heads.map(text::unheaded), want);
    // a post left unanswered gives the draft back too
    app.read(Some(newest));
    app.key(KeyEvent::from(KeyCode::Char('x')));
    // Esc in it goes back to the list, as Back does
    assert_eq!(app.tern_key(KeyEvent::from(KeyCode::Esc)).caret, Some(EDITOR));
    assert!(app.reading.is_none() && app.panel == Some((Panel::Inbox, 0)));
    assert_eq!(app.input.text(), "half a draft");
    // Esc on the list closes it
    app.tern_key(KeyEvent::from(KeyCode::Esc));
    assert!(app.panel.is_none());
}

fn question_for_me(app: &mut App, id: i64, body: &str) -> usize {
    app.posted(crate::runtime::hub::Posted {
        id,
        author: "bob".into(),
        kind: "question".into(),
        body: format!("@robin {body}"),
        mentions: vec!["robin".into()],
        about: Default::default(),
    });
    app.entries.len() - 1
}

/// The toast of a message has Open (#22802): its click opens My messages
/// on that message's conversation, found by its serial, so a newer
/// message or a cut of the stream after the frame opens no other one.
#[test]
fn a_messages_toast_opens_its_own_conversation() {
    use serde_json::json;
    use tern_sdk::reconcile::Doc;

    for case in ["newer", "cut", "replaced"] {
        let mut app = app();
        app.input.set("half a draft".into());
        let first = question_for_me(&mut app, 1, "which way?");
        let serial = app.entries[first].serial;
        let view = app.view();
        let doc = Doc::from_view(view.clone()).unwrap();
        let toast = doc.regions()[1].as_ref().unwrap().children().iter().find(|n| n.kind() == "toast").unwrap();
        assert_eq!(toast.id(), format!("dock.toast{serial}"));
        assert_eq!((&toast.props()["action"], &toast.props()["label"]), (&json!("open"), &json!("Open")));
        let click = format!("\x1b_tsp;e;{}\x1b\\", json!({"ev":"action","sf":"s1","id":toast.id(),"act":"open"})).into_bytes();
        let mut session = Session::with_terminal(Fake(Default::default(), vec![click]), Options::new().app("collab").record(None)).unwrap().unwrap();
        let sf = session.open(SurfaceOptions::inline()).unwrap();
        session.render(sf, view).unwrap();
        // after the frame: a newer message, the stream cut past the first,
        // or a newer message's toast drawn in its place
        let newer = question_for_me(&mut app, 2, "and now?");
        match case {
            "cut" => app.drop_oldest(first + 1),
            "replaced" => {
                session.render(sf, app.view()).unwrap();
                let Some(Input::Event(event)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("a route for a gone toast") };
                let mut visible = true;
                app.terminal_event(event, session.surface_id(sf), &mut visible);
                assert!(app.surface.discarded_entry_actions.contains(&("open", serial)));
                assert!(app.panel.is_none() && app.reading.is_none());
                continue;
            }
            _ => {}
        }
        let Some(Input::Msg(msg, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("no route for Open") };
        app.on_msg(msg);
        if case == "cut" {
            assert!(app.panel.is_none() && app.reading.is_none());
            assert_eq!(app.input.text(), "half a draft");
            continue;
        }
        assert!(app.panel == Some((Panel::Inbox, 0)) && app.reading == Some(first));
        // it is read; the newer one is not; the draft waits aside
        assert_eq!(app.unread, [newer]);
        assert!(app.input.is_empty());
        app.on_msg(Msg::Read(None));
        assert_eq!(app.input.text(), "half a draft");
    }
}

/// Open is drawn only where it can open: not over a reply or a review
/// note half written, which it would send elsewhere or lose (#22821).
#[test]
fn open_is_not_offered_over_a_reply_or_a_note_half_written() {
    let mut app = app();
    let first = question_for_me(&mut app, 1, "which way?");
    app.on_msg(Msg::Inbox);
    app.read(Some(first));
    app.input.set("half a reply".into());
    let second = question_for_me(&mut app, 2, "and now?");
    let toast = |app: &App| app.view().regions()[1].unwrap().child_nodes().iter().find(|n| n.kind() == "toast").map(|n| n.props().clone()).unwrap();
    assert!(toast(&app).get("action").is_none());
    app.on_msg(Msg::Entry(app.entries[second].serial, EntryAction::Open));
    assert_eq!((app.reading, app.input.text()), (Some(first), "half a reply"));
    assert_eq!(app.unread, [second]);
    // an empty reply: Open goes to the other conversation, the draft kept aside
    app.input.set(String::new());
    assert_eq!(toast(&app)["action"], "open");
    app.on_msg(Msg::Entry(app.entries[second].serial, EntryAction::Open));
    assert_eq!(app.reading, Some(second));
    assert!(app.unread.is_empty());
    // a note half written in the Plan or Diff panel
    let mut app = self::app();
    app.input.set("the draft".into());
    let third = question_for_me(&mut app, 3, "a third?");
    app.noting = Some((7, app.input.take()));
    app.panel = Some((Panel::Diff, 0));
    app.input.set("half a note".into());
    assert!(toast(&app).get("action").is_none());
    app.on_msg(Msg::Entry(app.entries[third].serial, EntryAction::Open));
    assert!(app.panel == Some((Panel::Diff, 0)) && app.input.text() == "half a note");
    // an empty note: Open takes it down, the draft it held set aside
    app.input.set(String::new());
    app.on_msg(Msg::Entry(app.entries[third].serial, EntryAction::Open));
    assert!(app.panel == Some((Panel::Inbox, 0)) && app.reading == Some(third) && app.noting.is_none());
    app.on_msg(Msg::Read(None));
    assert_eq!(app.input.text(), "the draft");

    // An empty plan note can hide a conversation draft. Do not take it to
    // another thread, or lose it while opening that thread.
    app.read(Some(third));
    app.input.set("reply to the third".into());
    let fourth = question_for_me(&mut app, 4, "a fourth?");
    let fourth_serial = app.entries[fourth].serial;
    app.on_msg(Msg::Plan(third));
    app.on_msg(Msg::PlanLine(0));
    assert!(app.input.is_empty() && toast(&app).get("action").is_none());
    app.on_msg(Msg::Entry(fourth_serial, EntryAction::Open));
    app.on_msg(Msg::ClosePanel);
    assert_eq!((app.reading, app.input.text()), (Some(third), "reply to the third"));
    // The task verdict uses the group composer. Clearing its prefix does
    // not close the verdict or permit the toast to replace the editor.
    app.on_msg(Msg::Review(42, "ok".into()));
    app.input.clear();
    assert!(toast(&app).get("action").is_none());
    app.on_msg(Msg::Entry(fourth_serial, EntryAction::Open));
    app.key(KeyEvent::from(KeyCode::Esc));
    assert_eq!((app.reading, app.input.text()), (Some(third), "reply to the third"));
    app.input.clear();
    app.on_msg(Msg::Plan(third));
    app.on_msg(Msg::PlanLine(0));
    assert_eq!(toast(&app)["action"], "open");
    app.on_msg(Msg::Entry(fourth_serial, EntryAction::Open));
    assert_eq!(app.reading, Some(fourth));
    app.on_msg(Msg::Read(None));
    assert_eq!(app.input.text(), "the draft");
}

fn tern_shows(app: &mut App, shown: bool, visible: &mut bool) {
    let event = serde_json::json!({"ev":"visible","sf":"s1","visible":shown});
    app.terminal_event(tern_sdk::Event::decode(event.as_object().unwrap().clone()), "s1", visible);
}

/// A message that came while Tern hid the pane opens in the first frame
/// after Tern shows it again, the newest of them; the others stay unread
/// (#22802). Not one that came while shown, not twice, and not over a
/// draft, a panel or an ask.
#[test]
fn a_message_while_hidden_opens_when_the_pane_shows_again() {
    let mut app = app();
    let mut visible = true;
    let before = question_for_me(&mut app, 1, "while shown");
    tern_shows(&mut app, false, &mut visible);
    tern_shows(&mut app, true, &mut visible);
    app.open_returned(None);
    assert!(app.panel.is_none() && app.reading.is_none());
    tern_shows(&mut app, false, &mut visible);
    let older = question_for_me(&mut app, 2, "while hidden");
    let newest = question_for_me(&mut app, 3, "the newest");
    tern_shows(&mut app, true, &mut visible);
    // read only in the frame that draws it
    assert!(app.reading.is_none() && app.unread.contains(&newest));
    app.open_returned(None);
    assert!(app.panel == Some((Panel::Inbox, 0)) && app.reading == Some(newest));
    assert_eq!(app.unread, [before, older]);
    // back to the list and closed: hidden and shown again, nothing new opens
    app.on_msg(Msg::Read(None));
    app.on_msg(Msg::Inbox);
    tern_shows(&mut app, false, &mut visible);
    tern_shows(&mut app, true, &mut visible);
    app.open_returned(None);
    assert!(app.panel.is_none() && app.reading.is_none());

    for left in ["draft", "panel", "ask", "closing"] {
        let mut app = self::app();
        let mut visible = true;
        tern_shows(&mut app, false, &mut visible);
        let message = question_for_me(&mut app, 4, "while hidden");
        match left {
            "draft" => app.input.set("half a draft".into()),
            "panel" => app.panel = Some((Panel::Keys, 0)),
            "ask" => drop(decision_ask(&mut app, "ask")),
            _ => app.ask_to_close(),
        }
        assert!(app.hidden_question(Some(message)).is_none(), "{left}");
        tern_shows(&mut app, true, &mut visible);
        app.open_returned(None);
        assert!(app.reading.is_none() && app.unread.contains(&message), "{left}");
        assert!(app.panel.map(|(p, _)| p) != Some(Panel::Inbox), "{left}");
    }
}

/// The tab's system notice clicked: what its status told of shows, in the
/// status's order, with a draft or a panel open too; nothing is answered.
#[test]
fn a_clicked_system_notice_shows_what_the_status_told_of() {
    let returned = |app: &mut App, covered: bool| {
        let event = serde_json::json!({"ev":"returned","covered":covered});
        app.tsp_input(Input::Event(tern_sdk::Event::decode(event.as_object().unwrap().clone())), "s1", &mut true)
    };
    // a message opens over a draft, the draft set aside
    let mut app = app();
    let message = question_for_me(&mut app, 1, "the report?");
    app.input.set("half a draft".into());
    let fx = returned(&mut app, false);
    assert!(app.panel == Some((Panel::Inbox, 0)) && app.reading == Some(message) && fx.caret.is_some());
    app.on_msg(Msg::Read(None));
    assert_eq!(app.input.text(), "half a draft");

    // a turn failure before the message: its line is revealed
    let mut app = self::app();
    question_for_me(&mut app, 2, "the report?");
    let failure = app.entry("alice", Some(0), Kind::Info, "@alice's turn failed".into(), "This local fixture failed.".into());
    app.surface.unseen_failures.insert(0, (failure, "See the error in the transcript."));
    let fx = returned(&mut app, false);
    assert_eq!(fx.reveal, Some(app.entries[failure].serial));
    assert!(app.reading.is_none());

    // an ask is in the dock: a covering side sheet closes, one beside stays
    for covered in [false, true] {
        let mut app = self::app();
        let answer = decision_ask(&mut app, "ask");
        app.panel = Some((Panel::Tasks, 0));
        returned(&mut app, covered);
        assert_eq!(app.panel.is_none(), covered);
        assert!(answer.try_recv().is_err() && !app.asks.is_empty());
    }
}

/// Tern brings a waiting program to the middle of the tab the person is in
/// and takes it back once it no longer waits (#22912). A message read
/// there keeps collab's wait, with the same text, while its conversation
/// shows: typing, scrolling or a click keep it; a reply, Back, ×, Esc,
/// Another panel or the pane hidden ends it.
#[test]
fn a_message_read_in_tern_waits_until_it_is_answered_or_left() {
    let status = |app: &mut App, msg: &mut crate::app::startup::StatusMsg| {
        let mut out = String::new();
        app.program_status(&mut out, msg);
        out
    };
    let opened = |tern: bool| {
        let mut app = app();
        app.tern = tern;
        let mut msg = crate::app::startup::StatusMsg::default();
        let i = question_for_me(&mut app, 1, "which lexer?");
        let waiting = status(&mut app, &mut msg);
        assert!(waiting.starts_with("\x1b]7501;state=blocked:kind=question:"), "{waiting:?}");
        app.open_message(i);
        // read as before: off the list and the count
        assert!(app.unread.is_empty() && app.inbox().iter().all(|row| !row.3));
        (app, msg, waiting, i)
    };
    let (mut app, mut msg, waiting, _) = opened(true);
    assert_eq!(status(&mut app, &mut msg), waiting);
    for c in "half a reply".chars() {
        app.key(KeyEvent::from(KeyCode::Char(c)));
    }
    app.panel = Some((Panel::Inbox, 3));
    app.on_msg(Msg::Focus);
    assert_eq!(status(&mut app, &mut msg), waiting);
    // an ask outranks it for a while; answered, the wait comes back
    let ask = app.entry("bob", Some(1), Kind::Ask(AskState::Pending), "Bash cargo test".into(), String::new());
    app.asks.push_back(ask);
    assert!(status(&mut app, &mut msg).starts_with("\x1b]7501;state=blocked:kind=permission:"));
    app.asks.clear();
    assert_eq!(status(&mut app, &mut msg), waiting);
    assert_eq!(app.input.text(), "half a reply");
    // a new message comes as today, and outranks the one read
    let newer = question_for_me(&mut app, 2, "and the parser?");
    let told = status(&mut app, &mut msg);
    assert!(told.starts_with("\x1b]7501;state=blocked:kind=question:") && told != waiting && msg.text.contains("parser"), "{told:?}");
    app.read(Some(newer));
    assert_eq!(status(&mut app, &mut msg), told);
    // the reply sent: Tern may take the window back
    app.key(KeyEvent::from(KeyCode::Enter));
    assert!(app.reading.is_some());
    assert!(status(&mut app, &mut msg).starts_with("\x1b]7501;state=idle:"));

    let mut visible = true;
    for leave in ["back", "close", "esc", "stream", "panel", "hidden"] {
        let (mut app, mut msg, waiting, i) = opened(true);
        assert_eq!(status(&mut app, &mut msg), waiting, "{leave}");
        match leave {
            "back" => drop(app.on_msg(Msg::Read(None))),
            "close" => drop(app.on_msg(Msg::Inbox)),
            "esc" => drop(app.tern_key(KeyEvent::from(KeyCode::Esc))),
            "stream" => app.goto(i),
            "panel" => drop(app.on_msg(Msg::Keys)),
            _ => tern_shows(&mut app, false, &mut visible),
        }
        let out = status(&mut app, &mut msg);
        assert!(out.starts_with("\x1b]7501;state=idle:"), "{leave}: {out:?}");
        // and opened again, read: no wait comes back
        app.panel = Some((Panel::Inbox, 0));
        app.read(Some(i));
        assert!(status(&mut app, &mut msg).starts_with("\x1b]7501;state=idle:"), "{leave}");
        visible = true;
    }

    // the terminal front end: read is no longer waited for
    let (mut app, mut msg, _, _) = opened(false);
    assert!(status(&mut app, &mut msg).starts_with("\x1b]7501;state=idle:"));

    // a plan for the person (#22919): it waits while open, as before;
    // its verdict is the answer and lets the window go, unless another
    // message still waits
    for other in [false, true] {
        let mut app = self::app();
        app.tern = true;
        let mut msg = crate::app::startup::StatusMsg::default();
        let plan = app.entry("bob", None, Kind::Post { to_me: true }, "[plan] 1. the lexer".into(), "1. the lexer".into());
        app.entries[plan].post = 7;
        app.review.formal_plans.insert(7, true);
        app.unread.push(plan);
        assert!(status(&mut app, &mut msg).starts_with("\x1b]7501;state=blocked:kind=permission:"));
        app.open_message(plan);
        assert!(app.unread.is_empty());
        assert!(status(&mut app, &mut msg).starts_with("\x1b]7501;state=blocked:kind=permission:"));
        let waits = other.then(|| question_for_me(&mut app, 2, "and the parser?"));
        // Approve answers from the Plan panel over the conversation, then
        // My messages shows it again
        app.open_plan(plan);
        app.read_plan_verdict(7);
        app.panel = Some((Panel::Inbox, 0));
        assert_eq!(app.reading, Some(plan));
        let out = status(&mut app, &mut msg);
        let want = if waits.is_some() { "\x1b]7501;state=blocked:kind=question:" } else { "\x1b]7501;state=idle:" };
        assert!(out.starts_with(want), "{other}: {out:?}");
    }
}

/// Shared input for the three Tern style scenes and their frame measurements.
#[test]
#[ignore = "run in a Tern pane, or measure on a quiet core"]
fn native_styles_scene_cost() {
    use std::sync::atomic::Ordering::Relaxed;

    let names = ["ann", "bob", "claude", "clara", "release-reviewer"];
    let mut app = App::offline(&names);
    app.tern = true;
    match std::env::var("COLLAB_SCENE").as_deref() {
        Ok("activity") => {
            for slot in 0..9 {
                for (member, who) in names.into_iter().enumerate() {
                    for _ in 0..(slot + member) % 4 {
                        let n = app.entry(who, Some(member), Kind::Tool(ToolState::Ok), "Bash: check the fixture".into(), String::new());
                        app.entries[n].at = format!("{:02}:{:02}", 14 + slot / 6, slot % 6 * 10);
                    }
                }
            }
            app.open_spend();
        }
        Ok("addressed") => {
            app.entry("robin", None, Kind::Mine, "Review the example".into(), String::new());
            for (to_me, unread, text) in [
                (true, false, "@robin, the first check passed.\nThe new fixture covers the previous failure."),
                (false, false, "@ann, can you run the same check?"),
                (true, true, "@robin, the second check passed too."),
            ] {
                let n = app.entry("bob", Some(1), Kind::Post { to_me }, format!("[finding] {text}"), String::new());
                if unread {
                    app.unread.push(n);
                }
            }
        }
        _ => app.info("collab for /r. Members: @ann, @bob, @release-reviewer.".into()),
    }
    if let Ok(loops) = std::env::var("COLLAB_BENCH_LOOPS") {
        app.surface.logo = Some("a".repeat(64));
        let frame = || drop(std::hint::black_box(app.view()));
        frame();
        let (a, b) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
        let start = Instant::now();
        for _ in 0..loops.parse::<usize>().unwrap() {
            frame();
        }
        let elapsed = start.elapsed().as_nanos();
        println!("COLLAB_BENCH {} {} {elapsed}", crate::ALLOCS.load(Relaxed) - a, crate::ALLOC_BYTES.load(Relaxed) - b);
    } else {
        let session = connect().expect("run in a Tern pane");
        let (_tx, rx) = mpsc::channel();
        app.run_tsp(session, rx, &mut None, &mut false, None).unwrap();
    }
}

#[test]
fn tern_composer_sends_to_the_group_with_the_inbox_list_open() {
    for stale_frame in [true, false] {
        let mut app = app();
        app.tern = true;
        app.posted(crate::runtime::hub::Posted {
            id: 1,
            author: "alice".into(),
            kind: "finding".into(),
            body: "Reading the example".into(),
            mentions: vec![app.opts.human.clone()],
            about: Default::default(),
        });
        assert!(!app.inbox().is_empty());
        let (tx, rx) = mpsc::channel();
        app.hub.set_listener(tx);
        if !stale_frame {
            app.on_msg(Msg::Inbox);
        }
        let event = serde_json::json!({"ev":"send", "sf":"s1", "id":EDITOR, "text":"A message for the group"});
        let fake = Fake(Default::default(), vec![format!("\x1b_tsp;e;{event}\x1b\\").into_bytes()]);
        let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
        let sf = session.open(SurfaceOptions::inline()).unwrap();
        session.render(sf, app.view()).unwrap();
        if stale_frame {
            app.on_msg(Msg::Inbox);
        }

        let Some(Input::Msg(msg, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("no composer submit") };
        app.on_msg(msg);

        assert_eq!(rx.try_iter().map(|p| p.body).collect::<Vec<_>>(), ["A message for the group"], "stale frame: {stale_frame}");
        assert!(app.panel == Some((Panel::Inbox, 0)) && app.reading.is_none());
        assert!(app.input.is_empty() && app.surface.draft.is_none());
    }
}

#[test]
fn tern_composer_submit_does_not_act_on_a_panel() {
    for (name, panel) in
        [("tasks", Panel::Tasks), ("members", Panel::Members), ("diff", Panel::Diff), ("plan", Panel::Plan), ("branch", Panel::Branch), ("spend", Panel::Spend)]
    {
        let mut app = app();
        app.tern = true;
        app.panel = Some((panel, 2));
        if matches!(panel, Panel::Diff | Panel::Plan | Panel::Branch) {
            app.noting = Some((3, "Saved group draft".into()));
            app.input.set("Unsent review note".into());
        }
        let (tx, rx) = mpsc::channel();
        app.hub.set_listener(tx);

        app.on_msg(Msg::ComposerSend("Group message".into(), None));

        assert_eq!(rx.try_iter().map(|p| p.body).collect::<Vec<_>>(), ["Group message"], "{name}");
        assert!(app.panel == Some((panel, 2)), "{name}");
        if matches!(panel, Panel::Diff | Panel::Plan | Panel::Branch) {
            assert_eq!(app.noting, Some((3, "Saved group draft".into())), "{name}");
            assert_eq!(app.input.text(), "Unsent review note", "{name}");
        } else {
            assert!(app.input.is_empty(), "{name}");
        }
    }

    let mut app = app();
    app.tern = true;
    app.panel = Some((Panel::Tasks, 0));
    app.input.set("From the Send button".into());
    let (tx, rx) = mpsc::channel();
    app.hub.set_listener(tx);
    app.on_msg(Msg::Submit(None));
    assert_eq!(rx.try_recv().unwrap().body, "From the Send button");
    assert!(app.panel == Some((Panel::Tasks, 0)));
}

#[test]
fn tern_composer_sends_to_the_group_with_an_inbox_failure_open() {
    for button in [true, false] {
        let mut app = app();
        app.tern = true;
        app.entry("alice", Some(0), Kind::Error, "A failed turn".into(), String::new());
        let failure = app.entries.len() - 1;
        app.input.set("Saved group draft".into());
        app.on_msg(Msg::Inbox);
        app.on_msg(Msg::Read(Some(failure)));
        let (tx, rx) = mpsc::channel();
        app.hub.set_listener(tx);
        app.input.set("Group message".into());

        app.on_msg(if button { Msg::Submit(None) } else { Msg::ComposerSend("Group message".into(), None) });

        assert_eq!(rx.try_iter().map(|p| p.body).collect::<Vec<_>>(), ["Group message"], "button: {button}");
        assert!(app.input.is_empty(), "button: {button}");
        assert_eq!(app.reading, Some(failure));
        app.on_msg(Msg::Read(None));
        assert_eq!(app.input.text(), "Saved group draft");
    }
}

#[test]
fn tern_send_without_an_editor_id_keeps_the_draft() {
    let mut app = app();
    app.tern = true;
    app.on_msg(Msg::Inbox);
    app.input.set("Keep the group draft".into());
    let event = concat!("\x1b_tsp;e;", r#"{"ev":"send","sf":"s1","text":"Keep the group draft"}"#, "\x1b\\");
    let fake = Fake(Default::default(), vec![event.as_bytes().to_vec()]);
    let mut session = Session::<Msg>::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    session.render(sf, app.view()).unwrap();
    assert!(!matches!(session.next(Some(Duration::from_millis(20))).unwrap(), Some(Input::Msg(..) | Input::Key(_))));
    assert_eq!(app.input.text(), "Keep the group draft");
    assert!(app.panel == Some((Panel::Inbox, 0)) && app.reading.is_none());
}

#[test]
fn tern_group_and_reply_editors_keep_their_own_targets() {
    let mut app = app();
    app.tern = true;
    app.posted(crate::runtime::hub::Posted {
        id: 1,
        author: "alice".into(),
        kind: "finding".into(),
        body: "Needs a reply".into(),
        mentions: vec![app.opts.human.clone()],
        about: Default::default(),
    });
    app.input.set("Group draft".into());
    app.on_msg(Msg::Inbox);
    app.tern_key(KeyEvent::from(KeyCode::Enter));
    assert!(app.reading.is_some());
    app.input.set("Unsent reply draft".into());
    let (tx, rx) = mpsc::channel();
    app.hub.set_listener(tx);

    let events: Vec<_> = [(EDITOR, "Group message"), (REPLY, "Thread reply")]
        .into_iter()
        .map(|(id, text)| {
            let event = serde_json::json!({"ev":"send", "sf":"s1", "id":id, "text":text});
            format!("\x1b_tsp;e;{event}\x1b\\").into_bytes()
        })
        .collect();
    let fake = Fake(Default::default(), events);
    let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    session.render(sf, app.view()).unwrap();
    let Some(Input::Msg(msg, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("no composer submit") };
    app.on_msg(msg);
    assert_eq!(rx.try_recv().unwrap().body, "Group message");
    assert_eq!(app.input.text(), "Unsent reply draft");
    assert!(app.reading.is_some());
    let Some(Input::Msg(msg, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("no reply submit") };
    app.on_msg(msg);
    assert_eq!(rx.try_recv().unwrap().body, "@alice re #1 (\"Needs a reply\"): Thread reply");
    assert!(rx.try_recv().is_err());
    app.on_msg(Msg::Read(None));
    assert_eq!(app.input.text(), "Group draft");
}

#[test]
fn tern_inbox_is_md_without_a_width_button_and_keeps_the_thread_and_drafts() {
    assert!(super::transcript::phone(55));
    assert!(!super::transcript::phone(56));
    let mut app = app();
    app.tern = true;
    let table = "| Module | Provider |\n| --- | --- |\n| Terminal | Tern |";
    for (id, body) in [(1, "Short".into()), (2, format!("@bob re #1: {table}"))] {
        app.posted(crate::runtime::hub::Posted {
            id,
            author: "bob".into(),
            kind: "answer".into(),
            body,
            mentions: vec![app.opts.human.clone()],
            about: Default::default(),
        });
    }
    app.input.set("Group draft".into());
    app.surface.cols = 150;
    app.on_msg(Msg::Inbox);
    let inbox = |app: &App| app.view().regions()[2].unwrap().child_nodes()[0].to_json();
    assert_eq!(inbox(&app)["p"]["size"], "md");
    assert_eq!(inbox(&app)["p"]["head"], "My messages");
    assert!(inbox(&app)["p"]["modal"].is_null());
    // the head keeps Close and no width button, at every width
    for cols in [47, 56, 95, 150] {
        app.surface.cols = cols;
        let panel = inbox(&app);
        assert_eq!(panel["p"]["size"], "md", "at {cols} columns");
        let end = keyed(&panel, "end");
        assert_eq!(keyed(end, "x")["p"]["key"], "x", "at {cols} columns");
        assert!(keyed(end, "width").is_null(), "at {cols} columns");
    }
    app.on_msg(Msg::ClosePanel);
    app.on_msg(Msg::Inbox);
    assert_eq!(inbox(&app)["p"]["size"], "md");
    app.tern_key(KeyEvent::from(KeyCode::Enter));
    assert!(app.reading.is_some());
    let thread = inbox(&app);
    assert_eq!(thread["p"]["head"], "@bob");
    let stream = keyed(&thread, "thread");
    assert_eq!(stream["p"]["gap"], "sm");
    let posts = &stream["c"];
    // in the md panel each member post takes the line, not a bubble's ~78%
    assert_eq!((&posts[0]["p"]["variant"], &posts[1]["p"]["variant"]), (&"auto".into(), &"auto".into()));
    assert_eq!(posts[1]["p"]["actions"][0]["act"], "copy");
    assert_eq!(keyed(&posts[1], "t")["p"]["text"], table);
    assert!(keyed(keyed(&thread, "end"), "width").is_null());
    app.tern_key(KeyEvent::from(KeyCode::Esc));
    assert!(app.reading.is_none() && app.panel.is_some());
    assert_eq!(app.input.text(), "Group draft");
}

#[test]
fn image_pastes_keep_their_paths_through_the_inbox_and_recall() {
    let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let mut app = app();
    app.tern = true;
    app.agents[0].status = Status::Working;
    let (tx, rx) = std::sync::mpsc::channel();
    app.hub.set_listener(tx);
    let mut full = Vec::new();
    for dir in &dirs {
        let image = dir.path().join("screen.png");
        std::fs::write(&image, b"png").unwrap();
        app.handle(Ev::Paste(image.display().to_string()));
        full.push(format!("[image: {} (open it with Read)]", image.display()));
    }
    let full = full.join("");
    app.surface.cols = 150;
    app.on_msg(Msg::Inbox);
    app.on_msg(Msg::ClosePanel);
    let draft = app.input.text().to_owned();
    assert_eq!(app.prepare_input(&draft), full);
    app.on_msg(Msg::ComposerSend(draft, None));
    let post = rx.try_recv().unwrap();
    assert_eq!(post.body, full);
    let id = post.id;
    app.posted(post);
    app.unsend(id);
    assert_eq!(app.input.text(), full);
    app.input.clear();
    assert!(app.recall(&KeyEvent::from(KeyCode::Up)));
    assert_eq!(app.input.text(), full);
}

#[test]
fn tern_inbox_keeps_the_caret_on_its_reply() {
    use tern_sdk::{reconcile::Doc, wire::Op};
    let mut app = app();
    app.tern = true;
    let post = |id, body: &str| crate::runtime::hub::Posted {
        id,
        author: "bob".into(),
        kind: "answer".into(),
        body: body.into(),
        mentions: vec!["robin".into()],
        about: Default::default(),
    };
    app.posted(post(1, "@robin which way?"));
    app.on_msg(Msg::Inbox);
    let i = app.inbox()[0].0;
    assert_eq!(app.tern_key(KeyEvent::from(KeyCode::Enter)).caret, Some(REPLY));
    assert_eq!(app.tern_key(KeyEvent::from(KeyCode::Esc)).caret, Some(EDITOR));
    assert_eq!(app.on_msg(Msg::Read(Some(i))).caret, Some(REPLY));
    assert_eq!(app.on_msg(Msg::Focus).caret, Some(REPLY));
    let dock = app.view().regions()[1].unwrap().to_json();
    let composer = keyed(&dock, "line");
    assert_eq!(keyed(composer, "ed")["p"]["readonly"], true);
    assert!(keyed(keyed(composer, "bar"), "send").is_null());
    app.remember_suggestion("bob", "either way", Instant::now());
    app.tern_key(KeyEvent::from(KeyCode::Tab));
    assert_eq!(app.input.text(), "either way");

    let before = Doc::from_view(app.view()).unwrap();
    app.posted(post(2, "@robin re #1: any news?"));
    let after = Doc::from_view(app.view()).unwrap();
    // A new post changes the thread, not the focused editor's identity.
    assert_eq!(app.replying().unwrap().post, 2);
    assert!(
        !before
            .ops(&after, "s")
            .iter()
            .any(|op| matches!(op, Op::Del { id } if id == REPLY || REPLY.strip_prefix(id).is_some_and(|rest| rest.starts_with('.'))))
    );
    assert_eq!(app.input.text(), "either way");
    assert_eq!(app.on_msg(Msg::Read(None)).caret, Some(EDITOR));
}

#[test]
fn my_messages_in_tern_opens_on_its_first_row_and_keys_walk_the_list() {
    // The first row picked, ↑↓ PgUp PgDn move, Enter opens,
    // Esc is back on the row it opened
    let mut app = app();
    app.tern = true;
    for id in 1..=12 {
        let body = format!("@robin question {id}?");
        app.posted(crate::runtime::hub::Posted {
            id,
            author: "bob".into(),
            kind: "question".into(),
            body,
            mentions: vec!["robin".into()],
            about: Default::default(),
        });
    }
    let picked = |app: &App| keyed(&app.view().regions()[2].unwrap().child_nodes()[0].to_json(), "posts")["p"]["selected"].clone();
    let row = |app: &App, n: usize| serde_json::json!(format!("layer.inbox.posts.{}", app.entries[app.inbox()[n].0].serial));
    let key = |app: &mut App, code: KeyCode| app.tern_key(KeyEvent::from(code));
    app.tern_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    assert_eq!(picked(&app), row(&app, 0));
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Up);
    assert_eq!(picked(&app), row(&app, 1));
    key(&mut app, KeyCode::PageDown);
    assert_eq!(picked(&app), row(&app, 11));
    key(&mut app, KeyCode::PageUp);
    assert_eq!(picked(&app), row(&app, 1));
    // a draft is neither sent nor lost by Enter on the list
    app.input.set("draft".into());
    key(&mut app, KeyCode::Enter);
    let opened = app.inbox()[1].0;
    assert_eq!((app.reading, app.input.text()), (Some(opened), ""));
    key(&mut app, KeyCode::Esc);
    assert!(app.reading.is_none() && app.panel == Some((Panel::Inbox, 1)));
    assert_eq!((picked(&app), app.input.text()), (row(&app, 1), "draft"));
}

#[test]
fn a_thought_head_is_its_newest_title_without_bold_marks() {
    use super::text::thought_head;
    assert_eq!(thought_head("**A**\n\nbody\n\n**B**\n\nmore"), "B");
    // kept before parts were paragraphs: the titles ran together
    assert_eq!(thought_head("**Measuring****Running tests**"), "Running tests");
    // bold inside a line is no title; no title: the first line
    assert_eq!(thought_head("  plain **x** and **y**\nnext"), "plain **x** and **y**");
    assert_eq!(thought_head("**a** and **b**"), "**a** and **b**");
    assert_eq!(thought_head("****"), "****");
    assert_eq!(thought_head(""), "");
}

#[test]
fn mixed_work_names_its_thoughts_and_tools_without_breaking_order() {
    use crate::runtime::member::AgentEvent;
    let mut app = App::offline(&["alice", "bob"]);
    let call = |id: &str, cmd: &str| AgentEvent::ToolUse { id: id.into(), name: "Bash".into(), input: serde_json::json!({ "command": cmd }) };
    let thought = "**Checking the guard**\n\nIt holds the stripe.\n\n```text\n**literal**\n```\n\n**Checking output**";
    app.agent_event(0, AgentEvent::Thinking(thought.into()));
    app.agent_event(0, call("1", "ls"));
    app.entry("collab", None, Kind::Info, "A quiet notice.".into(), String::new());
    app.agent_event(0, AgentEvent::Thinking("Now the marker.\n\nCheck its output.".into()));
    app.agent_event(1, call("3", "pwd"));
    app.agent_event(0, call("2", "git status"));
    app.agent_event(0, AgentEvent::Notice("Read this alert.".into()));
    app.agent_event(1, call("4", "ls -l"));
    let main = app.view().regions()[0].unwrap().to_json();
    let nodes = main["c"].as_array().unwrap();
    let kinds: Vec<_> = nodes.iter().map(|n| n["k"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["col", "tool", "text", "col", "tool", "tool", "message", "tool"]);
    assert_eq!(nodes[0]["p"]["chatPart"], "reply");
    let section = &nodes[0]["c"][0];
    assert_eq!(section["p"]["chatPart"], "thought");
    assert_eq!(section["p"]["role"], "omp.thinking");
    assert_eq!(section["p"]["head"], "@alice · Checking output");
    assert_eq!(section["p"]["collapsed"], true);
    assert!(section["p"].get("took").is_none());
    assert_eq!(
        section["c"][0]["p"]["text"],
        "**@alice · Checking the guard**\n\nIt holds the stripe.\n\n```text\n**literal**\n```\n\n**@alice · Checking output**"
    );
    assert_eq!(nodes[1]["p"]["target"], "ls");
    assert_eq!(nodes[1]["p"]["title"], "@alice · Bash");
    assert_eq!(nodes[2]["p"]["chatPart"], "notice");
    assert_eq!(nodes[3]["c"][0]["p"]["head"], "@alice · Now the marker.");
    assert_eq!(nodes[3]["c"][0]["c"][0]["p"]["text"], "@alice · Now the marker.\n\n@alice · Check its output.");
    assert_eq!(nodes[4]["p"]["target"], "pwd");
    assert_eq!(nodes[4]["p"]["title"], "@bob · Bash");
    assert_eq!(nodes[5]["p"]["target"], "git status");
    assert_eq!(nodes[5]["p"]["title"], "@alice · Bash");
    // A warning ends the run; the following work has only one owner, named
    // on its last step.
    assert_eq!(nodes[7]["p"]["title"], "@bob · Bash");

    // The member filter still has both calls and the last call's run badge.
    app.filter = Filter::Agent(0);
    let main = app.view().regions()[0].unwrap().to_json();
    let nodes = main["c"].as_array().unwrap();
    let tools: Vec<_> = nodes.iter().filter(|n| n["k"] == "tool").collect();
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[1]["p"]["badges"][0]["text"], "+1");
    assert_eq!(nodes[0]["c"][0]["c"][0]["p"]["text"], thought);
}

#[test]
fn a_run_of_one_owner_names_only_its_last_step() {
    use crate::runtime::member::AgentEvent;
    let call = |id: &str, cmd: &str| AgentEvent::ToolUse { id: id.into(), name: "Bash".into(), input: serde_json::json!({ "command": cmd }) };
    let done = |id: &str| AgentEvent::ToolResult { id: id.into(), is_error: false, text: "ok".into() };
    // each step's name: a thought's head, a tool's title
    let heads = |app: &App| -> Vec<String> {
        let main = app.view().regions()[0].unwrap().to_json();
        main["c"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|n| match n["k"].as_str() {
                Some("tool") => n["p"]["title"].as_str().map(str::to_owned),
                Some("col") => n["c"][0]["p"]["head"].as_str().map(str::to_owned),
                _ => None,
            })
            .collect()
    };
    let mut app = App::offline(&["alice", "bob"]);
    // a thought alone
    app.agent_event(0, AgentEvent::Thinking("Reading the lexer".into()));
    assert_eq!(heads(&app), ["@alice · Reading the lexer"]);
    // a thought, a finished call and a running one: only the last is named
    app.agent_event(0, call("1", "ls"));
    app.agent_event(0, done("1"));
    app.agent_event(0, call("2", "cargo test"));
    assert_eq!(heads(&app), ["Reading the lexer", "Bash", "@alice · Bash"]);
    // it ends: still named
    app.agent_event(0, done("2"));
    assert_eq!(heads(&app), ["Reading the lexer", "Bash", "@alice · Bash"]);
    // a reply ends the run; bob's run after it is named on its own
    app.agent_event(0, AgentEvent::Text("Done.".into()));
    app.agent_event(1, AgentEvent::Thinking("Checking the board".into()));
    app.agent_event(1, call("3", "git status"));
    assert_eq!(heads(&app), ["Reading the lexer", "Bash", "@alice · Bash", "Checking the board", "@bob · Bash"]);
    // a member's filter names none
    app.filter = Filter::Agent(1);
    assert_eq!(heads(&app), ["Checking the board", "Bash"]);
    // nor a session of one member
    let mut app = App::offline(&["alice"]);
    app.agent_event(0, AgentEvent::Thinking("Reading the lexer".into()));
    app.agent_event(0, call("1", "ls"));
    assert_eq!(heads(&app), ["Reading the lexer", "Bash"]);
}

#[test]
fn a_failed_turn_offers_retry_once() {
    use crate::{agents::Status, runtime::member::AgentEvent};
    let mut app = app();
    let failed = |app: &mut App| {
        app.agents[0].status = Status::Working;
        app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: "API Error: 529 Overloaded".into(), retry: ProviderText });
    };
    failed(&mut app);
    let ix = app.entries.iter().rposition(|e| e.topic == "failed").expect("the failed card");
    let card = app.node(ix, false, false).to_json().to_string();
    assert!(card.contains("@alice's turn failed") && card.contains("API Error: 529 Overloaded") && card.contains("\"Retry\""), "{card}");
    // Retry tells it to go on (here queued: it works again), once
    app.agents[0].status = Status::Working;
    app.retry(ix);
    app.retry(ix);
    assert_eq!(app.agents[0].queue.len(), 1);
    assert!(app.agents[0].queue[0].1.contains("Your last turn failed (API Error: 529 Overloaded)"));
    let card = app.node(ix, false, false).to_json().to_string();
    assert!(!card.contains("\"Retry\"") && card.contains("retried") && card.contains(r#""wrap":"none""#) && card.contains(r#""shrink":0"#), "{card}");
    // its turn ends: the queued Retry goes, though the member read past 0
    // (sending fails here: no process)
    app.agents[0].status = Status::Idle;
    assert!(app.agents[0].flush(7, || None).is_err() && app.agents[0].queue.is_empty());
    // a turn the person stopped is no failure
    let before = app.entries.iter().filter(|e| e.topic == "failed").count();
    app.agents[0].stopped = true;
    failed(&mut app);
    assert_eq!(app.entries.iter().filter(|e| e.topic == "failed").count(), before);
    assert!(!app.agents[0].stopped);
    // a member taken out is not retried
    failed(&mut app);
    let ix = app.entries.iter().rposition(|e| e.topic == "failed").unwrap();
    app.agents[0].removed = true;
    app.retry(ix);
    assert_eq!(app.entries[ix].topic, "failed");
}

#[test]
fn both_inbox_details_draw_one_accessible_back_action() {
    for web in [false, true] {
        for failure in [false, true] {
            let mut app = App::offline(&["bob"]);
            app.tern = true;
            app.surface.browser = web;
            let kind = if failure { Kind::Error } else { Kind::Post { to_me: true } };
            let i = app.entry("bob", Some(7), kind, "Which way?".into(), String::new());
            app.panel = Some((Panel::Inbox, 0));
            app.read(Some(i));
            let view = app.view();
            let panel = view.regions()[2].unwrap().child_nodes()[0].to_json();
            let end = keyed(&panel, "end");
            let back_key = if web { "head-start" } else { "end" };
            let start = keyed(&panel, back_key);
            let back = &keyed(start, "back")["p"];
            assert_eq!(back["text"], "");
            assert_eq!(back["icon"], "arrow-left");
            assert_eq!(back["variant"], "quiet");
            assert_eq!(back["aria"], "Back");
            assert_eq!(back["title"], "Back");
            assert!(back["keys"].is_null());
            assert_eq!(keyed(end, "x")["p"]["icon"], "x");
            assert!(!end.to_string().contains("goto-"));
            assert!(!panel.to_string().contains("Show in stream"));
            assert_eq!(panel["p"]["headStart"].as_str(), web.then_some("head-start"));
            let portrait = keyed(start, "portrait");
            if web && !failure {
                assert_eq!(portrait["p"]["attrs"]["aria-hidden"], true);
                assert_eq!(portrait["c"][0]["p"]["seed"], "bob");
                for avatar in [&portrait["c"][0], keyed(&panel["c"][0]["c"][0], "avatar")] {
                    assert_eq!(avatar["p"]["seed"], "bob");
                    assert_eq!(avatar["p"]["variant"], "pixel");
                    assert_eq!(avatar["p"]["palette"], 0);
                }
            } else {
                assert!(portrait.is_null());
                assert!(!panel.to_string().contains("\"palette\""));
            }
            if web {
                assert!(keyed(end, "back").is_null());
            }
            let event = serde_json::json!({"ev":"action","sf":"s1","id":format!("layer.inbox.{back_key}.back"),"act":"click"});
            let fake = Fake(Default::default(), vec![format!("\x1b_tsp;e;{event}\x1b\\").into_bytes()]);
            let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
            let sf = session.open(SurfaceOptions::inline()).unwrap();
            session.render(sf, view).unwrap();
            let Some(Input::Msg(msg @ Msg::Read(None), _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("no Back route") };
            app.on_msg(msg);
            let list = app.view().regions()[2].unwrap().child_nodes()[0].to_json();
            assert_eq!(list["p"]["head"], "My messages");
            assert!(list["p"]["headStart"].is_null());
            assert!(app.reading.is_none());
            app.read(Some(i));
            app.tern_key(KeyEvent::from(KeyCode::Esc));
            assert!(app.reading.is_none());
            assert!(matches!(app.panel, Some((Panel::Inbox, _))));
        }
    }
}

#[test]
fn a_pending_stream_reveal_keeps_its_target_through_a_trim() {
    for survives in [true, false] {
        let mut app = app();
        if survives {
            while app.entries.len() < crate::app::MAX_ENTRIES / 2 {
                app.info("ordinary entry".into());
            }
        }
        let i = app.entry("bob", Some(1), Kind::Post { to_me: true }, "Which way?".into(), String::new());
        let serial = app.entries[i].serial;
        while app.entries.len() < crate::app::MAX_ENTRIES {
            app.info("ordinary entry".into());
        }
        let pending = app.on_msg(Msg::Goto(i)).reveal.unwrap();
        let id = format!("main.{serial}");
        assert_eq!(app.reveal_target(pending).as_deref(), Some(id.as_str()));
        // The event loop drains incoming entries after the click and before it draws.
        app.info("newest".into());
        assert_eq!(app.reveal_target(pending), survives.then_some(id), "survives={survives}");
    }
}

#[test]
fn an_inbox_row_reads_its_drawn_entry_after_a_trim() {
    for survives in [false, true] {
        for redraw in [false, true] {
            stale_stream_action("read", survives, redraw);
        }
    }
}

#[test]
fn a_retry_button_retries_only_its_drawn_entry_after_a_trim() {
    for survives in [false, true] {
        for redraw in [false, true] {
            stale_stream_action("retry", survives, redraw);
        }
    }
}

#[test]
fn a_tool_toggle_opens_only_its_drawn_entry_after_a_trim() {
    for survives in [false, true] {
        for redraw in [false, true] {
            stale_stream_action("unfold", survives, redraw);
        }
    }
}

fn stale_stream_action(action: &str, survives: bool, redraw: bool) {
    use crate::app::MAX_ENTRIES;
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    for agent in &mut app.agents {
        agent.status = Status::Working;
    }
    let pad = |app: &mut App, n| {
        while app.entries.len() < n {
            app.info("ordinary entry".into());
            app.entries.last_mut().unwrap().hidden = true;
        }
    };
    let entry = |app: &mut App, member: usize| {
        let who = app.agents[member].name.clone();
        let kind = match action {
            "read" => Kind::Post { to_me: true },
            "retry" => Kind::Info,
            _ => Kind::Tool(ToolState::Ok),
        };
        let i = app.entry(&who, Some(member), kind, format!("entry from {who}"), format!("detail from {who}"));
        if action == "retry" {
            app.entries[i].topic = "failed".into();
        }
        i
    };
    let half = MAX_ENTRIES / 2;
    if survives {
        pad(&mut app, half);
    }
    let target = entry(&mut app, 0);
    let serial = app.entries[target].serial;
    if action == "read" {
        app.panel = Some((Panel::Inbox, 0));
        app.input.set("unsent draft".into());
    }
    let ev = match action {
        "read" => serde_json::json!({"ev":"select","sf":"s1","id":"layer.inbox.posts","item":format!("layer.inbox.posts.{serial}")}),
        "retry" => serde_json::json!({"ev":"action","sf":"s1","id":format!("main.{serial}.retry"),"act":"click"}),
        _ => serde_json::json!({"ev":"toggle","sf":"s1","id":format!("main.{serial}"),"collapsed":false}),
    };
    let fake = Fake(Default::default(), vec![format!("\x1b_tsp;e;{ev}\x1b\\").into_bytes()]);
    let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    session.render(sf, app.view()).unwrap();
    if !survives {
        pad(&mut app, half + target);
        entry(&mut app, 1);
    }
    pad(&mut app, MAX_ENTRIES);
    let last_before_trim = app.entries.last().unwrap().serial;
    // If the target is the first survivor, the new append gets its old index.
    if survives {
        entry(&mut app, 1);
    } else {
        app.info("newest".into());
    }
    assert_eq!(app.entries.last().unwrap().serial, last_before_trim + 1);
    assert_eq!(app.entries.iter().filter(|e| e.serial == serial).count(), usize::from(survives));
    assert_eq!(app.entries[target].who, "bob", "the old index must name another live entry");
    if redraw {
        session.render(sf, app.view()).unwrap();
    }
    let msg = session.next(Some(Duration::from_millis(20))).unwrap();
    let route = !redraw || survives;
    match msg {
        Some(Input::Msg(msg, _)) if route => {
            app.on_msg(msg);
        }
        Some(Input::Event(ref event)) if !route => {
            app.discarded_entry_event(event);
            app.discarded_entry_event(event);
        }
        _ => panic!("unexpected route for {ev}: redraw={redraw}, survives={survives}"),
    }
    assert_eq!(app.surface.discarded_entry_actions.len(), usize::from(!survives));
    let expected = (survives && route).then(|| target - half);
    match action {
        "read" => {
            assert_eq!(app.reading, expected, "the old row must not open Bob's conversation");
            assert_eq!(app.input.text(), if expected.is_some() { "" } else { "unsent draft" });
            assert!(matches!(app.panel, Some((Panel::Inbox, _))));
        }
        "retry" => {
            assert!(app.agents[1].queue.is_empty(), "the old button retried Bob");
            assert_eq!(app.agents[0].queue.len(), usize::from(expected.is_some()));
            assert_eq!(app.entries[target].topic, "failed");
        }
        _ => assert_eq!(app.opened, expected.into_iter().collect::<Vec<_>>(), "the old toggle opened the wrong tool"),
    }
}

#[test]
fn a_tern_stream_action_rejects_the_wrong_entry_kind_once() {
    let mut app = App::offline(&["alice"]);
    app.tern = true;
    app.agents[0].status = Status::Working;
    app.panel = Some((Panel::Inbox, 0));
    let post = app.entry("alice", Some(0), Kind::Post { to_me: true }, "post".into(), String::new());
    let serial = app.entries[post].serial;
    for _ in 0..2 {
        app.on_msg(Msg::Entry(serial, EntryAction::Retry));
        app.on_msg(Msg::Entry(serial, EntryAction::Unfold(true)));
    }
    assert!(app.opened.is_empty() && app.agents[0].queue.is_empty());
    assert_eq!(app.surface.discarded_entry_actions, [("retry", serial), ("unfold", serial)].into());
    app.on_msg(Msg::Entry(serial, EntryAction::Read));
    assert_eq!(app.reading, Some(post));
}

/// A failed turn's provider status is a badge between whose turn failed
/// and why, and Copy error copies the row as it shows, masked. A status
/// never passes to a later failure, and a number in the text is none.
#[test]
fn a_failed_turn_shows_its_status_and_copy_error_copies_the_row() {
    let mut app = App::offline(&["alice"]);
    app.tern = true;
    app.paused = true;
    let fail = |app: &mut App, status: Option<u16>, error: &str| {
        app.agents[0].works();
        app.agents[0].begin_turn();
        if let Some(s) = status {
            app.agent_event(0, AgentEvent::FailStatus(s));
        }
        app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: error.into(), retry: Never });
        app.entries.iter().rposition(|e| e.topic == "failed").unwrap()
    };
    let row = |app: &App, i: usize| app.node(i, false, false).to_json();
    let badges = |row: &Value| row["c"].as_array().unwrap().iter().filter(|c| c["k"] == "badge").map(|c| c["p"]["text"].clone()).collect::<Vec<_>>();
    let copy = |app: &mut App, i: usize| {
        let fx = app.on_msg(Msg::Entry(app.entries[i].serial, EntryAction::CopyError));
        let text = app.surface.copied.as_ref().unwrap().1.clone();
        assert_eq!(fx.copy, Some(osc52(&text)));
        text
    };
    let key = "sk-ant-api03-AbCdEf0123456789xyz";
    let first = fail(&mut app, Some(429), &format!("API Error: 429 Rate limited for {key}"));
    let r = row(&app, first);
    assert_eq!(badges(&r), ["429"], "{r}");
    assert!(!r.to_string().contains(key), "{r}");
    assert_eq!(r["p"]["wrap"], true, "the wide transcript can also appear in a narrow panel");
    let order: Vec<&str> = r["c"].as_array().unwrap().iter().map(|c| c["p"]["key"].as_str().unwrap_or_default()).collect();
    assert_eq!(order, ["icon", "who", "code", "head", "retry", "copy-error"], "{r}");
    // the badge parts who and why: no dot after it
    assert_eq!(r["c"][3]["p"]["spans"][0]["t"], "API Error: 429 Rate limited for sk-ant-…[secret]");
    let copied = copy(&mut app, first);
    assert_eq!(copied, format!("@alice's turn failed [429]: {}", app.entries[first].detail));
    assert_eq!(copied, "@alice's turn failed [429]: API Error: 429 Rate limited for sk-ant-…[secret]");

    // a later failure with no status: no badge, whatever its text says
    let second = fail(&mut app, None, "API Error: 529 Overloaded");
    assert!(badges(&row(&app, second)).is_empty());
    assert_eq!(copy(&mut app, second), "@alice's turn failed: API Error: 529 Overloaded");
    // the first is retried now: its badge and Copy error stay
    assert_eq!(app.entries[first].topic, "retried");
    let r = row(&app, first);
    assert_eq!(badges(&r), ["429"]);
    assert!(r.to_string().contains(r#""t":"retried""#) && r.to_string().contains("Copy error"), "{r}");
    assert!(copy(&mut app, first).starts_with("@alice's turn failed [429]: "));

    // a phone: why takes the whole width under the badge, the buttons a
    // line of their own; a row with no badge keeps why beside who
    app.surface.cols = 48;
    let keys = |v: &Value| v["c"].as_array().unwrap().iter().map(|c| c["p"]["key"].as_str().unwrap_or_default().to_owned()).collect::<Vec<_>>();
    let owned = |k: &[&str]| k.iter().map(|k| k.to_string()).collect::<Vec<_>>();
    let r = row(&app, first);
    assert_eq!((r["k"].as_str(), keys(&r)), (Some("col"), owned(&["line", "head", "acts"])), "{r}");
    assert_eq!((keys(&r["c"][0]), keys(&r["c"][2])), (owned(&["icon", "who", "code"]), owned(&["retried", "copy-error"])));
    let r = row(&app, second);
    assert_eq!(keys(&r), owned(&["line", "acts"]), "{r}");
    assert_eq!((keys(&r["c"][0]), keys(&r["c"][1])), (owned(&["icon", "head"]), owned(&["retry", "copy-error"])));
    app.surface.cols = 0;

    // a status the process's end took does not reach the next turn's failure
    app.agent_event(0, AgentEvent::FailStatus(503));
    app.agent_event(0, AgentEvent::Exited);
    assert_eq!(app.agents[0].fail_status, None);
    // nor one left over with no end when a new turn begins
    app.agent_event(0, AgentEvent::FailStatus(503));
    app.agents[0].since = None;
    let later = fail(&mut app, None, "connection reset");
    assert!(badges(&row(&app, later)).is_empty());
    // a turn under way keeps the status its request just gave
    app.agents[0].begin_turn();
    app.agent_event(0, AgentEvent::FailStatus(503));
    app.agents[0].begin_turn();
    assert_eq!(app.agents[0].fail_status, Some(503));

    // a side answer's failure says so
    let side = app.entry("alice", Some(0), Kind::Info, "What changed?".into(), "usage limit".into());
    app.entries[side].topic = "btw failed".into();
    assert!(badges(&row(&app, side)).is_empty());
    assert_eq!(copy(&mut app, side), "@alice's side answer failed: usage limit");
}

#[test]
fn a_retry_for_a_live_but_undrawn_entry_is_discarded_once() {
    let mut app = App::offline(&["alice"]);
    app.tern = true;
    app.agents[0].status = Status::Working;
    let i = app.entry("alice", Some(0), Kind::Info, "failed".into(), "example error".into());
    app.entries[i].topic = "failed".into();
    let serial = app.entries[i].serial;
    let event = serde_json::json!({"ev":"action","sf":"s1","id":format!("main.{serial}.retry"),"act":"click"});
    let wire = format!("\x1b_tsp;e;{event}\x1b\\").into_bytes();
    let fake = Fake(Default::default(), vec![wire.clone(), wire]);
    let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    session.render(sf, app.view()).unwrap();
    app.entries[i].hidden = true;
    session.render(sf, app.view()).unwrap();
    for _ in 0..2 {
        let Some(Input::Event(event)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("the hidden Retry still has a route") };
        app.discarded_entry_event(&event);
    }
    assert!(app.agents[0].queue.is_empty());
    assert_eq!(app.entries[i].topic, "failed");
    assert_eq!(app.surface.discarded_entry_actions, [("retry", serial)].into());
}

#[test]
fn an_open_tool_keeps_its_identity_and_detail_across_tern_frames() {
    use tern_sdk::{reconcile::Doc, wire::Op};

    let mut app = App::offline(&["alice"]);
    app.tern = true;
    let i = app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Bash ls".into(), "{}\n\n── result ──\nnotes.md".into());
    let serial = app.entries[i].serial;
    for _ in 0..=super::cards::WITH_OUTPUT {
        app.info("another entry".into());
        app.entries.last_mut().unwrap().hidden = true;
    }
    assert!(!app.carries(i));
    app.on_msg(Msg::Entry(serial, EntryAction::Unfold(true)));
    let before = Doc::from_view(app.view()).unwrap();
    app.info("another entry".into());
    let after = Doc::from_view(app.view()).unwrap();
    let id = format!("main.{serial}");
    assert!(app.carries(i));
    assert!(app.node(i, false, false).to_json().to_string().contains("notes.md"));
    assert!(after.regions()[0].as_ref().unwrap().children().iter().any(|node| node.id() == id));
    assert!(!before.ops(&after, "s").iter().any(|op| matches!(op, Op::Del { id: gone } if gone == &id)));
}

#[test]
fn an_unseen_failure_and_pending_permission_survive_stream_trims() {
    use crate::{agents::Status, runtime::member::AgentEvent};
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    app.agents[0].status = Status::Working;
    app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: "fixture turn error".into(), retry: Never });
    app.agent_event(
        1,
        AgentEvent::Ask {
            request_id: "pending".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command": "ls"}),
            suggestions: serde_json::Value::Null,
            why: String::new(),
        },
    );
    let trim = |app: &mut App| {
        while app.entries.len() < crate::app::MAX_ENTRIES {
            app.info("ordinary entry".into());
        }
        app.info("newest".into());
        assert_eq!(app.entries.len(), crate::app::MAX_ENTRIES / 2 + 1);
    };
    for _ in 0..2 {
        trim(&mut app);
        assert_eq!(app.inbox().len(), 1);
        let ask = app.asks[0];
        assert_eq!(app.entries[ask].ask.as_ref().unwrap().request_id, "pending");
    }
    let (mut out, mut msg) = (String::new(), crate::app::startup::StatusMsg::default());
    app.program_status(&mut out, &mut msg);
    assert!(out.starts_with("\x1b]7501;state=blocked:kind=permission:"), "{out:?}");
    let ask = app.asks.pop_front().unwrap();
    app.settle(ask, AskState::Denied);
    app.program_status(&mut out, &mut msg);
    assert!(out.starts_with("\x1b]7501;state=error:"), "{out:?}");

    app.panel = Some((Panel::Inbox, 0));
    let failure = app.inbox()[0].0;
    app.read(Some(failure));
    assert_eq!(app.reading, Some(failure));
    let card = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
    assert!(card.contains("fixture turn error") && card.contains("\"Retry\""), "{card}");
    assert!(app.inbox().is_empty());
    app.program_status(&mut out, &mut msg);
    assert!(!out.starts_with("\x1b]7501;state=error:"), "{out:?}");
    trim(&mut app);
    assert!(!app.entries.iter().any(|e| e.topic == "failed"));
}

#[test]
fn a_turn_failed_on_a_passing_error_is_retried_on_its_own() {
    use crate::{agents::Status, runtime::member::AgentEvent};
    let mut app = app();
    let (tx, _rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    let failed = |app: &mut App, error: &str| {
        app.agents[0].status = Status::Working;
        app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: error.into(), retry: ProviderText });
        app.entries.iter().rposition(|e| e.topic == "failed").unwrap()
    };
    let ix = failed(&mut app, "API Error: 529 Overloaded");
    assert_eq!(app.unseen_failures().count(), 0);
    let card = app.node(ix, false, false).to_json().to_string();
    assert!(card.contains(" · retries at ") && card.contains("\"Retry\""), "{card}");
    // its time comes: it is told to go on, as by Retry (queued: it works)
    app.agents[0].status = Status::Working;
    app.handle(super::super::Ev::Retry("alice".into(), 1));
    assert_eq!((app.entries[ix].topic.as_str(), app.agents[0].queue.len()), ("retried", 1));
    assert!(!app.node(ix, false, false).to_json().to_string().contains("retries at"));
    // it fails again: the next try; the first's time coming late does nothing
    let ix = failed(&mut app, "API Error: Connection lost mid-response.");
    app.handle(super::super::Ev::Retry("alice".into(), 1));
    assert_eq!(app.entries[ix].topic, "failed");
    // the person pressed Retry first: the timer sends nothing more
    app.agents[0].status = Status::Working;
    app.retry(ix);
    app.handle(super::super::Ev::Retry("alice".into(), 2));
    assert_eq!(app.agents[0].queue.len(), 1);
    // a turn that ends well starts the count again
    app.agents[0].status = Status::Working;
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    assert!(!app.events.retries.contains_key("alice"));
    // a turn of its own (a wake) ended since a failure: no retry comes, so
    // the card offers none
    let ix = failed(&mut app, "API Error: 529 Overloaded");
    app.agents[0].status = Status::Working;
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    let card = app.node(ix, false, false).to_json().to_string();
    assert!(!card.contains("retries at") && !card.contains("\"Retry\""), "{card}");
    // an error a retry would repeat is left to the person
    let ix = failed(&mut app, "API Error: 400 Prompt is too long");
    assert!(!app.node(ix, false, false).to_json().to_string().contains("retries at"));
    assert!(!app.events.retries.contains_key("alice"));
}

#[test]
fn session_info_heads_the_member_sheet_and_a_failed_collab_server_is_said_once() {
    use crate::runtime::member::{AgentEvent, Init};
    let mut app = app();
    let init = |collab: &str| {
        AgentEvent::Init(Init {
            model: "claude-opus-5-5".into(),
            version: "2.1.3".into(),
            mode: "acceptEdits".into(),
            servers: vec![("collab".into(), collab.into()), ("docs".into(), "needs-auth".into())],
            ..Init::default()
        })
    };
    let errors = |app: &App| app.entries.iter().filter(|e| e.kind == Kind::Error).count();
    app.agent_event(0, init("connected"));
    assert_eq!(errors(&app), 0);
    app.open("alice");
    let s = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
    for want in ["claude-opus-5-5 · v2.1.3 · acceptEdits", r#""collab""#, "docs needs-auth"] {
        assert!(s.contains(want), "{want} missing: {s}");
    }
    // failed: said once, not again each turn it stays so
    app.agent_event(0, init("failed"));
    app.agent_event(0, init("failed"));
    assert_eq!(errors(&app), 1);
    assert!(app.entries.iter().any(|e| e.kind == Kind::Error && e.text.contains("@alice's collab MCP server failed")));
}

#[test]
fn rewind_goes_back_to_before_a_message_with_a_note_and_the_read_then() {
    use crate::{agents::Status, runtime::member::AgentEvent};
    let mut app = app();
    app.tern = true;
    // its read: up to 5 when it was told "first", 7 when that went, 9 since
    app.hub.rewind_to("alice", 0);
    app.hub.set_seen(0, 5);
    app.agents[0].status = Status::Working;
    // before any reply of its own there is nothing to fork at
    app.tell(0, 0, "zero".into());
    app.agent_event(0, AgentEvent::Reply("u1".into()));
    // told mid-turn: it goes after the turn, so its point is the turn's
    // last reply, known at its end
    app.tell(0, 0, "first\nmore".into());
    app.agent_event(0, AgentEvent::Reply("u2".into()));
    // and its read then, what it read in the rest of the turn too
    app.hub.set_seen(0, 7);
    app.agents[0].queue.clear();
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    app.agents[0].status = Status::Working;
    app.hub.set_seen(0, 9);
    app.tell(0, 0, "[collab] #3 @robin wrote to you:\nsecond".into());
    app.agent_event(0, AgentEvent::Reply("u3".into()));
    assert_eq!(app.agents[0].turns.iter().map(|t| t.uuid.as_str()).collect::<Vec<_>>(), ["u2", ""]);
    // one still queued has no point yet
    app.submit("/rewind @alice 1");
    assert!(app.entries.last().unwrap().text.contains("queued for after its turn"));
    assert_eq!(app.agents[0].turns.len(), 2);
    // the picker lists them newest first
    app.submit("/rewind @alice");
    assert!(app.panel == Some((Panel::Rewind(0), 0)));
    let s = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
    // a wake by what was said, not its head
    let (second, first) = (s.find("· #3 @robin: second").expect("second"), s.find("· first").expect("first"));
    assert!(second < first, "{s}");
    // 2: before "first"; it is mid-turn, so the fork waits for its end
    app.submit("/rewind @alice 2");
    let a = &app.agents[0];
    assert_eq!((a.rewind_at.as_deref(), a.turns.len()), (Some("u2"), 0));
    let note = a.rewound.as_deref().unwrap();
    assert!(
        note.contains("just before this message of") && note.contains("\"first\"") && note.contains("You hold no task.") && note.contains("HEAD is"),
        "{note}"
    );
    assert_eq!(app.hub.seen("alice"), 7);
    assert!(app.entries.last().unwrap().text.contains("its files stay as they are"));
}

#[test]
fn a_button_is_counted_by_its_name_and_typing_is_not() {
    assert_eq!(button(&Msg::Peek("alice".into())).as_deref(), Some("Peek"));
    assert_eq!(button(&Msg::Entry(7, EntryAction::Retry)).as_deref(), Some("Retry"));
    assert_eq!(button(&Msg::Entry(8, EntryAction::Read)).as_deref(), Some("Read"));
    // a button that does a command is counted as that command
    assert_eq!(button(&Msg::Spend).as_deref(), Some("$"));
    assert_eq!(button(&Msg::Resume).as_deref(), Some("/resume"));
    // Approve writes /review into the composer: counted as it is sent
    assert_eq!(button(&Msg::Review(3, "ok".into())), None);
    for typing in [Msg::Send("hi".into()), Msg::Edit(0, 0, "h".into(), 1, 0), Msg::Submit(None), Msg::Focus] {
        assert_eq!(button(&typing), None);
    }
}

#[test]
fn the_spend_sheet_charts_the_days_once_a_turn_spent() {
    let mut app = app();
    app.panel = Some((Panel::Spend, 0));
    let sheet = |app: &App| app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
    assert!(!sheet(&app).contains("Reported USD by day"));
    // a member's first turn counts none: its cost may be from before
    let end = |app: &mut App, cost: f64| {
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(cost), window: 0, error: String::new(), retry: Never });
    };
    end(&mut app, 1.0);
    assert!(!sheet(&app).contains("Reported USD by day"));
    // the next adds its spend to today's as it ends
    end(&mut app, 1.75);
    let s = sheet(&app);
    let today = chrono::Local::now().format("%b %-d").to_string();
    for want in ["Reported USD by day · today $0.75", &format!("{today}: $0.75")] {
        assert!(s.contains(want), "{want} missing: {s}");
    }
}

#[test]
fn the_api_view_has_no_plan_limit_or_plan_link() {
    use crate::harness::openai::{
        pricing::{Estimate, Total},
        responses::ApiLimits,
    };
    let mut app = app();
    app.agents[0].harness = crate::harness::Kind::OpenAi;
    app.agents[0].model = Some("openai/gpt-5.4".into());
    app.sign_stamp.2 = true;
    let name = &app.agents[0].name;
    let ledger = &app.hub.api_spend;
    let epoch = ledger.select_api(true);
    ledger.record(name, Total { api: Estimate::count("unknown", 1, [100, 0, 10], 100), plan_requests: 1, tokens: [100, 0, 10] });
    let mut report = ApiLimits::default();
    report.requests.remaining = Some(17);
    let attempt = ledger.capture(epoch, name).unwrap();
    ledger.report(attempt, name, "gpt-5.4", report);
    app.limits.push(crate::runtime::member::Limit {
        name: format!("{}five_hour", super::super::OPENAI_LIMIT),
        used: 0.91,
        resets: 0,
        status: "allowed".into(),
    });
    let view = |app: &App| app.spend().iter().map(|n| n.to_json().to_string()).collect::<String>();
    let api = view(&app);
    for want in ["limits-OpenAI", "OpenAI API", "price unknown", "\"requests 17 left\"", "100 in (0% cached) · 10 out"] {
        assert!(api.contains(want), "{want}: {api}");
    }
    // an earlier plan request does not keep the plan row
    assert!(!api.contains("ChatGPT plan · subscription"), "{api}");
    // the key's limits are one line, not one under each member
    assert!(!api.contains("api-limits-0") && !api.contains("\"api-0\"") && api.matches("17 left").count() == 1, "{api}");
    assert!(!api.contains("Manage ChatGPT usage") && !api.contains("91%"), "{api}");
    let members = app.members_picker().to_json().to_string();
    assert!(members.contains("· API") && members.contains("17 left"), "{members}");
    ledger.select_api(false);
    ledger.report(attempt, name, "gpt-5.4", report);
    let plan = view(&app);
    assert!(plan.contains("Manage ChatGPT usage") && plan.contains("91%") && !plan.contains("17 left"), "{plan}");
    // on the plan no API dollars, though some are kept
    assert!(plan.contains("· ChatGPT plan\"") && !plan.contains("OpenAI API") && !plan.contains("api-exclusions"), "{plan}");
    // signed out: no plan, no limits, one line that says so
    app.sign_stamp.2 = false;
    let out = view(&app);
    assert!(!out.contains("ChatGPT plan") && !out.contains("91%") && !out.contains("Manage ChatGPT usage"), "{out}");
    assert!(out.contains("\"signed-out\"") && out.contains("· not signed in\""), "{out}");

    // no OpenAI member and no key: no OpenAI section
    app.limits.clear();
    app.agents[0].harness = crate::harness::Kind::Claude;
    for removed in [false, true] {
        app.agents[0].removed = removed;
        let history = view(&app);
        assert!(!history.contains("OpenAI") && !history.contains("Manage ChatGPT usage"), "{history}");
    }
}

#[test]
fn the_usage_limits_are_in_the_spend_sheet_and_a_warning_is_said_once() {
    use crate::runtime::member::{AgentEvent, Limit};
    let mut app = app();
    let limits = |used: f64, status: &str| {
        AgentEvent::Limits(vec![Limit { name: "seven_day".into(), used, resets: chrono::Local::now().timestamp() + 3600, status: status.into() }])
    };
    let cards = |app: &App| app.entries.iter().filter(|e| e.topic == "limit").count();
    // on a subscription: Spend shows its limits
    app.agents[0].init = Some(crate::runtime::member::Init { key_source: "none".into(), ..Default::default() });
    app.agents[0].login = crate::store::Paid::Plan;
    let card = |app: &App| app.node(app.entries.iter().rposition(|e| e.topic == "limit").unwrap(), false, false).to_json().to_string();
    app.agent_event(0, limits(0.75, "allowed"));
    assert_eq!(cards(&app), 0);
    app.panel = Some((Panel::Spend, 0));
    let s = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
    for want in ["7-day limit · 75%", " · resets "] {
        assert!(s.contains(want), "{want} missing: {s}");
    }
    // every member's calls report it: one word as it turns, another
    // when it is reached
    app.agent_event(0, limits(0.92, "allowed_warning"));
    app.agent_event(0, limits(0.93, "allowed_warning"));
    // a card: a gauge, the head in bold, when it resets, its bar
    assert_eq!(cards(&app), 1);
    let c = card(&app);
    for want in ["The account's Claude 7-day usage limit is 92% used", " · resets ", "\"gauge\"", "\"92%\"", "\"warning\""] {
        assert!(c.contains(want), "{want} missing: {c}");
    }
    app.agent_event(0, limits(1.0, "rejected"));
    assert_eq!(cards(&app), 2);
    let c = card(&app);
    assert!(c.contains("The account's Claude 7-day usage limit is reached") && c.contains("\"error\""), "{c}");
    // an event with only the other window keeps this one, and its
    // state, so it is not said again when it comes back
    app.agent_event(0, AgentEvent::Limits(vec![Limit { name: "five_hour".into(), used: 0.1, resets: 0, status: "allowed".into() }]));
    assert_eq!(app.limits.len(), 2);
    app.agent_event(0, limits(1.0, "rejected"));
    assert_eq!(cards(&app), 2);
    // an OpenAI member's plan's are under OpenAI; its row is its plan's,
    // not $0.00; with no Claude member no Claude limits
    app.agents[0].harness = crate::harness::Kind::OpenAi;
    app.sign_stamp.2 = true;
    let s = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
    assert!(s.contains(crate::app::PLAN_USAGE) && !s.contains("-hour limit") && !s.contains("-day limit"), "{s}");
    app.agent_event(0, AgentEvent::Limits(vec![Limit { name: "openai_seven_day".into(), used: 0.85, resets: 0, status: "allowed".into() }]));
    let s = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
    for want in ["limits-OpenAI", "7-day limit · 85%", "ChatGPT plan"] {
        assert!(s.contains(want), "{want} missing: {s}");
    }
    assert!(!s.contains("limits-Claude") && !s.contains("7-day limit · 100%"), "{s}");
}

/// A limit whose reset time has passed shows no reset time: Tern and the
/// terminal say its share is old and fade its bar until a new one comes.
#[test]
fn a_limit_past_its_reset_is_said_to_be_old_and_faded() {
    use crate::runtime::member::{AgentEvent, Limit};
    let mut app = TerminalApp::new(app());
    app.agents[0].init = Some(crate::runtime::member::Init { key_source: "none".into(), ..Default::default() });
    app.agents[0].login = crate::store::Paid::Plan;
    let past = chrono::Local::now().timestamp() - 60;
    app.agent_event(0, AgentEvent::Limits(vec![Limit { name: "seven_day".into(), used: 0.93, resets: past, status: "allowed".into() }]));
    app.panel = Some((Panel::Spend, 0));
    let s = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
    let caption = format!("7-day limit · 93% · {}", super::super::RESET_PASSED);
    assert!(s.contains(&caption) && s.contains("\"role\":\"collab.stale\"") && !s.contains("resets"), "{s}");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let text = super::super::buffer_text(term.backend().buffer(), false);
    let colored = super::super::buffer_text(term.backend().buffer(), true);
    let line = format!("7-day limit  {} 93% · {}", super::super::meter(0.93, 20), super::super::RESET_PASSED);
    assert!(text.contains(&line), "missing {line}: {text}");
    assert!(colored.contains(&format!("\x1b[90m{}", super::super::meter(0.93, 20))), "{colored}");
}

#[test]
fn a_subagents_steps_are_in_its_sheet_not_the_stream() {
    use crate::runtime::member::AgentEvent;
    let mut app = app();
    let step = |app: &mut App, event: AgentEvent| app.agent_event(0, AgentEvent::Step { parent: "t1".into(), event: Box::new(event) });
    let input = serde_json::json!({ "description": "Find the parser", "subagent_type": "Explore", "prompt": "Where is usage parsed?" });
    app.agent_event(0, AgentEvent::ToolUse { id: "t1".into(), name: "Agent".into(), input });
    let file = app.paths.root.join("a.txt");
    step(&mut app, AgentEvent::ToolUse { id: "r1".into(), name: "Read".into(), input: serde_json::json!({ "file_path": file }) });
    step(&mut app, AgentEvent::ToolResult { id: "r1".into(), is_error: false, text: "1\thello".into() });
    step(&mut app, AgentEvent::Text("It is in tui.rs.".into()));
    // none in the stream, nor the member's doing
    let shown: Vec<_> = app.entries.iter().filter(|e| app.visible(e)).map(|e| e.text.clone()).collect();
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert!(app.agents[0].doing.as_deref().is_some_and(|d| !d.contains("a.txt")));
    // its call ended, its card running on
    assert!(!app.tools.contains_key("r1") && app.tools.contains_key("t1"));
    let view = app.view();
    let s: String = view.regions()[0].unwrap().child_nodes().iter().map(|n| n.to_json().to_string()).collect();
    assert!(s.contains(r#""2 steps""#), "{s}");
    // its card's button opens them, and again closes them
    app.open("alice/t1");
    assert!(app.panel == Some((Panel::Steps, 0)));
    let s = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
    for want in ["@alice · Explore · Find the parser", r#""target":"a.txt""#, "1\\thello", "It is in tui.rs."] {
        assert!(s.contains(want), "{want} missing: {s}");
    }
    app.open("alice/t1");
    assert!(app.panel.is_none());
    // one with no steps opens its member, as before
    app.open("alice/t9");
    assert!(matches!(app.panel, Some((Panel::Member(0), _))));
    let member = app.view().regions()[2].unwrap().child_nodes()[0].to_json();
    assert_eq!(keyed(&member, "stream")["p"]["gap"], "sm");
    // a step whose result never came ends with its call, not another's
    step(&mut app, AgentEvent::ToolUse { id: "r2".into(), name: "Bash".into(), input: serde_json::json!({ "command": "sleep 99" }) });
    app.agent_event(0, AgentEvent::ToolUse { id: "x1".into(), name: "Bash".into(), input: serde_json::json!({ "command": "ls" }) });
    app.agent_event(0, AgentEvent::ToolResult { id: "x1".into(), is_error: false, text: "a.txt".into() });
    assert!(app.tools.contains_key("r2"));
    app.agent_event(0, AgentEvent::ToolResult { id: "t1".into(), is_error: false, text: "It is in tui.rs.".into() });
    assert_eq!(app.tools.len(), 1);
    let r2 = &app.entries[app.tools["r2"]];
    assert!(r2.kind == Kind::Tool(ToolState::Interrupted) && r2.took.is_some());
}

#[test]
fn tool_cards_keep_their_fold_state_when_a_step_ends_or_starts() {
    use crate::runtime::member::AgentEvent;
    let mut app = App::offline(&["alice", "bob"]);
    let edit = |app: &mut App, who: usize, id: &str| {
        let input = serde_json::json!({ "file_path": format!("/x/{id}.rs"), "old_string": "a", "new_string": "b\nc" });
        app.agent_event(who, AgentEvent::ToolUse { id: id.into(), name: "Edit".into(), input });
        app.agent_event(who, AgentEvent::ToolResult { id: id.into(), is_error: false, text: "ok".into() });
    };
    edit(&mut app, 0, "1");
    edit(&mut app, 0, "2");
    edit(&mut app, 1, "3");
    edit(&mut app, 0, "4");
    app.agent_event(0, AgentEvent::ToolUse { id: "5".into(), name: "Bash".into(), input: serde_json::json!({ "command": "sleep 9" }) });
    let cards = |app: &App| {
        let view = app.view();
        let nodes = view.regions()[0].unwrap().child_nodes();
        assert!(nodes.iter().all(|n| n.kind() != "section"));
        nodes.iter().filter(|n| n.kind() == "tool").map(|n| n.props().clone()).collect::<Vec<_>>()
    };
    let running = cards(&app);
    assert_eq!(running.len(), 5);
    assert_eq!(running[2]["title"], "@bob · Edit");
    assert_eq!(running[2]["meta"][0], "+2 −1");
    assert_eq!(running[4]["collapsed"], true);
    let same_folds = |after: &[serde_json::Map<String, serde_json::Value>]| {
        assert!(after.len() >= running.len());
        for (old, new) in running.iter().zip(after) {
            assert_eq!(old["key"], new["key"]);
            assert_eq!(old.get("collapsed"), new.get("collapsed"));
        }
    };
    app.agent_event(0, AgentEvent::ToolResult { id: "5".into(), is_error: false, text: "ok".into() });
    let done = cards(&app);
    assert_eq!(done.len(), 5);
    same_folds(&done);
    app.agent_event(
        0,
        AgentEvent::ToolUse { id: "6".into(), name: "Edit".into(), input: serde_json::json!({ "file_path": "/x/6.rs", "old_string": "a", "new_string": "b" }) },
    );
    let next = cards(&app);
    assert_eq!(next.len(), 6);
    same_folds(&next);
}

// Run the exact test in a Tern pane with Fold work enabled. No member starts.
#[test]
#[ignore]
fn tool_cards_shot() {
    use crate::runtime::member::AgentEvent;
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    app.entry("robin", None, Kind::Mine, "Check both files.".into(), String::new());
    for i in 0..4 {
        let name = format!("change{i}");
        let input = serde_json::json!({ "file_path": format!("src/check{i}.rs"), "old_string": "let limit = 3;", "new_string": "let limit = 4;" });
        app.agent_event(i / 2, AgentEvent::ToolUse { id: name.clone(), name: "Edit".into(), input });
        app.agent_event(i / 2, AgentEvent::ToolResult { id: name, is_error: false, text: "ok".into() });
    }
    app.agent_event(0, AgentEvent::Text("The first two files are ready.".into()));
    app.agents[1].status = Status::Working;
    app.agent_event(1, AgentEvent::ToolUse { id: "check".into(), name: "Bash".into(), input: serde_json::json!({ "command": "cargo test --lib" }) });
    let mut session = connect().expect("run in a Tern pane");
    let sf = session.open(SurfaceOptions::inline().title("Tool cards").role("omp.session")).unwrap();
    session.stylesheet(sf, "collab", Some(SHEET)).unwrap();
    session.render(sf, app.view()).unwrap();
    std::thread::sleep(Duration::from_secs(8));
    app.agent_event(1, AgentEvent::ToolResult { id: "check".into(), is_error: false, text: "test result: ok".into() });
    app.agents[1].status = Status::Idle;
    app.agent_event(1, AgentEvent::Text("The checks passed.".into()));
    session.render(sf, app.view()).unwrap();
    std::thread::sleep(Duration::from_secs(8));
}

#[test]
fn a_background_subagent_runs_on_its_call_until_its_report() {
    use crate::runtime::member::AgentEvent;
    let mut app = app();
    let card = |app: &App| {
        let view = app.view();
        view.regions()[0].unwrap().child_nodes().iter().find(|n| n.kind() == "tool" && n.props()["title"] == "Agent").expect("the Agent card").props().clone()
    };
    let input = serde_json::json!({ "description": "Read a file", "subagent_type": "general-purpose", "prompt": "Read a.txt", "run_in_background": true });
    app.agent_event(0, AgentEvent::ToolUse { id: "t1".into(), name: "Agent".into(), input });
    let launched = "Async agent launched successfully.\nagentId: a1\nThe agent is working in the background.".to_owned();
    app.agent_event(0, AgentEvent::ToolResult { id: "t1".into(), is_error: false, text: launched });
    // a later call leaves it apart, running
    app.agent_event(0, AgentEvent::ToolUse { id: "t2".into(), name: "Bash".into(), input: serde_json::json!({ "command": "ls" }) });
    app.agent_event(0, AgentEvent::SubAgent { id: "t1".into(), doing: "Reading a.txt".into(), last: "Read".into(), calls: 2 });
    let p = card(&app);
    assert_eq!((p["status"].as_str(), p["target"].as_str()), (Some("running"), Some("Read a file")));
    assert_eq!(p["meta"], serde_json::json!(["@alice", "general-purpose"]));
    assert_eq!(p["note"], "Reading a.txt · Read · 2 tool calls");
    // its card's Stop: stop_task with the id its launch named, to a
    // member whose process here is gone
    assert_eq!(app.entries[app.tools["t1"]].bg.as_deref(), Some("a1"));
    app.stop("alice/t1".into());
    assert!(app.entries.last().unwrap().text.contains("could not stop @alice's Read a file: not running"));
    // its report ends it, its first line on the head, the whole in the card
    app.agent_event(0, AgentEvent::SubAgentDone { id: "t1".into(), is_error: false, report: "\nIt holds hello.\nNothing else.".into() });
    let p = card(&app);
    assert_eq!((p["status"].as_str(), p["note"].as_str()), (Some("done"), Some("It holds hello.")));
    assert!(!app.tools.contains_key("t1"));
    // another's report, or one for a call that ended, is nobody's
    app.agent_event(0, AgentEvent::SubAgentDone { id: "t1".into(), is_error: true, report: "again".into() });
    app.agent_event(0, AgentEvent::SubAgentDone { id: "t2".into(), is_error: true, report: "a shell".into() });
    assert_eq!(card(&app)["status"], "done");
    assert!(app.tools.contains_key("t2"));
    // The process ends before a subagent reports: its result is unknown.
    let input = serde_json::json!({ "description": "Look again", "subagent_type": "Explore" });
    app.agent_event(0, AgentEvent::ToolUse { id: "t3".into(), name: "Agent".into(), input });
    app.agent_event(0, AgentEvent::ToolResult { id: "t3".into(), is_error: false, text: "Async agent launched successfully.".into() });
    app.agent_event(0, AgentEvent::Exited);
    assert!(app.subs().next().is_none());
    assert!(app.entries[app.tools["t3"]].kind == Kind::Tool(ToolState::Interrupted));
}

#[test]
fn native_tool_cards_and_folded_words_show_on_the_screen() {
    use crate::runtime::member::AgentEvent;
    let mut app = app();
    let call = |id: &str, cmd: &str| AgentEvent::ToolUse { id: id.into(), name: "Bash".into(), input: serde_json::json!({ "command": cmd }) };
    app.agent_event(0, call("1", "ls"));
    app.agent_event(0, call("2", "git status"));
    app.agent_event(0, AgentEvent::ToolResult { id: "2".into(), is_error: false, text: "On branch main".into() });
    app.agent_event(0, call("3", "cargo build"));
    app.entry("alice", Some(0), Kind::Text, "Posted the plan.\nThe next two lines are details.\nNothing else.".into(), String::new());
    let folded = app.entries.len() - 1;
    app.entries[folded].fold = true;
    app.entry("alice", Some(0), Kind::Text, "And one more thing.".into(), String::new());
    let edit = serde_json::json!({ "file_path": "/x/src/a.rs", "old_string": "a", "new_string": "b\nc" });
    app.agent_event(0, AgentEvent::ToolUse { id: "4".into(), name: "Edit".into(), input: edit });
    let view = app.view();
    let main = view.regions()[0].unwrap();
    let nodes = main.child_nodes();
    let tools: Vec<_> = nodes.iter().filter(|n| n.kind() == "tool").collect();
    assert_eq!(tools.len(), 4);
    let targets: Vec<&str> = tools[..3].iter().map(|n| n.props()["target"].as_str().unwrap()).collect();
    assert_eq!(targets, ["ls", "git status", "cargo build"]);
    let out = tools[1].child_nodes().iter().find(|c| c.props()["key"] == "out").expect("git status's output");
    assert_eq!(out.props()["text"], "On branch main");
    assert!(tools[1].props()["took"].is_u64() && tools[2].props()["age"].is_u64());
    assert!(tools[3].props()["at"].is_u64() && tools[3].props()["age"].is_u64() && tools[3].props().get("took").is_none());
    let long = format!("{}\n\n── result ──\n{}", "{}", "line\n".repeat(2000));
    assert!(output(&long).len() <= OUTPUT && output(&long).starts_with("line"));
    // an edit: a path, and its size
    let edit = tools[3];
    assert_eq!(edit.props()["targetKind"], "path");
    assert_eq!(edit.props()["meta"], serde_json::json!(["@alice", "+2 −1"]));
    // folded words: a collapsed card that names its member and time in its
    // head, with no avatar, name or time over it; its first lines in the body
    let msg = nodes.iter().find(|n| n.kind() == "message").unwrap();
    assert!(msg.props().get("author").is_none() && msg.props().get("time").is_none());
    let [card] = msg.child_nodes() else { panic!("the card alone: {:?}", msg.child_nodes()) };
    assert_eq!(card.kind(), "card");
    assert_eq!(card.props()["collapsed"], true);
    assert_eq!(card.props()["head"], serde_json::json!([{ "t": "@alice", "s": "strong" }]));
    assert_eq!(card.props()["meta"], format!("Closing note · {}", app.surface.clock(&app.entries[folded].at)));
    assert_eq!(card.props()["preview"]["lines"], 2);
    // the words after it, by the same member, head their own message: the
    // card has no head of a message for them to continue
    let said: Vec<&Node<Msg>> = nodes.iter().filter(|n| n.kind() == "message").collect();
    assert_eq!(said[1].props()["author"], "@alice");
    assert_eq!(said[1].props()["continued"], false);
    assert!(said[1].props().get("avatar").is_some() || said[1].child_nodes().iter().any(|n| n.kind() == "avatar"));
}

#[test]
fn closing_notes_only_fold_when_long_in_both_front_ends() {
    let mut app = TerminalApp::offline(&["ann", "bob"]);
    let add = |app: &mut App, who, agent, kind, text: &str, fold| {
        let i = app.entry(who, Some(agent), kind, text.into(), String::new());
        app.entries[i].fold = fold;
        i
    };
    let short_text = format!("See [checks](https://example.invalid/{}) for `test`.", "long-path/".repeat(12));
    let short = add(&mut app, "ann", 0, Kind::Text, &short_text, true);
    let long = add(&mut app, "ann", 0, Kind::Text, "First line.\nSecond line.\nLast detail.", true);
    let reply = add(&mut app, "ann", 0, Kind::Text, "A short ordinary reply.", false);
    let post = add(&mut app, "ann", 0, Kind::Post { to_me: true }, "Direct post.", false);
    let other = add(&mut app, "bob", 1, Kind::Text, "Other member.", true);
    app.unread.push(post);
    let row = app.node(short, true, true);
    assert_eq!(row.kind(), "row");
    assert_eq!(row.props()["role"], "omp.recap");
    assert_eq!(row.props()["title"], "Closing note");
    assert_eq!(row.child_nodes()[0].props()["name"], "note");
    let note = &row.child_nodes()[1];
    assert_eq!(note.kind(), "md");
    assert_eq!(note.props()["text"], format!("@ann · {short_text}"));
    assert_eq!(app.node(reply, false, false).props()["variant"], "bubble");
    assert_eq!(app.node(post, false, false).props()["status"], "for you");
    let (rows, hits) = app.entry_lines(short, false, 7, 64);
    assert_eq!(rows.len(), 1);
    assert!(rows[0].to_string().contains("ann     · See"));
    assert!(rows[0].to_string().ends_with("See checks for test."));
    let style = rows[0].spans.iter().find(|s| s.content == "See").unwrap().style;
    assert_eq!(style.fg, Some(ratatui::style::Color::DarkGray));
    assert!(style.add_modifier.contains(ratatui::style::Modifier::ITALIC));
    assert!(hits.is_empty());
    let (rows, hits) = app.entry_lines(long, false, 7, 64);
    assert_eq!(rows.len(), 3);
    assert!(rows[0].to_string().contains("Closing note ▸"));
    assert!(rows[2].to_string().ends_with("Second line."));
    assert!(matches!(hits.as_slice(), [(_, _, _, Msg::Unfold(i, true))] if *i == long));
    app.on_msg(hits[0].3.clone());
    let (rows, hits) = app.entry_lines(long, false, 7, 64);
    assert!(rows[0].to_string().contains("Closing note ▾"));
    assert!(rows[3].to_string().ends_with("Last detail."));
    app.on_msg(hits[0].3.clone());
    assert_eq!(app.entry_lines(long, false, 7, 64).0.len(), 3);
    assert!(app.entry_lines(post, false, 7, 64).0.iter().any(|r| r.to_string().contains("for you")));
    app.filter = Filter::Agent(0);
    assert!(!app.visible(&app.entries[other]));
    assert!(app.visible(&app.entries[short]));
    let view = app.view().regions()[0].unwrap().to_json().to_string();
    assert!(view.contains("@ann · See") && view.contains("Direct post.") && !view.contains("Other member."));
}

#[test]
fn a_closing_note_after_its_members_message_still_names_them_in_its_card() {
    let mut app = App::offline(&["ann"]);
    app.entry("ann", Some(0), Kind::Text, "Working on it.".into(), String::new());
    let i = app.entry("ann", Some(0), Kind::Text, "Done.\nThe check passes.\nNothing else.".into(), String::new());
    app.entries[i].fold = true;
    let view = app.view();
    let said: Vec<_> = view.regions()[0].unwrap().child_nodes().iter().filter(|n| n.kind() == "message").collect();
    assert_eq!(said.len(), 2);
    assert!(said[1].props().get("author").is_none());
    let card = &said[1].child_nodes()[0];
    assert_eq!(card.props()["head"], serde_json::json!([{ "t": "@ann", "s": "strong" }]));
    assert!(card.props()["meta"].as_str().unwrap().starts_with("Closing note · "));
}

#[test]
fn browser_closing_notes_head_their_own_messages() {
    let mut app = App::offline(&["ann"]);
    app.entry("ann", Some(0), Kind::Text, "Working on it.".into(), String::new());
    let i = app.entry("ann", Some(0), Kind::Text, "Done.\nThe check passes.\nNothing else.".into(), String::new());
    app.entries[i].fold = true;
    app.entries[i].at = "14:17".into();
    app.surface.browser = true;
    for (cols, variant) in [(180, "bubble"), (48, "auto")] {
        app.surface.cols = cols;
        let view = app.view();
        let note = view.regions()[0]
            .unwrap()
            .child_nodes()
            .iter()
            .find(|node| node.props().get("role").and_then(serde_json::Value::as_str) == Some("collab.view.closing-note"))
            .unwrap();
        assert_eq!(note.kind(), "message");
        assert_eq!(note.props()["author"], "@ann");
        assert_eq!(note.props()["time"], "14:17 · closing note");
        assert_eq!(note.props()["variant"], variant);
        assert_eq!(note.props()["reveal"], "always");
        assert_eq!(note.props()["continued"], false);
        assert!(note.child_nodes().iter().any(|child| child.kind() == "avatar"));
    }
}

#[test]
fn closing_note_task_reference_is_not_a_markdown_heading() {
    let mut app = TerminalApp::offline(&["ann"]);
    let text = "#1497 tamamlandı.";
    let i = app.entry("ann", Some(0), Kind::Text, text.into(), String::new());
    app.entries[i].fold = true;
    let node = app.node(i, true, false);
    assert_eq!(node.child_nodes()[1].props()["text"], "@ann · #1497 tamamlandı.");
    let (rows, hits) = app.entry_lines(i, false, 7, 64);
    assert_eq!(rows.len(), 1);
    assert!(rows[0].to_string().ends_with(text));
    assert!(hits.is_empty());

    app.entries[i].text = "# Heading".into();
    assert_eq!(app.node(i, true, false).child_nodes()[0].kind(), "card");
    let (rows, hits) = app.entry_lines(i, false, 7, 64);
    assert!(rows[0].to_string().contains("Closing note ▸"));
    assert!(matches!(hits.as_slice(), [(_, _, _, Msg::Unfold(note, true))] if *note == i));
}

#[test]
fn the_closing_note_cutoff_counts_visible_columns_not_pane_width() {
    let mut app = TerminalApp::offline(&["ann"]);
    let i = app.entry("ann", Some(0), Kind::Text, "漢".repeat(32), String::new());
    app.entries[i].fold = true;
    for cols in [42, 100] {
        app.surface.cols = cols;
        assert_eq!(app.node(i, true, false).child_nodes()[1].kind(), "md");
        let (rows, hits) = app.entry_lines(i, false, 7, cols as usize - 8);
        assert_eq!(rows.iter().map(|r| r.to_string().matches('漢').count()).sum::<usize>(), 32);
        assert!(hits.is_empty());
    }
    app.entries[i].text.push('!');
    assert_eq!(app.node(i, true, false).child_nodes()[0].kind(), "card");
    assert_eq!(app.entry_lines(i, false, 7, 64).1.len(), 1);
}

#[test]
fn cmd_a_selects_the_composers_text() {
    let mut app = app();
    app.input.set("hello".into());
    let anchor = |app: &App| app.view().regions()[1].unwrap().to_json().to_string().contains("\"anchor\":0");
    assert!(!anchor(&app));
    app.input.select_all();
    assert!(anchor(&app));
    assert!(app.input.take_all());
    assert!(!anchor(&app));
}

#[test]
fn the_toast_previews_the_answer_not_its_reply_head() {
    use super::inbox::preview_line;
    assert_eq!(preview_line("@robin re #10 (\"Make the new…\"): The preview is ready\nmore"), "The preview is ready");
    assert_eq!(preview_line("@robin re #10: **Done**, see below"), "**Done**, see below");
    assert_eq!(preview_line("\n## Result\nbody"), "Result");
    assert_eq!(preview_line("@robin re #10: | State | Result |\n|---|---|\n| a | b |\n\nAll green."), "All green.");
    assert_eq!(preview_line("@robin re #10:\n```sh\n$ cargo test\n```\nIt passes."), "It passes.");
    assert_eq!(preview_line("@robin re #10: | State |\n|---|"), "");
    // a head it does not know is text, and a post with no head keeps its first line
    assert_eq!(preview_line("@robin re ten: hi"), "@robin re ten: hi");
    assert_eq!(preview_line("@robin re #10 missing colon"), "@robin re #10 missing colon");
    assert_eq!(preview_line("| a | b |\nafter"), "| a | b |");
    // only a fence of the open one's mark and length closes it
    assert_eq!(preview_line("@robin re #10:\n~~~md\n```\nstill code\n~~~\nAfter the block."), "After the block.");
    assert_eq!(preview_line("@robin re #10:\n````\n```\ncode\n````\nDone."), "Done.");

    let mut app = app();
    let i = app.entry("robin", None, Kind::Post { to_me: true }, "@robin re #10: | State | Result |\n\nAll green.".into(), String::new());
    app.unread.push(i);
    let (at, head, line, tone, message) = app.toast().unwrap();
    assert_eq!((at, head.as_str(), line.as_str(), tone, message), (i, "@robin wrote to you", "All green.", "info", true));
}

#[test]
fn polls_and_news_use_the_same_window_as_native_tool_steps() {
    let mut app = app();
    let poll = app.entry("robin", None, Kind::Mine, "@all poll 1: Sub-agents?".into(), String::new());
    let news = app.entry("collab", None, Kind::Notice, "merged collab/alice into main".into(), String::new());
    app.entries[news].topic = "merge".into();
    let call = |app: &mut App, n| {
        let id = format!("step-{n}");
        let input = serde_json::json!({ "command": format!("printf {n}") });
        app.agent_event(0, AgentEvent::ToolUse { id: id.clone(), name: "Bash".into(), input });
        app.agent_event(0, AgentEvent::ToolResult { id, is_error: false, text: "ok".into() });
    };
    for n in 0..SHOWN - 2 {
        call(&mut app, n);
    }
    assert_eq!(app.poll_at(1), poll);
    assert_eq!(app.toast().map(|(i, ..)| i), Some(news));

    app.agent_event(0, AgentEvent::Thinking("Check the window boundary.".into()));
    let end = app.entries.len() - 1;
    assert_eq!(app.poll_at(1), end);
    assert_eq!(app.toast().map(|(i, ..)| i), Some(news));
    app.filter = Filter::Agent(0);
    assert_eq!(app.poll_at(1), end); // This click clears the filter.
    assert!(app.toast().is_none());

    app.filter = Filter::All;
    call(&mut app, SHOWN - 1);
    assert!(app.toast().is_none());
    let main = app.view().regions()[0].unwrap().to_json().to_string();
    assert!(!main.contains("Sub-agents?") && !main.contains("merged collab/alice"), "old entries must not be drawn");
}

#[test]
fn an_open_poll_is_an_ask_box_until_the_person_votes() {
    let mut app = app();
    app.submit("/poll Sub-agents? | yes | no");
    let card = |app: &App| {
        let view = app.view();
        let ballot = view.regions()[1].unwrap().child_nodes().iter().find(|n| n.props().get("key") == Some(&serde_json::json!("ballot"))).cloned();
        ballot.and_then(|b| b.child_nodes().iter().find(|n| n.kind() == "questions").map(|n| n.props().clone()))
    };
    let q = card(&app).expect("a poll card");
    let view = app.view();
    let ballot = view.regions()[1].unwrap().child_nodes().iter().find(|node| node.props()["key"] == "ballot").unwrap();
    let foot = ballot.child_nodes().iter().find(|node| node.props()["key"] == "foot").unwrap();
    assert_eq!(foot.props()["justify"], "end");
    assert_eq!(foot.props()["wrap"], true);
    // as wide as the stream, with Later to put it off; its seg brings
    // it back; a raised box with a shadow, as omp's ask
    // popup
    assert!(SHEET.contains("[data-role='collab.choice'] { position: relative; width: 100%; max-width: 880px; margin: 0 auto 6px;"));
    // Use the theme's card background and shadow colors.
    assert!(SHEET.contains("box-shadow: 0 18px 48px rgb(from light-dark(var(--t1), var(--bg-2, var(--page)))"));
    assert!(SHEET.contains("background: color-mix(in srgb, var(--sf-c-accent) 5%, var(--bg-4, var(--card)))"));
    app.put_off.insert(1);
    assert!(card(&app).is_none());
    app.bring(1);
    assert!(card(&app).is_some());
    // a vote brings back the cards put aside
    app.put_off.insert(7);
    // over the composer, as omp's ask, not in the stream where later
    // posts bury it
    let opened = crate::runtime::hub::Posted {
        id: 5,
        author: "robin".into(),
        kind: "poll".into(),
        body: "@all poll 1: Sub-agents?\n1. yes\n2. no".into(),
        mentions: vec!["all".into()],
        about: Default::default(),
    };
    app.posted(opened);
    app.posted(crate::runtime::hub::Posted {
        id: 6,
        author: "alice".into(),
        kind: "say".into(),
        body: "later".into(),
        mentions: Vec::new(),
        about: Default::default(),
    });
    let view = app.view();
    assert!(!view.regions()[0].unwrap().to_json().to_string().contains("\"questions\""));
    let first = view.regions()[1].unwrap().child_nodes()[0].props().get("role").cloned();
    assert_eq!(first, Some(serde_json::json!("collab.choice")), "over the activity, the tray and the composer");
    // until voted, it waits in the footer too: a click shows its post,
    // the card over the composer
    let seg = |app: &App| {
        let bar = extras(app);
        bar["c"].as_array().unwrap().iter().find(|s| s["p"]["text"].as_str().unwrap_or_default().starts_with("poll 1")).cloned()
    };
    let s = seg(&app).expect("the poll's seg");
    assert_eq!((&s["p"]["text"], &s["p"]["tone"]), (&serde_json::json!("poll 1 · vote · Sub-agents?"), &serde_json::json!("warning")));
    let post = app.entries.iter().rposition(|e| e.text.contains("@all poll 1:")).unwrap();
    assert_eq!((app.poll_at(1), app.poll_at(9)), (post, app.entries.len() - 1));
    assert_eq!(s["p"]["icon"], "list-checks");
    assert_eq!(q["items"][0]["choices"][1], serde_json::json!({ "value": "2", "label": "no" }));
    assert!(q.get("answers").is_none());
    // Inline has no progress or submit button. Collab draws Vote below it.
    assert_eq!(q["variant"], "inline");
    assert_eq!(q["items"][0]["prompt"], "Sub-agents?");
    assert!(q["hint"].as_str().unwrap().starts_with("poll 1 · "));
    assert!(!SHEET.contains(".q-"));
    // its "Poll" tag, the card, the why, then Later and Vote in the foot
    let foot = |app: &App| {
        let view = app.view();
        let b = view.regions()[1].unwrap().child_nodes()[0].to_json();
        assert_eq!((&b["c"][0]["p"]["text"], &b["c"][3]["c"][0]["p"]["text"]), (&serde_json::json!("Poll"), &serde_json::json!("Later")), "{b}");
        (b["c"][2]["p"].clone(), b["c"][3]["c"][1]["p"].clone())
    };
    let (why, vote) = foot(&app);
    assert_eq!((&why["readonly"], &vote["text"], &vote["disabled"]), (&serde_json::json!(true), &serde_json::json!("Vote"), &serde_json::json!(true)));
    // a post past the last SHOWN is not drawn: its card, and the click,
    // go to the stream's end
    for n in 0..SHOWN {
        app.posted(crate::runtime::hub::Posted {
            id: 7 + n as i64,
            author: "alice".into(),
            kind: "say".into(),
            body: format!("later {n}"),
            mentions: Vec::new(),
            about: Default::default(),
        });
    }
    assert_eq!(app.poll_at(1), app.entries.len() - 1);
    // a pick puts the vote in the composer, the chip shows it picked
    app.tern = true;
    assert_eq!(app.on_msg(Msg::Vote(1, "2".into())).caret, Some(WHY));
    assert_eq!(card(&app).unwrap()["answers"]["1"], "2");
    // picked, the why is written in its field, not the composer
    assert_eq!(app.voting(), Some((1, "/vote 1 2 ".len())));
    // so the composer's send is Vote too; not with the card put off
    assert!(app.why_open());
    app.put_off.insert(1);
    assert!(!app.why_open());
    app.put_off.clear();
    app.input.set("/vote 1 2 small".into());
    let (why, vote) = foot(&app);
    assert_eq!((&why["text"], &why["readonly"], &vote["disabled"]), (&serde_json::json!("small"), &serde_json::json!(false), &serde_json::json!(false)));
    // only None of these asks a why
    assert_eq!(why["placeholder"], "Why (optional)");
    app.input.set("/vote 1 3 ".into());
    assert_eq!(foot(&app).0["placeholder"], "Why none fits (needed)");
    app.input.set("/vote 1 2 small".into());
    let composer = app.view().regions()[1].unwrap().to_json().to_string();
    assert!(!composer.contains("/vote 1 2"), "the composer shows no /vote");
    // a refused vote keeps the pick and the why to mend
    app.input.set("/vote 1 9 small".into());
    assert_eq!(app.on_msg(Msg::Cast(1)).caret, Some(WHY));
    assert_eq!(app.input.text(), "/vote 1 9 small");
    // Vote with no pick waits; with one it votes, no why needed in
    // tern, and the composer is empty again
    app.input.set(String::new());
    assert!(!app.cast());
    app.input.set("/vote 1 2 ".into());
    // a long why pasted is a mark, the vote has it whole
    app.handle(Ev::Paste("one\ntwo\nthree\nfour\nfive\nsix".into()));
    assert_eq!(app.unmarked(app.input.text().to_owned()), "/vote 1 2 one\ntwo\nthree\nfour\nfive\nsix");
    assert_eq!(app.on_msg(Msg::Cast(1)).caret, Some(EDITOR));
    assert!(card(&app).is_none() && app.input.text().is_empty() && app.put_off.is_empty() && app.pasted.is_empty());
    // the only vote closed it: its seg is gone too
    assert!(seg(&app).is_none());
}

#[test]
fn web_poll_card_keeps_its_opener_count_and_vote_state() {
    use crate::store::{Session, init_schema};
    use serde_json::json;

    let db = stoolap::Database::open_in_memory().unwrap();
    init_schema(&db).unwrap();
    let hub = || {
        let hub = crate::runtime::hub::Hub::new(Session::new(db.clone()).unwrap()).unwrap();
        hub.set_person("robin");
        hub.set_roster(vec!["alice".into()]);
        std::sync::Arc::new(hub)
    };
    let mut app = app();
    app.hub = hub();
    app.surface.browser = true;
    let mut out = String::new();
    app.hub.open_poll("alice", "Ship it?", &["yes", "no"], i64::MAX, &mut out).unwrap();
    let card = |app: &App, voted| {
        let view = app.view_for_web(None, Instant::now(), &[]);
        let ball = view.regions()[1].unwrap().child_nodes().iter().find(|n| n.props()["key"] == "ballot").unwrap();
        let ball = ball.to_json();
        assert_eq!(ball["p"]["role"], "collab.view.poll");
        assert_eq!(ball["p"]["poll"], json!({ "id": 1, "voted": voted, "total": 2 }));
        assert_eq!(ball["c"][0]["k"], "avatar");
        assert_eq!(ball["c"][0]["p"]["text"], "alice");
        assert_eq!(ball["c"][1]["p"]["items"][0]["choices"][2]["label"], "None of these");
        assert!(ball["c"][1]["p"].get("hint").is_none());
        ball
    };
    card(&app, 0);
    app.hub.vote(1, "alice", "1", "", &mut out).unwrap();
    card(&app, 1);
    app.hub = hub();
    for (input, placeholder, disabled) in [
        ("", "Pick an option first", true),
        ("/vote 1 1 ", "Why (optional)", false),
        ("/vote 1 3  ", "Why none fits (needed)", true),
        ("/vote 1 3 Later is better", "Why none fits (needed)", false),
    ] {
        app.input.set(input.into());
        let ball = card(&app, 1);
        assert_eq!(ball["c"][2]["p"]["placeholder"], placeholder);
        assert_eq!(ball["c"][3]["c"][1]["p"]["disabled"], disabled);
    }
}

#[test]
fn a_tasks_way_to_master_is_one_kind_of_step() {
    let mut app = app();
    for (post, (topic, text)) in [
            ("review", "@alice approved task 163 by @claude (Tern: 13px again): 6543b7d iyi.\nIt is done; its owner marks the branch ready when it is committed and rebased."),
            ("ready", "@claude marked collab/claude ready to merge into master: 1 commit(s), at 6543b7d Tern"),
            ("merge", "merged collab/claude into master (30c0307..6543b7d): 2 files changed"),
            ("claim", "@bob claimed task 164: a rail"),
            ("task", "@alice added task 165 (part of 72): Tern (robin #1456): a rail"),
            ("done", "@alice finished task 165 (a618874: the rail); @bob reviews it: look at the change, then call review with task 165 to approve it or send it back"),
            ("leave", "@alice left"),
            ("leave", "@bob left"),
            ("join", "@bob joined"),
            ("join", "@alice joined"),
            ("leave", "@bob left; reopened task 165"),
        ]
        .into_iter()
        .enumerate()
        {
            if topic == "task" {
                // as collab posts it: the task's title is kept
                app.posted(super::super::Posted { id: 1, author: crate::runtime::hub::SYSTEM.into(), kind: topic.into(), body: text.into(), mentions: Vec::new(), about: Default::default() });
                continue;
            }
            let n = app.entry("collab", None, Kind::Notice, text.into(), String::new());
            app.entries[n].topic = topic.into();
            app.entries[n].post = 10 + post as i64;
            app.answered(n);
        }
    assert_eq!(task_named("@ann claimed task 12: Lexer: EOF"), Some((12, "Lexer: EOF")));
    assert_eq!(task_named("@ann claimed task 12"), None);
    let view = app.view();
    let main = view.regions()[0].unwrap();
    // every notice that is not a card is a work step, as a tool call's:
    // a review and a merge as a claim and a task added
    let kinds: Vec<&str> = main.child_nodes().iter().map(|n| n.kind()).collect();
    assert_eq!(kinds, ["tool"; 8]);
    let step = |main: &Node<Msg>, k: usize| {
        let p = main.child_nodes()[k].props();
        (p["key"].clone(), p["title"].as_str().unwrap().to_owned(), p.get("collapsed").cloned(), p.get("role").and_then(|r| r.as_str()).map(str::to_owned))
    };
    // a loud one: "@who · " its head and the task's title; green for what
    // went through, waiting for what waits on someone till a later notice
    // answers it
    let ok = Some("collab.step.ok".to_owned());
    let t = Some(serde_json::json!(true));
    assert_eq!(step(main, 0), (serde_json::json!(0), "@alice · approved task 163 by @claude · Tern: 13px again".to_owned(), t.clone(), ok.clone()));
    assert_eq!(step(main, 1).1, "@claude · marked collab/claude ready to merge into master · 1 commit(s), at 6543b7d Tern");
    assert_eq!(step(main, 1).3, None);
    assert_eq!(step(main, 2), (serde_json::json!(2), "merged collab/claude into master · 30c0307..6543b7d".to_owned(), t.clone(), ok));
    // a quiet one, "@who · what": "(part of 72)" is not the task's title;
    // even a short one opens: only Tern knows where its line cuts
    assert_eq!(step(main, 3), (serde_json::json!(3), "@bob · claimed task 164: a rail".to_owned(), t, None));
    assert_eq!(step(main, 4).1, "@alice · added task 165 (part of 72): Tern (robin #1456): a rail");
    // a done, not yet reviewed, names its task by the title it was added with
    assert_eq!(step(main, 5).1, "@alice · finished task 165 · Tern (robin #1456): a rail");
    assert_eq!(step(main, 5).3.as_deref(), Some("collab.step.waits"));
    // a loud one opens to its note, without what collab tells the members;
    // a quiet one to its whole text
    let body = |k: usize| main.child_nodes()[k].child_nodes().first().map(|c| c.props()["text"].as_str().unwrap().to_owned());
    assert_eq!(body(0).as_deref(), Some("6543b7d iyi."));
    assert_eq!(body(2).as_deref(), Some("2 files changed"));
    assert_eq!(body(5).as_deref(), Some("a618874: the rail; @bob reviews it"));
    assert_eq!(body(3).as_deref(), Some("@bob claimed task 164: a rail"));
    // a restart's joins and leaves are one step, with nothing to open; one
    // that says more is its own
    assert_eq!(step(main, 6), (serde_json::json!(6), "@alice, @bob left; @bob, @alice joined".to_owned(), None, None));
    assert_eq!(step(main, 7).1, "@bob · left; reopened task 165");
    // its review answers the done: the done waits no more, and reads as
    // the other steps
    let n = app.entry("collab", None, Kind::Notice, "@bob approved task 165 by @alice (a rail): iyi.".into(), String::new());
    app.entries[n].topic = "review".into();
    app.entries[n].post = 99;
    app.answered(n);
    let view = app.view();
    let main = view.regions()[0].unwrap();
    assert_eq!(step(main, 5).3, None);
    assert_eq!(step(main, 8).3.as_deref(), Some("collab.step.ok"));
    // a quiet one opens to its whole text, long or wide: few characters
    // of a wide script fill a narrow pane's line too
    for long in [
        format!("@alice added task 166: {}", "a rail ".repeat(20)),
        "@alice added task 167: 測試標題的寬字元".to_owned(),
        format!("@ann added task 7: {}", "界".repeat(60)),
    ] {
        let n = app.entry("collab", None, Kind::Notice, long.clone(), String::new());
        app.entries[n].topic = "task".into();
        let view = app.view();
        let last = view.regions()[0].unwrap().child_nodes().last().unwrap();
        assert_eq!(last.props()["collapsed"], true);
        assert_eq!(last.child_nodes()[0].props()["text"], long.as_str());
    }
    let none = crate::runtime::hub::About::default();
    assert_eq!(subject("poll", "poll 4 closed: x", &none), None);
    assert_eq!(subject("merge", "@ann collab/ann does not fast-forward master", &none), Some("collab/ann".into()));
    // what a notice is about comes before its text
    let about = crate::runtime::hub::About::of("cy", Some(12), None);
    assert_eq!(subject("merge", "@ann collab/ann does not fast-forward master", &about), Some("collab/cy".into()));
    assert_eq!(subject("review", "@bob approved task 165 by @alice", &about), Some("task 12".into()));
}

/// Restarts give a review no member can take to no one else, and say
/// nothing: it stays the person's, with its card's buttons.
#[test]
fn after_restarts_a_review_no_member_can_take_stays_the_person_s_card() {
    let mut app = App::offline(&["ann"]);
    app.hub.set_person("robin");
    app.hub.set_roster(vec!["ann".into()]);
    let mut t = String::new();
    app.hub.add_task("parser", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.write(|s| s.claim(1, "ann", &mut t)).unwrap();
    app.hub.write(|s| s.done(1, "ann", Some("x"), Some("robin"), &mut t)).unwrap();
    app.posted(super::super::Posted {
        id: 9,
        author: crate::runtime::hub::SYSTEM.into(),
        kind: "done".into(),
        body: "@ann finished task 1 (x); @robin reviews it, as no other member can".into(),
        mentions: Vec::new(),
        about: crate::runtime::hub::About { whom: Some("robin".into()), ..Default::default() },
    });
    let ix = app.entries.len() - 1;
    app.resume_held(Some(""), &[]);
    app.resume_held(Some(""), &[]);
    let mut said = Vec::new();
    app.hub.read(|s| s.recent(50, &mut said)).unwrap();
    assert!(!said.iter().any(|m| m.body.contains("cannot review")), "{:?}", said.iter().map(|m| &m.body).collect::<Vec<_>>());
    app.reviews = in_review(&app.hub, &app.paths.root);
    assert!(app.review_for_me(&app.entries[ix]));
    let c = app.node(ix, false, false).to_json().to_string();
    for label in ["Diff", "Approve", "Send back"] {
        assert!(c.contains(&format!(r#""text":"{label}""#)), "{c}");
    }
}

#[test]
fn a_task_in_review_is_a_card_the_person_approves_or_sends_back() {
    let mut app = app();
    app.submit("/task Lexer");
    let mut t = String::new();
    app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
    app.hub.write(|s| s.done(1, "alice", Some("x"), Some("bob"), &mut t)).unwrap();
    let body = "@alice finished task 1 (x); @bob reviews it: look at the change, then call review with task 1 to approve it or send it back";
    app.posted(super::super::Posted {
        id: 9,
        author: crate::runtime::hub::SYSTEM.into(),
        kind: "done".into(),
        body: body.into(),
        mentions: Vec::new(),
        about: Default::default(),
    });
    let ix = app.entries.len() - 1;
    app.reviews = in_review(&app.hub, &app.paths.root);
    // on the done notice in the stream, not over the composer
    let card = |app: &App| app.node(ix, false, false).to_json().to_string();
    let view = app.view();
    assert!(!view.regions()[1].unwrap().child_nodes().iter().any(|n| n.kind() == "questions"));
    let c = card(&app);
    assert!(c.contains(r#""text":"Approve""#) && c.contains(r#""text":"Send back""#) && !c.contains(r#""on":true"#), "{c}");
    // its owner works in the root: approving merges nothing, and the card says so
    assert!(c.contains(IN_ROOT), "{c}");
    // a static note: the welcome tip's role fades it in 1.65 s late, past reduced motion
    assert!(c.contains(r#""key":"in-root","role":"collab.setup.note""#), "{c}");
    // in a worktree of its own it does not
    let root = std::mem::replace(&mut app.agents[0].dir, app.paths.data.join("worktrees/alice"));
    assert!(!card(&app).contains("already in this directory"));
    app.agents[0].dir = root;
    assert!(app.boxed(&app.entries[ix]));
    app.input.set("/review 1 back ".into());
    app.refresh_review_draft();
    assert!(card(&app).contains(r#""on":true"#));
    // done again after it was sent back: the buttons move to the new notice
    app.posted(super::super::Posted {
        id: 10,
        author: crate::runtime::hub::SYSTEM.into(),
        kind: "done".into(),
        body: body.into(),
        mentions: Vec::new(),
        about: Default::default(),
    });
    assert!(!card(&app).contains("Approve"));
    assert!(app.node(app.entries.len() - 1, false, false).to_json().to_string().contains("Approve"));
    // a note is needed, as from a member
    app.submit("/review 1 back");
    assert!(app.entries.last().is_some_and(|e| e.text.contains("Write what to fix")));
    app.submit("/review 1 back the EOF case fails");
    assert_eq!(app.entries.last().map(|e| e.text.as_str()), Some("sent back task 1"));
    app.reviews = in_review(&app.hub, &app.paths.root);
    assert!(!card(&app).contains("Approve"));
    // a card while it waits for the person; reviewed, a work step
    assert!(!app.boxed(&app.entries[ix]));
    assert_eq!(numstat("80\t10\tsrc/tui/tsp.rs\n3\t1\tDESIGN.md\n"), ("tsp.rs +80 −10 · DESIGN.md +3 −1".into(), "2 files +83 −11".into()));
    // the Branch panel's head
    let st = "# branch.oid abc\n# branch.head master\n# branch.upstream origin/master\n# branch.ab +2 -1\n1 .M N... a\n? b\n";
    assert_eq!(checkout_state("master", st), "master · 2 ahead of origin/master, 1 behind · 2 files not committed");
    assert_eq!(checkout_state("master", "# branch.upstream origin/master\n# branch.ab +0 -0\n"), "master · even with origin/master");
    assert_eq!(checkout_state("master", "# branch.head master\n"), "master");
}

#[test]
fn web_handover_keeps_unpaired_parentheses_and_following_receipts() {
    let tail = "\n- accept: keep strings\nshot: fixture.png\n· 2m 18s · $0.42";
    for note in ["Fix parsing of `(` in strings", "Keep `)` and the rest of the line", "Keep `(`\n\n- A second line"] {
        let routed = format!("@alice finished task 1 at ab12cd3 ({note}); @bob reviews it once its check passes{tail}");
        let expected = format!("{note}\n- accept: keep strings\n· 2m 18s · $0.42");
        assert_eq!(handover_note(&routed, Some("bob")), expected);
        assert_eq!(handover_note(&routed, None), expected);
        let alone = format!("@alice finished task 1 at ab12cd3 ({note})\nshot: fixture.png\n· 2m 18s · $0.42");
        assert_eq!(handover_note(&alone, None), format!("{note}\n· 2m 18s · $0.42"));
    }
    let unrecognized = "@alice finished task 1 (Keep `(` with the rest\n- accept: keep strings\n· 2m 18s · $0.42";
    assert_eq!(handover_note(unrecognized, None), "Keep `(` with the rest\n- accept: keep strings\n· 2m 18s · $0.42");
}

#[test]
fn web_handover_uses_the_current_board_assignment() {
    let mut app = app();
    let human = app.opts.human.clone();
    app.submit("/task Preserve the fallback");
    let mut scratch = String::new();
    app.hub.write(|s| s.claim(1, "alice", &mut scratch)).unwrap();
    app.hub.write(|s| s.done(1, "alice", Some("c1"), Some(&human), &mut scratch)).unwrap();
    app.reviews = in_review(&app.hub, &app.paths.root);
    let body = "@alice finished task 1 at ab12cd3 (Kept the fallback (without changing the saved export).\n\n- Tested empty rows.); @bob reviews it once its check passes\n- accept: preserve the saved export\n· 2m 18s · $0.42";
    app.posted(super::super::Posted {
        id: 9,
        author: crate::runtime::hub::SYSTEM.into(),
        kind: "done".into(),
        body: body.into(),
        mentions: Vec::new(),
        about: crate::runtime::hub::About { whom: Some("bob".into()), ..crate::runtime::hub::About::of("alice", Some(1), Some("done.check")) },
    });
    let ix = app.entries.len() - 1;
    let card = |app: &App| app.node(ix, false, false).to_json().to_string();
    let tern = card(&app);
    assert!(!tern.contains("reviewState") && tern.contains("@alice finished task"));
    app.surface.browser = true;
    let yours = card(&app);
    for value in [
        "collab.view.review.handover",
        "Preserve the fallback",
        "Kept the fallback (without changing the saved export).",
        "Tested empty rows.",
        "2m 18s · $0.42 · ab12cd3",
        r#""reviewState":"yours""#,
    ] {
        assert!(yours.contains(value), "Missing {value}: {yours}");
    }
    assert!(!yours.contains("reviews it once"));
    assert!(!yours.contains(r#""reviewer":"bob""#));
    app.reviews[0].reviewer = Some("finch".into());
    let member = card(&app);
    assert!(member.contains(r#""reviewState":"review","reviewer":"finch""#), "{member}");
    app.reviews[0].reviewer = None;
    assert!(card(&app).contains(r#""reviewState":"review""#));
    assert!(!card(&app).contains("reviewer"));
    app.surface.browser = false;
    assert_eq!(tern, card(&app));
    app.surface.browser = true;
    app.reviews.clear();
    let old = card(&app);
    assert!(!old.contains("reviewState") && !old.contains("Approve") && old.contains("Kept the fallback"));
}

#[test]
fn a_task_only_the_person_can_review_waits_in_my_messages_with_its_buttons() {
    let mut app = app();
    app.tern = true;
    let human = app.opts.human.clone();
    app.submit("/task Lexer");
    let mut t = String::new();
    app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
    app.hub.write(|s| s.done(1, "alice", Some("x"), Some(&human), &mut t)).unwrap();
    let about = |step: &str| crate::runtime::hub::About { whom: Some(human.clone()), ..crate::runtime::hub::About::of("alice", Some(1), Some(step)) };
    let notice = |id: i64, kind: &str, body: &str, step: &str| super::super::Posted {
        id,
        author: crate::runtime::hub::SYSTEM.into(),
        kind: kind.into(),
        body: body.into(),
        mentions: vec![human.clone()],
        about: about(step),
    };
    app.posted(notice(9, "done", &format!("@alice finished task 1 (x); @{human} reviews it once its check passes"), "done.check"));
    let ix = app.entries.len() - 1;
    app.reviews = in_review(&app.hub, &app.paths.root);
    // in My messages at once, but unread only once its check passed
    assert!(app.inbox().iter().any(|r| r.0 == ix) && !app.unread.contains(&ix));
    app.posted(notice(10, "check", &format!("✓ task 1's check passed: @{human} reviews it"), "check.pass"));
    assert!(app.unread.contains(&ix));
    // read there, it has the stream card's Diff, Approve and Send back
    app.panel = Some((Panel::Inbox, 0));
    app.read(Some(ix));
    let sheet = app.view().regions()[2].expect("the layer").child_nodes()[0].to_json().to_string();
    assert!(sheet.contains(r#""text":"Diff""#) && sheet.contains(r#""text":"Approve""#) && sheet.contains(r#""text":"Send back""#), "{sheet}");
    // answered, it leaves My messages
    app.submit("/review 1 ok good");
    app.reviews = in_review(&app.hub, &app.paths.root);
    assert!(!app.inbox().iter().any(|r| r.0 == ix));
}

#[test]
fn task_verdicts_read_only_the_delivery_they_answer() {
    use crate::runtime::hub::{About, SYSTEM};
    for (tern, verdict, status) in [(true, "ok", "done"), (true, "back", "claimed"), (false, "ok", "done"), (false, "back", "claimed")] {
        let mut app = App::offline(&["alice"]);
        app.tern = tern;
        app.preview.quiet = true;
        let human = app.opts.human.clone();
        app.submit("/task Lexer");
        app.hub.write(|s| s.claim(1, "alice", &mut String::new())).unwrap();
        app.hub.write(|s| s.done_as(1, "alice", Some("Measured"), Some(&human), true, None, &mut String::new())).unwrap();
        let announce = |app: &mut App, author, kind, body: &str, about: About| {
            let id = app.hub.post_about(author, kind, body, &about).unwrap();
            app.posted(crate::app::Posted { id, author: author.into(), kind: kind.into(), body: body.into(), mentions: vec![human.clone()], about });
            app.entries.len() - 1
        };
        let about = |step| About { whom: Some(human.clone()), ..About::of("alice", Some(1), Some(step)) };
        let done = announce(&mut app, SYSTEM, "done", "@alice finished task 1 (no commit); you review it after its check", about("done.check"));
        let check = announce(&mut app, SYSTEM, "check", "Task 1's check passed", about("check.pass"));
        let other = announce(&mut app, "alice", "say", "The parser also needs a test.", About::default());
        assert_eq!(app.unread, [done, other]);
        app.unread.push(check); // If its linked check notice is also unread, read it with the delivery.
        app.submit("/review 1 back");
        assert_eq!(app.unread, [done, other, check]);
        if tern {
            app.on_msg(Msg::Review(1, verdict.into()));
            assert_eq!(app.unread, [done, other, check]);
            let text = format!("{}Reviewed the result.", app.input.text());
            app.on_msg(Msg::Send(text));
        } else {
            app.submit(&format!("/review 1 {verdict} Reviewed the result."));
        }
        assert_eq!(app.hub.write(|s| s.task(1)).unwrap().unwrap().0, status);
        draw_plan_posts(&mut app, 1);
        assert_eq!(app.unread, [other], "{tern} {verdict}");
        app.keep().unwrap();
        let post = app.entries[other].post;
        let mut resumed = App::offline(&["alice"]);
        std::mem::swap(&mut app.paths, &mut resumed.paths);
        resumed.hub = app.hub.clone();
        assert!(resumed.replay());
        assert_eq!(resumed.unread.iter().map(|&i| resumed.entries[i].post).collect::<Vec<_>>(), [post]);
    }
}

#[test]
fn review_drafts_keep_the_shown_target_and_do_not_send_on_click() {
    let mut app = App::offline(&["alice"]);
    app.tern = true;
    crate::runtime::server::plan(&app.hub, "alice", "Test the lexer").unwrap();
    let last = app.hub.read(|s| s.last_ids()).unwrap().0;
    let id = (1..=last).find(|&id| app.hub.read(|s| s.plan(id)).unwrap().is_some()).unwrap();
    for _ in 0..id {
        app.submit("/task Lexer");
    }
    let human = app.opts.human.clone();
    app.hub
        .write(|s| {
            s.claim(id, "alice", &mut String::new())?;
            s.done_as(id, "alice", Some("Measured"), Some(&human), true, None, &mut String::new())?;
            Ok::<_, stoolap::Error>(())
        })
        .unwrap();
    app.reviews = in_review(&app.hub, &app.paths.root);
    let dock = |app: &App| app.view().regions()[1].unwrap().to_json().to_string();
    let waits = |app: &App| app.hub.read(|s| s.plan(id)).unwrap().unwrap().1;
    let status = |app: &App| app.hub.read(|s| s.task(id)).unwrap().unwrap().0;

    app.tern = false;
    app.hub.write(|s| s.set_plan(id, "plan.review")).unwrap();
    let command = format!("/review {id} ok");
    app.handle(Ev::Paste(command.clone()));
    assert_eq!(app.review_hint().as_deref(), Some(format!("Press Enter to approve task {id}. You can add a note.").as_str()));
    app.hub.write(|s| s.set_plan(id, "plan.user")).unwrap();
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(app.input.text(), command);
    assert_eq!(status(&app), "review");
    assert_eq!(waits(&app), "plan.user");
    assert!(app.review_hint().is_none());

    app.input.clear();
    app.refresh_review_draft();
    app.tern = true;
    app.hub.write(|s| s.set_plan(id, "plan.review")).unwrap();
    app.on_msg(Msg::Edit(0, 0, format!("/review {id} ok"), 0, 0));
    assert!(dock(&app).contains(&format!("Press Enter to approve task {id}.")));
    app.hub.write(|s| s.set_plan(id, "plan.user")).unwrap();
    app.on_msg(Msg::Submit(None));
    assert_eq!(app.input.text(), format!("/review {id} ok"));
    assert_eq!(status(&app), "review");
    assert_eq!(waits(&app), "plan.user");
    assert!(!dock(&app).contains("Press Enter to approve"));

    app.on_msg(Msg::Review(id, "ok".into()));
    assert_eq!(app.input.text(), format!("/review task:{id} ok "));
    assert!(dock(&app).contains(&format!("Press Enter to approve task {id}.")));
    assert_eq!(status(&app), "review");
    app.hub.check_start(id, "fixture");
    app.on_msg(Msg::Submit(None));
    assert!(app.entries.last().is_some_and(|e| e.text.contains("check is still running")));
    assert_eq!(app.input.text(), format!("/review task:{id} ok "));
    app.hub.forget_check(id);
    app.on_msg(Msg::Submit(None));
    assert_eq!(status(&app), "done");
    assert_eq!(waits(&app), "plan.user");
    assert!(app.input.is_empty() && !dock(&app).contains("Press Enter to approve"));
    let mut recent = Vec::new();
    app.hub.read(|s| s.recent(1, &mut recent)).unwrap();
    assert!(recent[0].body.contains("(Lexer)\n"), "{}", recent[0].body);

    app.on_msg(Msg::Edit(0, 0, format!("/review {id} ok"), 0, 0));
    assert!(dock(&app).contains(&format!("Press Enter to approve plan {id}.")));
    app.on_msg(Msg::ComposerSend(app.input.text().to_owned(), None));
    assert_eq!(waits(&app), "plan.approved");
    app.hub.read(|s| s.recent(1, &mut recent)).unwrap();
    assert!(recent[0].body.starts_with(&format!("@alice re://{id} approved.\n\n")), "{}", recent[0].body);

    for text in ["/review ok", "/review 999 ok"] {
        let len = app.input.text().len();
        app.on_msg(Msg::Edit(0, len, text.into(), 0, len));
        assert!(!dock(&app).contains("Press Enter to approve"));
        app.on_msg(Msg::Submit(None));
        assert_eq!(app.input.text(), text);
    }
}

#[test]
fn task_review_keeps_the_inbox_and_its_reply_after_the_verdict_note() {
    for (tern, from_diff, verdict, status) in
        [(true, false, "ok", "done"), (true, true, "back", "claimed"), (false, true, "ok", "done"), (false, true, "back", "claimed")]
    {
        let mut app = App::offline(&["alice"]);
        app.tern = tern;
        app.preview.quiet = true;
        let human = app.opts.human.clone();
        app.submit("/task Lexer");
        app.hub.write(|s| s.claim(1, "alice", &mut String::new())).unwrap();
        app.hub.write(|s| s.done_as(1, "alice", Some("Measured"), Some(&human), true, None, &mut String::new())).unwrap();
        app.reviews = in_review(&app.hub, &app.paths.root);
        let conversation = app.entry("alice", None, Kind::Post { to_me: true }, "The lexer now has spans".into(), "The lexer now has spans".into());
        app.input.set("group draft".into());
        app.on_msg(Msg::Inbox);
        app.read(Some(conversation));
        let reply = "conversation draft\n".repeat(8);
        app.handle(Ev::Paste(reply.clone()));
        let reply_mark = app.input.text().to_owned();
        assert!(reply_mark.starts_with("[Pasted text"));
        let choose = |app: &mut App| {
            if from_diff {
                app.on_msg(Msg::Diff(1));
                assert!(matches!(app.panel, Some((Panel::Diff, _))) && app.keeps_inbox_open());
            }
            if tern {
                app.on_msg(Msg::Review(1, verdict.into()));
            } else {
                app.key(KeyEvent::from(KeyCode::Char(if verdict == "ok" { 'a' } else { 'b' })));
            }
        };
        choose(&mut app);
        assert!(app.panel.is_none() && app.keeps_inbox_open());
        assert_eq!(app.hub.read(|s| s.task(1)).unwrap().unwrap().0, "review");
        app.key(KeyEvent::from(KeyCode::Esc));
        assert!(matches!(app.panel, Some((Panel::Inbox, _))) && app.input.text() == reply_mark);
        choose(&mut app);
        if verdict == "back" {
            let draft = app.input.text().to_owned();
            app.submit_input(false);
            assert!(app.panel.is_none() && app.task_verdict_open());
            assert_eq!(app.input.text(), draft);
            app.input.insert_str("Reviewed the delivery.");
        }
        if tern {
            app.on_msg(Msg::ComposerSend(app.input.text().to_owned(), None));
        } else {
            app.key(KeyEvent::from(KeyCode::Enter));
        }
        assert_eq!(app.hub.write(|s| s.task(1)).unwrap().unwrap().0, status);
        assert!(matches!(app.panel, Some((Panel::Inbox, _))));
        assert_eq!(app.reading, Some(conversation));
        assert_eq!(app.input.text(), reply_mark);
        assert_eq!(app.prepare_input(app.input.text()), reply);
        app.read(None);
        assert_eq!(app.input.text(), "group draft");
    }
}

#[test]
fn a_task_in_the_persons_review_keeps_a_button_to_its_diff_over_the_composer() {
    let mut app = app();
    app.tern = true;
    let human = app.opts.human.clone();
    app.submit("/task Lexer");
    app.submit("/task Parser");
    let mut t = String::new();
    app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
    app.hub.write(|s| s.done(1, "alice", Some("x"), Some(&human), &mut t)).unwrap();
    app.hub.write(|s| s.claim(2, "alice", &mut t)).unwrap();
    app.hub.write(|s| s.done(2, "alice", Some("y"), Some("bob"), &mut t)).unwrap();
    let dock = |app: &App| app.view().regions()[1].unwrap().to_json().to_string();
    // read before git has: no button that opens nothing
    assert!(!dock(&app).contains("Review task"));
    app.reviews = in_review(&app.hub, &app.paths.root);
    // with no done notice in view: only the person's task, not bob's
    let d = dock(&app);
    assert!(d.contains(r#""text":"Review task 1""#) && !d.contains("Review task 2"), "{d}");
    // one click: its Diff, with Approve and Send back
    app.on_msg(Msg::Diff(1));
    assert!(matches!(app.panel, Some((Panel::Diff, _))));
    assert!(app.diff_panel().unwrap().to_json().to_string().contains(r#""text":"Approve""#));
    // Approve there: the composer holds the verdict, the person writes
    // only the note
    app.on_msg(Msg::Review(1, "ok".into()));
    assert!(app.panel.is_none() && app.input.text() == "/review task:1 ok ");
    let sent = format!("{}good", app.input.text());
    app.submit(&sent);
    assert_eq!(app.hub.write(|s| s.task(1)).unwrap().map(|t| t.0), Some("done".into()));
    // reviewed, the button goes
    app.reviews = in_review(&app.hub, &app.paths.root);
    assert!(!dock(&app).contains("Review task"));
}

/// What the review row costs each frame on an eight-task board, with no
/// review waiting (REVIEWS=0) or the person's one (REVIEWS=1); ITER calls.
/// Run alone:
/// REVIEWS=1 ITER=200000 cargo test --release review_row_cost -- --ignored --nocapture
#[test]
#[ignore]
fn review_row_cost() {
    let mut app = app();
    let human = app.opts.human.clone();
    let mut t = String::new();
    for i in 1..=8 {
        app.submit(&format!("/task Task {i}"));
    }
    for i in 1..=4 {
        app.hub.write(|s| s.claim(i, "alice", &mut t)).unwrap();
    }
    app.hub.write(|s| s.done(1, "alice", Some("x"), Some(&human), &mut t)).unwrap();
    if std::env::var("REVIEWS").as_deref() == Ok("1") {
        app.reviews = in_review(&app.hub, &app.paths.root);
        assert_eq!(app.reviews.len(), 1);
    }
    let mut board = String::new();
    let _ = app.hub.board(&mut board);
    let n: u32 = std::env::var("ITER").ok().and_then(|n| n.parse().ok()).unwrap_or(200_000);
    let (allocs, bytes) = (crate::ALLOCS.load(std::sync::atomic::Ordering::Relaxed), crate::ALLOC_BYTES.load(std::sync::atomic::Ordering::Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        std::hint::black_box(app.review_row(std::hint::black_box(&board)));
    }
    let took = start.elapsed() / n.max(1);
    let allocs = (crate::ALLOCS.load(std::sync::atomic::Ordering::Relaxed) - allocs) / u64::from(n.max(1));
    let bytes = (crate::ALLOC_BYTES.load(std::sync::atomic::Ordering::Relaxed) - bytes) / u64::from(n.max(1));
    println!("reviews {}: {took:?}, {allocs} allocations, {bytes} bytes allocated per frame", app.reviews.len());
}

#[test]
fn a_branch_row_says_how_long_ago_short_and_a_title_without_whose() {
    let ages: Vec<_> = [-5, 30, 300, 7200, 3 * 86_400, 30 * 86_400].into_iter().map(short_age).collect();
    assert_eq!(ages, ["now", "now", "5m", "2h", "3d", "4w"]);
    assert_eq!(pr_title("Lexer: numbers (ann)", "ann"), "Lexer: numbers");
    assert_eq!(pr_title("Lexer (bob)", "ann"), "Lexer (bob)");
}

#[test]
fn a_repository_diff_keeps_markers_but_not_credentials() {
    let out = "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1 +1,4 @@\n-ghp_0123456789abcdef\n+-----BEGIN PRIVATE KEY-----\n+private key body fixture\n+-----END PRIVATE KEY-----\n+safe\n";
    let files = split_diff(out);
    assert_eq!(files[0].2, "+4 −1");
    assert_eq!(files[0].1.lines().count(), out.lines().count());
    assert!(files[0].1.contains("-ghp_…[secret]\n") && files[0].1.contains("+…[secret]\n"), "{:?}", files[0]);
    assert!(files[0].1.ends_with("+-----END PRIVATE KEY-----\n+safe\n"));
    assert!(!files[0].1.contains("fixture"));
}

#[test]
fn the_diff_panel_shows_a_file_at_a_time_and_the_verdict_buttons() {
    let out = "diff --git a/src/lex.rs b/src/lex.rs\nindex 1..2 100644\n--- a/src/lex.rs\n+++ b/src/lex.rs\n@@ -1,2 +1,2 @@\n-let a = 1;\n+let a = 2;\n+let b = 3;\ndiff --git a/README.md b/README.md\n--- a/README.md\n+++ b/README.md\n@@ -1,2 +1 @@\n-old\n---\n";
    let files = split_diff(out);
    let heads: Vec<_> = files.iter().map(|(p, _, n)| (p.as_str(), n.as_str())).collect();
    assert_eq!(heads, [("src/lex.rs", "+2 −1"), ("README.md", "+0 −2")]);
    assert!(files[0].1.starts_with("diff --git a/src/lex.rs") && files[0].1.ends_with("+let b = 3;\n"));
    let mut app = app();
    // a task not in review: nothing opens
    app.open_diff(1);
    assert!(app.panel.is_none());
    app.diff = Some((Some(1), "task 1".into(), files, 1));
    let p = app.diff_panel().unwrap().to_json().to_string();
    assert!(p.contains(r#""head":"task 1 · 2 files""#) && p.contains(r#""label":"lex.rs""#) && p.contains(r#""detail":"src""#), "{p}");
    // a task's file as its lines, a note a click away; a commit's as a diff
    assert!(p.contains(r#""role":"omp.review.diff""#) && p.contains(r#"{"t":"old","s":"mono"}"#) && !p.contains(r#""t":"let a = 2;""#), "{p}");
    // the full id, as the list matches it
    assert!(p.contains(r#""selected":"layer.diff.body.split.files.1""#));
    assert!(p.contains(r#""text":"Approve""#) && p.contains(r#""text":"Send back""#));
    app.diff.as_mut().unwrap().0 = None;
    let p = app.diff_panel().unwrap().to_json().to_string();
    assert!(p.contains(r#""path":"README.md""#) && !p.contains("omp.review.diff") && !p.contains("Approve"));
    // as in Branch, a narrow window puts the files over the diff
    let dir = |app: &App| keyed(keyed(&app.diff_panel().unwrap().to_json(), "body"), "split")["p"]["dir"].clone();
    app.surface.cols = 150;
    assert_eq!(dir(&app), "row");
    app.surface.cols = 47;
    assert_eq!(dir(&app), "col");
}

#[test]
fn notes_on_a_tasks_lines_go_with_its_review() {
    let rows = patch_rows("diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -3,3 +3,3 @@ fn f\n keep\n-old\n+new\n\\ No newline at end of file\n");
    assert_eq!(
        rows,
        [('@', None, "@@ -3,3 +3,3 @@ fn f".to_owned()), (' ', Some(3), "keep".to_owned()), ('-', Some(4), "old".to_owned()), ('+', Some(4), "new".to_owned())]
    );
    let mut app = app();
    app.submit("/task Lexer");
    let mut t = String::new();
    app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
    app.hub.write(|s| s.done(1, "alice", Some("x"), Some("bob"), &mut t)).unwrap();
    let out = "diff --git a/src/lex.rs b/src/lex.rs\n--- a/src/lex.rs\n+++ b/src/lex.rs\n@@ -10,2 +10,2 @@\n-let a = 1;\n+let a = 2;\n let b = 3;\n";
    app.diff = Some((Some(1), "task 1".into(), split_diff(out), 0));
    app.panel = Some((Panel::Diff, 0));
    app.input.set("my draft".into());
    // a hunk's head takes no note
    app.note_on(0);
    assert!(app.noting.is_none());
    // nor a task no longer in review: its /review would drop the note
    app.note_on(2);
    app.input.set("lost".into());
    app.add_note();
    assert!(app.notes.is_empty() && app.input.text() == "my draft");
    app.reviews = in_review(&app.hub, &app.paths.root);
    // a line picked: its field opens, the keys write there, Enter adds it
    app.note_on(2);
    assert_eq!(app.input.text(), "");
    let p = app.diff_panel().unwrap().to_json().to_string();
    assert!(
        p.contains(r#""placeholder":"A note on src/lex.rs:10: Enter adds it, Esc drops it""#) && p.contains(r#""selected":"layer.diff.body.split.lines.l2""#),
        "{p}"
    );
    for c in "2 breaks the tests".chars() {
        app.key(KeyEvent::from(KeyCode::Char(c)));
    }
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!((app.input.text(), app.noting.is_none(), app.panel.is_some()), ("my draft", true, true));
    // one on a line taken out says so; Esc drops a note
    app.note_on(1);
    app.input.set("why 1?".into());
    app.add_note();
    app.note_on(3);
    app.input.set("not this".into());
    app.key(KeyEvent::from(KeyCode::Esc));
    assert_eq!((app.input.text(), app.notes.len(), app.panel.is_some()), ("my draft", 2, true));
    // under their lines, and counted on the verdict's buttons
    let p = app.diff_panel().unwrap().to_json().to_string();
    assert!(p.contains(r#""label":"2 breaks the tests""#) && p.contains(r#""text":"Send back · 2 notes""#), "{p}");
    // the review sends them as what to fix, then they are gone
    app.submit("/review 1 back two things");
    assert_eq!(app.entries.last().map(|e| e.text.as_str()), Some("sent back task 1"));
    let mut recent = Vec::new();
    app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
    let text = &recent[0].body;
    assert!(text.contains("two things\n- src/lex.rs:10 2 breaks the tests\n- src/lex.rs:10 (a line taken out) why 1?"), "{text}");
    assert!(app.notes.is_empty());
    // done again at another commit: the notes on the old one's lines go
    let note = |commit: &str| super::super::DiffNote { task: 1, commit: commit.into(), path: "a".into(), row: 1, at: "a:1".into(), text: "x".into() };
    app.notes = vec![note("c1"), note("c2")];
    app.reviews = vec![TaskReview { id: 1, commit: "c2".into(), ..TaskReview::default() }];
    app.open_diff(1);
    assert_eq!(app.notes, [note("c2")]);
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

#[test]
fn a_plan_is_noted_line_by_line_and_answered_in_one_post() {
    let body = "Two parts:\n\n1. the lexer\n```\nfn lex()\n\n```\n2. the parser";
    assert_eq!(plan_rows(body), ["Two parts:", "1. the lexer", "```\nfn lex()\n\n```", "2. the parser"]);
    let mut app = app();
    app.tern = true;
    let plan = app.entry("bob", None, Kind::Post { to_me: true }, format!("[plan] @robin {body}"), body.into());
    app.entries[plan].post = 7;
    app.review.formal_plans.insert(7, true);
    let finding = app.entry("bob", None, Kind::Post { to_me: false }, "[finding] x".into(), "x".into());
    app.entries[finding].post = 8;
    // only a plan's card has Review
    let has = |app: &App, i| app.node(i, false, false).to_json().to_string().contains(r#""text":"Review""#);
    assert!(has(&app, plan) && !has(&app, finding));
    // read in My messages it has Review too, a finding not
    let sheet = |app: &mut App, i| {
        app.panel = Some((Panel::Inbox, 0));
        app.reading = Some(i);
        app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string()
    };
    assert!(sheet(&mut app, plan).contains(r#""text":"Review""#));
    assert!(!sheet(&mut app, finding).contains(r#""text":"Review""#));
    app.panel = None;
    app.reading = None;
    app.input.set("my draft".into());
    app.open_plan(plan);
    assert!(app.panel == Some((Panel::Plan, 0)));
    // the props of the panel's node keyed `key`, and its step line
    fn find(n: &serde_json::Value, key: &str) -> Option<serde_json::Value> {
        if n["p"]["key"] == key {
            return Some(n["p"].clone());
        }
        n["c"].as_array()?.iter().find_map(|c| find(c, key))
    }
    let panel = |app: &App| app.plan_panel().unwrap().to_json();
    let back = |app: &App| find(&panel(app), &format!("back{}", app.entries[plan].post)).unwrap()["disabled"].clone();
    assert!(panel(&app).to_string().contains("Approve to go on · Send back to say why not · a click on a line notes it (optional)"));
    assert_eq!(back(&app), serde_json::json!(false));
    // Send back: one field under the plan, no line picked; empty, its
    // button is off and it sends nothing
    app.plan_verdict(false);
    let p = panel(&app).to_string();
    assert!(p.contains(r#""placeholder":"Why it goes back: Enter sends it back, Esc cancels""#) && !p.contains(r#""selected""#), "{p}");
    assert!(p.contains("Write why it goes back, then Send back · Esc cancels"), "{p}");
    assert_eq!((back(&app), app.input.text()), (serde_json::json!(true), ""));
    app.key(KeyEvent::from(KeyCode::Enter));
    assert!(app.plan.is_some() && app.noting.is_some());
    // text in it turns the button on; Esc gives up, the draft back
    app.input.set("smaller".into());
    assert_eq!(back(&app), serde_json::json!(false));
    app.key(KeyEvent::from(KeyCode::Esc));
    assert_eq!((app.input.text(), app.noting.is_none(), app.panel.is_some()), ("my draft", true, true));
    // a row clicked: its field, Enter adds the note; in row order
    app.note_at(3);
    assert_eq!(app.input.text(), "");
    let p = app.plan_panel().unwrap().to_json().to_string();
    assert!(p.contains(r#""placeholder":"A note on line 4: Enter adds it, Esc drops it""#) && p.contains(r#""selected":"layer.plan.body.lines.l3""#), "{p}");
    app.input.set("after the lexer's tests".into());
    app.key(KeyEvent::from(KeyCode::Enter));
    app.note_at(2);
    app.input.set("keep it small".into());
    app.key(KeyEvent::from(KeyCode::Enter));
    app.note_at(0);
    app.input.set("not this".into());
    app.key(KeyEvent::from(KeyCode::Esc));
    assert_eq!((app.input.text(), app.panel.is_some()), ("my draft", true));
    let p = app.plan_panel().unwrap().to_json().to_string();
    assert!(p.contains("keep it small") && p.contains(r#""text":"Send back · 2 notes""#), "{p}");
    // Send back with the lines' notes: on with the field empty; a line
    // clicked meanwhile keeps the field's text, shown first, and Send
    // back brings it into the field again
    app.plan_verdict(false);
    assert_eq!(back(&app), serde_json::json!(false));
    app.input.set("split it".into());
    app.note_at(1);
    assert!(panel(&app).to_string().contains("split it"));
    app.key(KeyEvent::from(KeyCode::Esc));
    app.plan_verdict(false);
    assert_eq!(app.input.text(), "split it");
    // Enter sends one post to its author: the field's text, then each
    // noted row quoted above its note
    let now = Instant::now();
    drop(app.view_at(now));
    app.key_at(KeyEvent::from(KeyCode::Enter), now + Duration::from_millis(300));
    let mut recent = Vec::new();
    app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
    assert_eq!(recent[0].body, "@bob re://7\n\nsplit it\n\n> ```\n> fn lex()\n> \n> ```\nkeep it small\n\n> 2. the parser\nafter the lexer's tests");
    assert!(app.plan.is_none() && app.panel.is_none() && app.input.text() == "my draft");
    // the field's text alone sends it back, no line noted
    app.open_plan(plan);
    app.plan_verdict(false);
    app.input.set("too big".into());
    app.plan_verdict(false);
    recent.clear();
    app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
    assert_eq!(recent[0].body, "@bob re://7\n\ntoo big");
    assert_eq!(app.input.text(), "my draft");
    // Approve with none
    app.open_plan(plan);
    app.plan_verdict(true);
    recent.clear();
    app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
    assert_eq!(recent[0].body, "@bob re://7 approved.");
    // a note written but not added goes with the verdict
    app.open_plan(plan);
    app.note_at(0);
    app.input.set("why two".into());
    app.plan_verdict(true);
    recent.clear();
    app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
    assert_eq!(recent[0].body, "@bob re://7 approved, with notes:\n\n> Two parts:\nwhy two");
    assert_eq!(app.input.text(), "my draft");
}

#[test]
fn a_plan_waiting_for_the_person_is_approved_from_its_notice_in_my_messages() {
    let mut app = app();
    app.tern = true;
    let plan = app.entry("bob", None, Kind::Post { to_me: true }, "[plan] @robin 1. the lexer".into(), "1. the lexer".into());
    app.entries[plan].post = 7;
    let text = "@robin re://7 bob's plan #7 waits for your approval: Approve on it, Review to note its rows";
    let notice = app.entry("alice", None, Kind::Post { to_me: true }, format!("[review] {text}"), text.into());
    app.entries[notice].post = 8;
    // Only the formal notice enables the verdict, on both rows.
    let about = crate::store::About { step: Some(crate::runtime::server::PLAN_WAITS.into()), ..Default::default() };
    assert_eq!(app.plan_waits(text, &about), Some(plan));
    let card = |app: &App, i| app.node(i, false, false).to_json().to_string();
    for i in [plan, notice] {
        let c = card(&app, i);
        assert!(c.contains(r#""allow":"Approve""#) && c.contains(r#""text":"Review""#), "{c}");
    }
    // read in My messages, the notice comes with the plan above it
    app.input.set("group draft".into());
    app.panel = Some((Panel::Inbox, 0));
    app.read(Some(notice));
    app.input.set("conversation draft".into());
    let sheet = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
    assert!(sheet.contains("1. the lexer") && sheet.matches(r#""allow":"Approve""#).count() == 2, "{sheet}");
    // Approve answers it at once, and is gone once answered
    app.on_msg(Msg::PlanApprove(app.entries[plan].serial));
    let mut recent = Vec::new();
    app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
    assert_eq!(recent[0].body, "@bob re://7 approved.");
    app.read_plan_verdict(7);
    let c = card(&app, notice);
    assert!(!c.contains(r#""allow":"Approve""#) && c.contains(r#""text":"Review""#), "{c}");
    assert!(app.panel == Some((Panel::Inbox, 0)));
    assert_eq!(app.reading, Some(notice));
    assert_eq!(app.input.text(), "conversation draft");
    app.on_msg(Msg::Read(None));
    assert_eq!(app.reading, None);
    assert_eq!(app.input.text(), "group draft");
}

#[test]
fn plan_review_returns_to_the_inbox_after_a_verdict_notes_or_close() {
    for action in ["approve", "back", "notes", "close", "leave", "switch"] {
        let mut app = app();
        app.tern = true;
        let plan = app.entry("bob", None, Kind::Post { to_me: true }, "[plan] Read empty input".into(), "Read empty input".into());
        app.entries[plan].post = 7;
        app.review.formal_plans.insert(7, action != "notes");
        app.input.set("group draft".into());
        app.on_msg(Msg::Inbox);
        app.read(Some(plan));
        app.input.set("conversation draft".into());
        app.on_msg(Msg::Plan(plan));
        assert!(app.keeps_inbox_open());
        assert_eq!(app.reading, Some(plan));
        let before = app.hub.write(|s| s.last_ids()).unwrap().0;
        match action {
            "approve" => {
                app.on_msg(Msg::PlanVerdict(7, true));
            }
            "back" => {
                app.on_msg(Msg::PlanVerdict(7, false));
                assert!(matches!(app.panel, Some((Panel::Plan, _))) && app.keeps_inbox_open());
                app.on_msg(Msg::PlanSendBack(7, "Add an EOF test".into()));
            }
            "notes" => {
                app.on_msg(Msg::PlanLine(0));
                app.input.set("Try an empty file".into());
                app.add_note();
                app.on_msg(Msg::PlanNotes);
            }
            "close" => {
                app.on_msg(Msg::PlanLine(0));
                app.input.set("Unsent plan note".into());
                app.on_msg(Msg::ClosePanel);
            }
            "leave" | "switch" => {
                app.on_msg(if action == "leave" { Msg::Inbox } else { Msg::Keys });
                if action == "leave" {
                    app.on_msg(Msg::Inbox);
                }
                app.on_msg(Msg::Plan(plan));
                app.on_msg(Msg::PlanVerdict(7, true));
                assert!(app.panel.is_none(), "{action}");
                assert_eq!(app.reading, None, "{action}");
                assert_eq!(app.input.text(), "group draft", "{action}");
                continue;
            }
            _ => unreachable!(),
        }
        assert!(matches!(app.panel, Some((Panel::Inbox, _))), "{action}");
        assert_eq!(app.reading, Some(plan), "{action}");
        assert_eq!(app.input.text(), "conversation draft", "{action}");
        assert_eq!(app.hub.write(|s| s.last_ids()).unwrap().0 > before, action != "close", "{action}");
        app.on_msg(Msg::Read(None));
        assert_eq!(app.input.text(), "group draft", "{action}");
    }
}

#[test]
fn tern_review_keeps_the_reply_out_of_the_dock_and_esc_returns_to_it() {
    for panel in [Panel::Plan, Panel::Diff] {
        let mut app = app();
        app.tern = true;
        let message = app.entry("bob", None, Kind::Post { to_me: true }, "[plan] Read empty input".into(), "Read empty input".into());
        app.reviews.push(TaskReview { id: 1, commit: "HEAD".into(), ..TaskReview::default() });
        app.input.set("group draft".into());
        app.on_msg(Msg::Inbox);
        app.read(Some(message));
        app.input.set("conversation draft".into());
        app.input.select_all();
        app.on_msg(if panel == Panel::Plan { Msg::Plan(message) } else { Msg::Diff(1) });
        assert!(app.panel == Some((panel, 0)));

        let dock = app.view().regions()[1].unwrap().to_json().to_string();
        let leaked = dock.contains("conversation draft") || dock.contains("group draft");
        let before = app.hub.write(|s| s.last_ids()).unwrap().0;
        app.on_msg(Msg::Submit(None));
        app.on_msg(Msg::ComposerSend("stale group editor".into(), None));
        assert_eq!(app.hub.write(|s| s.last_ids()).unwrap().0, before);
        assert!(!leaked);

        app.tern_key(KeyEvent::from(KeyCode::Esc));
        assert!(app.panel == Some((Panel::Inbox, 0)));
        assert_eq!(app.reading, Some(message));
        assert_eq!(app.input.text(), "conversation draft");
        assert!(app.input.all());
        app.on_msg(Msg::Read(None));
        assert_eq!(app.input.text(), "group draft");
    }
}

#[test]
fn a_trimmed_plan_returns_to_the_inbox_list_instead_of_another_post() {
    let mut app = app();
    app.tern = true;
    let plan = app.entry("bob", None, Kind::Post { to_me: true }, "[plan] Read empty input".into(), "Read empty input".into());
    let other = app.entry("ann", None, Kind::Post { to_me: true }, "Unrelated message".into(), "Unrelated message".into());
    app.input.set("group draft".into());
    app.on_msg(Msg::Inbox);
    app.read(Some(plan));
    app.on_msg(Msg::Plan(plan));
    let other_serial = app.entries[other].serial;
    app.drop_oldest(plan + 1);
    assert!(matches!(app.panel, Some((Panel::Inbox, _))));
    assert_eq!(app.entries[0].serial, other_serial);
    assert_eq!(app.reading, None);
    assert_eq!(app.input.text(), "group draft");
}

/// What plans among members cost a frame: tern's view of a stream of 50,
/// none for the person, each a long body. Run alone:
/// cargo test --release plan_cards_cost -- --ignored --nocapture
#[test]
#[ignore]
fn plan_cards_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = app();
    app.tern = true;
    let body = format!("@bob fix it first, then {}", "the lexer's spans `as byte offsets` and \"the parser\". ".repeat(40));
    for post in 1..=50 {
        let i = app.entry(if post % 2 == 0 { "ann" } else { "fable" }, None, Kind::Post { to_me: false }, format!("[plan] {body}"), body.clone());
        app.entries[i].post = post;
    }
    let n: u64 = 500;
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        drop(std::hint::black_box(app.view()));
    }
    let took = start.elapsed() / n as u32;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n, (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n);
    println!("50 plans: {allocs} allocations, {bytes} bytes, {took:?} per frame");
}

#[test]
fn a_post_of_another_kind_heads_its_own_message() {
    let mut app = app();
    app.tern = true;
    for (post, text) in [(4, "[plan] the parts"), (5, "[plan] one more"), (6, "[design] the wire format")] {
        let i = app.entry("ann", None, Kind::Post { to_me: false }, text.into(), text.into());
        app.entries[i].post = post;
    }
    let view = app.view();
    let said: Vec<_> = view.regions()[0].unwrap().child_nodes().iter().filter(|n| n.kind() == "message").map(|n| n.props()["continued"].clone()).collect();
    // a plan after a plan continues it; the design after them shows its kind
    assert_eq!(said, [false, true, false]);
}

#[test]
fn only_a_waiting_plan_offers_a_verdict_in_the_stream_and_inbox() {
    let mut app = app();
    let mine = app.entry("robin", None, Kind::Mine, "split the parser?".into(), "split the parser?".into());
    app.entries[mine].post = 3;
    let mut plan = |who: &str, text: &str, post: i64| {
        let i = app.entry(who, None, Kind::Post { to_me: false }, format!("[plan] {text}"), text.into());
        app.entries[i].post = post;
        i
    };
    // one among members, one that names the person, one that answers
    // theirs, one from plan mode that waits for them
    let (team, named, answer, waits) =
        (plan("fable", "@opus fix 921 first", 4), plan("fable", "@robin two kinds", 5), plan("fable", "re://3 two parts", 6), plan("bob", "1. the lexer", 7));
    // the person's name as an example in code names no one
    let example = plan("fable", "@opus use `@robin` in the test", 8);
    app.review.formal_plans.insert(7, true);
    let card = |app: &App, i| app.node(i, false, false).to_json().to_string();
    app.tern = true;
    for i in [team, example] {
        assert!(!card(&app, i).contains(r#""text":"Review""#), "{}", card(&app, i));
    }
    for i in [named, answer, waits] {
        assert!(card(&app, i).contains(r#""text":"Review""#), "{}", card(&app, i));
    }
    for i in [named, answer, waits] {
        let waiting = i == waits;
        let c = card(&app, i);
        assert_eq!(c.contains("Approve"), waiting, "{c}");
        assert_eq!(c.contains("Send back"), waiting, "{c}");
        app.panel = Some((Panel::Inbox, 0));
        app.reading = Some(i);
        let sheet = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
        assert!(sheet.contains(r#""text":"Review""#), "{sheet}");
        assert_eq!(sheet.contains("Approve"), waiting, "{sheet}");
        assert_eq!(sheet.contains("Send back"), waiting, "{sheet}");
    }
    app.panel = None;
    app.reading = None;
    // the terminal's Review under each, the same
    app.tern = false;
    let app = TerminalApp::new(app);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = crate::tui::buffer_text(term.backend().buffer(), false);
    assert!(s.contains("fix 921 first") && s.contains("in the test"), "{s}");
    assert_eq!(s.matches(" Review   approve it, or send it back").count(), 1, "{s}");
    assert_eq!(s.matches(" Review   add notes to the plan").count(), 2, "{s}");
}

#[test]
fn a_plan_not_waiting_for_the_person_accepts_notes_but_not_a_verdict() {
    let mut app = TerminalApp::new(app());
    app.tern = true;
    let about = crate::store::About { step: Some("plan.review".into()), whom: Some("bob".into()), ..Default::default() };
    let id = app.hub.post_about("alice", "plan", "Test the lexer.", &about).unwrap();
    let plan = app.entry("alice", None, Kind::Post { to_me: true }, "[plan] @robin Test the lexer.".into(), "Test the lexer.".into());
    app.entries[plan].post = id;
    let serial = app.entries[plan].serial;
    app.on_msg(Msg::PlanApprove(serial));
    app.on_msg(Msg::PlanBack(serial));
    assert!(app.panel.is_none());

    app.open_plan(plan);
    let panel = app.plan_panel().unwrap().to_json().to_string();
    assert!(panel.contains("Send notes") && !panel.contains("Approve") && !panel.contains("Send back"), "{panel}");
    app.on_msg(Msg::PlanNotes);
    assert_eq!(app.hub.write(|s| s.last_ids()).unwrap().0, id);
    app.note_at(0);
    app.input.set("Include empty input.".into());
    app.add_note();

    app.tern = false;
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 28)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let text = crate::tui::buffer_text(term.backend().buffer(), false);
    assert!(text.contains("s Send notes · 1 note") && !text.contains("approve") && !text.contains("send back"), "{text}");
    for key in ['a', 'b'] {
        app.key(KeyEvent::from(KeyCode::Char(key)));
    }
    assert!(app.noting.is_none());
    assert_eq!(app.hub.write(|s| s.last_ids()).unwrap().0, id);
    app.key(KeyEvent::from(KeyCode::Char('s')));
    let mut recent = Vec::new();
    app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
    assert_eq!(recent[0].body, format!("@alice re://{id}\n\n> Test the lexer.\nInclude empty input."));
    assert_eq!(app.hub.write(|s| s.plan(id)).unwrap().unwrap().1, "plan.review");
}

#[test]
fn a_plan_approved_already_is_not_approved_again() {
    // in a Windows trial: the plan, approved and carried
    // out, took a second approval from its card
    let mut app = app();
    app.tern = true;
    crate::runtime::server::plan(&app.hub, "alice", "1. the lexer").unwrap();
    let last = app.hub.write(|s| s.last_ids()).unwrap().0;
    let id = (1..=last).rev().find(|&id| app.hub.write(|s| s.plan(id)).unwrap().is_some()).unwrap();
    assert_eq!(app.plan_settled(id, true), Some(true));
    let before = app.hub.write(|s| s.last_ids()).unwrap().0;
    // its card, with no answer of the person's in the stream to hide Approve
    let plan = app.entry("alice", None, Kind::Post { to_me: false }, "[plan] 1. the lexer".into(), "1. the lexer".into());
    app.entries[plan].post = id;
    app.review.formal_plans.insert(id, true);
    app.on_msg(Msg::PlanApprove(app.entries[plan].serial));
    assert_eq!(app.hub.write(|s| s.last_ids()).unwrap().0, before, "approved again");
    assert!(app.panel.is_none());
    assert!(app.entries.iter().any(|e| e.text == format!("plan #{id} is approved already: @alice left plan mode with it")));
    app.on_msg(Msg::Inbox);
    app.read(Some(plan));
    app.on_msg(Msg::PlanApprove(app.entries[plan].serial));
    assert!(matches!(app.panel, Some((Panel::Inbox, _))));
    assert_eq!(app.reading, Some(plan));
    assert_eq!(app.hub.write(|s| s.last_ids()).unwrap().0, before);
}

#[test]
fn a_plan_waiting_for_the_person_is_tern_s_approval_card_and_status() {
    let mut app = app();
    app.tern = true;
    let plan = app.entry("bob", None, Kind::Post { to_me: true }, "[plan] 1. the lexer".into(), "1. the lexer".into());
    app.entries[plan].post = 7;
    let ask = |app: &App| app.node(plan, false, false).to_json().to_string();
    // for the person by a mention alone, it does not wait for them:
    // sent back by its reviewer it would wait forever
    assert!(!ask(&app).contains(r#""status":"ask""#) && !app.plan_waiting(plan));
    // collab's plan.user notice: tern's ask card on it, Approve and
    // Send back, Review beside it
    app.review.formal_plans.insert(7, true);
    let c = ask(&app);
    assert!(c.contains(r#""status":"ask""#) && c.contains(r#""allow":"Approve""#) && c.contains(r#""deny":"Send back""#), "{c}");
    assert!(c.contains(r#""text":"Review""#), "{c}");
    // its Send back opens the plan with the field for why, the keys in it
    let fx = app.on_msg(Msg::PlanBack(app.entries[plan].serial));
    assert!(app.panel == Some((Panel::Plan, 0)) && app.noting.as_ref().is_some_and(|n| n.0 == App::PLAN_BACK) && fx.caret == Some(PLAN_NOTE));
    app.on_msg(Msg::ClosePanel);
    // and tern is told an approval waits, not one more message
    app.unread.push(plan);
    let (mut out, mut msg) = (String::new(), crate::app::startup::StatusMsg::default());
    app.program_status(&mut out, &mut msg);
    assert!(out.starts_with("\x1b]7501;state=blocked:kind=permission:") && msg.text == "@bob's plan #7 waits for your approval", "{out:?} {}", msg.text);
    // A plan takes precedence over a turn failure, which takes precedence
    // over the unread message once the plan has a verdict.
    let failure = app.entry("alice", Some(0), Kind::Info, "@alice's turn failed".into(), "This local fixture failed.".into());
    app.surface.unseen_failures.insert(0, (failure, "See the error in the transcript."));
    app.program_status(&mut out, &mut msg);
    assert!(out.starts_with("\x1b]7501;state=blocked:kind=permission:"), "{out:?}");
    app.review.formal_plans.insert(7, false);
    assert!(!ask(&app).contains(r#""status":"ask""#));
    app.program_status(&mut out, &mut msg);
    assert!(out.starts_with("\x1b]7501;state=error:"), "{out:?}");
    app.read(Some(failure));
    app.program_status(&mut out, &mut msg);
    assert!(out.starts_with("\x1b]7501;state=blocked:kind=question:") && msg.text == "@bob: 1. the lexer", "{out:?} {}", msg.text);
}

fn reviewed_plan() -> (App, i64) {
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    app.preview.quiet = true;
    let about = crate::store::About { step: Some("plan.review".into()), whom: Some("bob".into()), ..Default::default() };
    let id = app.hub.post_about("alice", "plan", "1. Test the lexer.\n2. Split the parser.", &about).unwrap();
    assert!(crate::runtime::server::review_plan(&app.hub, "bob", id, true, false, "The tests cover both paths.", &[], &[], None, &mut String::new()).unwrap());
    draw_plan_posts(&mut app, 2);
    (app, id)
}

#[test]
fn web_plan_panel_shows_the_verdict_the_person_saved() {
    for (approve, state) in [(true, "approved"), (false, "back")] {
        let (mut app, id) = reviewed_plan();
        let plan = app.entries.iter().position(|e| e.post == id).unwrap();
        assert_eq!(app.plan_settled(id, approve), Some(approve));
        app.open_plan(plan);
        app.surface.browser = true;
        let panel = app.plan_panel().unwrap().to_json();
        assert_eq!(panel["p"]["reviewState"], state);
        assert!(panel.to_string().contains("Send notes"));
    }
}

fn draw_plan_posts(app: &mut App, count: i64) {
    let mut recent = Vec::new();
    app.hub.write(|s| s.recent(count, &mut recent)).unwrap();
    for p in recent {
        app.posted(crate::runtime::hub::Posted { id: p.id, author: p.author, kind: p.kind, body: p.body, mentions: Vec::new(), about: p.about });
    }
}

#[test]
fn approving_a_plan_in_the_stream_reads_its_inbox_entry() {
    let (mut app, id) = reviewed_plan();
    let plan = app.entries.iter().position(|e| e.post == id).unwrap();
    assert_eq!(app.unread, [plan]);
    app.on_msg(Msg::PlanApprove(app.entries[plan].serial));
    assert_eq!(app.hub.write(|s| s.plan(id)).unwrap().unwrap().1, "plan.approved");
    assert!(app.unread.is_empty(), "an approved plan is still unread in My messages");
    // The saved reply and a late copy of the waiting notice cannot mark it new again.
    draw_plan_posts(&mut app, 1);
    let notice = app.entries.iter().find(|e| e.about.step.as_deref() == Some(crate::runtime::server::PLAN_WAITS)).unwrap();
    app.posted(crate::app::Posted {
        id: notice.post,
        author: crate::runtime::hub::SYSTEM.into(),
        kind: "review".into(),
        body: notice.detail.clone(),
        mentions: Vec::new(),
        about: notice.about.clone(),
    });
    assert!(app.unread.is_empty());
}

#[test]
fn plan_verdicts_read_only_the_answered_plan_and_its_review_notice() {
    for (path, step) in
        [("panel", "plan.approved"), ("written", "plan.approved"), ("terminal", "plan.back"), ("back", "plan.back"), ("other window", "plan.approved")]
    {
        let (mut app, id) = reviewed_plan();
        let human = app.opts.human.clone();
        let plan = app.entries.iter().position(|e| e.post == id).unwrap();
        let mut message = |kind: &str, body: String| {
            let post = app.hub.post("bob", kind, &body).unwrap();
            app.posted(crate::app::Posted {
                id: post,
                author: "bob".into(),
                kind: kind.into(),
                body,
                mentions: vec![human.clone()],
                about: Default::default(),
            });
            app.entries.len() - 1
        };
        let review = message("review", format!("@{human} re://{id} The plan waits for you."));
        let other = message("say", format!("@{human} The parser also needs a test."));
        app.submit(&format!("@bob re://{id} approved.")); // not its author
        assert_eq!(app.unread, [plan, review, other], "{path}");
        match path {
            "panel" => {
                app.on_msg(Msg::Plan(plan));
                app.on_msg(Msg::PlanVerdict(id, true));
            }
            "written" => app.submit(&format!("@alice re://{id} approved.")),
            "terminal" => {
                app.tern = false;
                app.submit(&format!("/review {id} back Split the parser first."));
            }
            "back" => {
                app.on_msg(Msg::PlanBack(app.entries[plan].serial));
                assert_eq!(app.unread, [plan, review, other]);
                let now = Instant::now();
                drop(app.view_at(now));
                app.on_msg_at(Msg::Send("Split the parser first.".into()), now + Duration::from_millis(300));
            }
            "other window" => {
                app.hub.write(|s| s.set_plan(id, step)).unwrap();
                app.hub.post(&human, "say", &format!("@alice re://{id} approved.")).unwrap();
                draw_plan_posts(&mut app, 1);
            }
            _ => unreachable!(),
        }
        assert_eq!(app.hub.write(|s| s.plan(id)).unwrap().unwrap().1, step, "{path}");
        assert_eq!(app.unread, [other], "{path}");
        assert!(app.inbox().iter().any(|r| r.0 == other && r.3), "{path}");
        assert!(!app.inbox().iter().any(|r| r.0 == review && r.3), "{path}");

        // Reopen the saved stream. Also exercise an older stream that kept the stale plan bit.
        if path == "written" {
            app.unread.push(plan);
        }
        app.keep().unwrap();
        let other = app.entries[other].post;
        let mut resumed = App::offline(&["alice", "bob"]);
        std::mem::swap(&mut app.paths, &mut resumed.paths);
        resumed.hub = app.hub.clone();
        assert!(resumed.replay());
        assert_eq!(resumed.unread.iter().map(|&i| resumed.entries[i].post).collect::<Vec<_>>(), [other], "{path}");
    }
}

fn plan_inbox_view(app: &mut App, id: i64) -> String {
    let i = app.inbox().into_iter().find(|r| app.entries[r.0].post == id).expect("plan in My messages").0;
    app.panel = Some((Panel::Inbox, 0));
    app.read(Some(i));
    app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string()
}

#[test]
fn a_reviewed_plan_still_offers_approval_after_restart_without_a_reply() {
    let (mut app, id) = reviewed_plan();
    let before = plan_inbox_view(&mut app, id);
    assert!(before.contains(r#""allow":"Approve""#), "before restart: {before}");

    app.keep().unwrap();
    let mut resumed = App::offline(&["alice", "bob"]);
    resumed.tern = true;
    std::mem::swap(&mut resumed.paths, &mut app.paths);
    resumed.hub = app.hub.clone();
    assert!(resumed.replay());
    let after = plan_inbox_view(&mut resumed, id);
    assert!(after.contains(r#""allow":"Approve""#), "after restart: {after}");
    assert_terminal_plan_review(resumed, id);
}

fn assert_terminal_plan_review(app: App, id: i64) {
    let mut app = TerminalApp::new(app);
    let i = app.entries.iter().position(|e| e.post == id).unwrap();
    assert!(app.plan_waiting(i));
    app.tern = false;
    app.read(None);
    app.open_plan(i);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 42)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let text = crate::tui::buffer_text(term.backend().buffer(), false);
    assert!(text.contains("a approve") && text.contains("b send back"), "{text}");
}

#[test]
fn a_chat_reply_does_not_answer_the_plan() {
    let (mut app, id) = reviewed_plan();
    plan_inbox_view(&mut app, id);
    app.submit("Başla kankam");
    draw_plan_posts(&mut app, 1);
    let view = plan_inbox_view(&mut app, id);
    assert!(view.contains("Başla kankam") && view.contains(r#""allow":"Approve""#), "{view}");
    assert_terminal_plan_review(app, id);
}

#[test]
fn only_the_persons_explicit_approval_of_the_right_waiting_plan_is_a_verdict() {
    for verdict in ["approved", "approved.", "approved: go ahead"] {
        let (mut app, id) = reviewed_plan();
        app.agents[0].planning = true;
        let marker = crate::platform::paths::planning_file(&app.paths.data, "alice");
        std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
        std::fs::write(&marker, "").unwrap();
        let ordinary = app.hub.post("alice", "say", "What do you think?").unwrap();
        let about = crate::store::About { step: Some("plan.review".into()), ..Default::default() };
        let not_waiting = app.hub.post_about("bob", "plan", "Work in review", &about).unwrap();
        let written = format!("@alice re://{id} {verdict}");
        let index = app.entries.iter().position(|e| e.post == id).unwrap();
        for text in [
            format!("@bob re://{id} {verdict}"),
            format!("@alice re://{ordinary} {verdict}"),
            format!("@bob re://{not_waiting} {verdict}"),
            format!("> {written}"),
            format!("@alice re://{id} approved?"),
        ] {
            app.submit(&text);
            assert!(app.plan_waiting(index) && app.agents[0].planning && marker.exists(), "{text}");
        }
        app.hub.post("bob", "say", &written).unwrap();
        draw_plan_posts(&mut app, 1);
        assert!(app.plan_waiting(index) && app.agents[0].planning && marker.exists());
        assert_eq!(app.hub.write(|s| s.plan(id)).unwrap().unwrap().1, "plan.user");
        assert_eq!(app.hub.write(|s| s.plan(not_waiting)).unwrap().unwrap().1, "plan.review");
        // In a reply box this explicit target also works, without a quote
        // around the verdict or a second on-screen approval action.
        plan_inbox_view(&mut app, id);
        if verdict == "approved" {
            app.tern = false;
            app.input.set(written.clone());
            app.key(KeyEvent::from(KeyCode::Enter));
            app.tern = true;
        } else {
            app.on_msg(Msg::Send(written.clone()));
        }
        assert!(!app.plan_waiting(index) && !app.agents[0].planning && !marker.exists());
        assert_eq!(app.hub.write(|s| s.plan(id)).unwrap().unwrap().1, "plan.approved");
        assert!(!plan_inbox_view(&mut app, id).contains(r#""allow":"Approve""#));
        let mut recent = Vec::new();
        app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
        assert_eq!(recent[0].body, format!("{written}\n\ncollab took you out of plan mode: go on with it."));
        app.submit(&written);
        recent.clear();
        app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
        assert!(!recent[0].body.contains("took you out of plan mode"));
    }
}

#[test]
fn the_composer_says_whom_the_message_goes_to() {
    let mut app = app();
    let to = |app: &App| {
        let bar = app.composer_bar(true, Vec::new(), None, None).to_json();
        let extras = &bar["c"][0]["c"];
        extras
            .as_array()
            .and_then(|s| s.iter().find(|s| s["p"]["key"] == "to"))
            .map(|s| if s["p"]["spans"].is_null() { s["p"]["text"].clone() } else { s["p"]["spans"].clone() })
    };
    // the color is the text's span: the bar draws no seg's tone
    let styled = |t: &str, s: &str| Some(serde_json::json!([{ "t": t, "s": s }]));
    // nothing written: nothing said
    assert_eq!(to(&app), None);
    app.input.set("hello".into());
    assert_eq!(to(&app), Some(serde_json::json!("→ everyone")));
    app.input.set("!@alice stop".into());
    assert_eq!(to(&app), styled("interrupts @alice", "accent"));
    // a name that is no member's stands out before it is sent
    app.input.set("@alcie look".into());
    assert_eq!(to(&app), styled("→ no one: no member is named @alcie", "warning"));
    // a command goes to no one
    app.input.set("/help".into());
    assert_eq!(to(&app), None);
}

#[test]
fn the_shell_draft_replaces_the_address_in_tern_and_web() {
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    app.filter = Filter::Agent(0);
    let dock = |app: &App| app.view().regions()[1].unwrap().to_json().to_string();
    for browser in [false, true] {
        app.surface.browser = browser;
        app.input.set("$ echo @bob".into());
        let chip = dock(&app);
        assert!(chip.contains("composer.to.name") && chip.contains("Shell") && chip.contains("Members see it."), "{chip}");
        assert!(!chip.contains("→ @bob") && !chip.contains("Clear address"), "{chip}");
        app.input.set("@bob hello".into());
        let address = dock(&app);
        assert!(address.contains("Clear address") && !address.contains("see it."), "{address}");
    }
}

#[test]
fn tern_address_chip_tracks_the_member_and_keeps_other_recipients_visible() {
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    let dock = |app: &App| app.view().regions()[1].unwrap().to_json().to_string();
    app.input.set("@alice hello".into());
    for (status, text) in [(Status::Idle, "Idle"), (Status::Working, "Working"), (Status::Asking, "Waiting for approval"), (Status::Exited, "Off")] {
        app.agents[0].status = status;
        let json = dock(&app);
        assert!(json.contains("omp.composer.to.name") && json.contains(text), "{json}");
        assert!(!json.contains("→ @alice"));
        assert!(!json.contains(r#""key":"lead""#));
    }
    app.input.set("@all hello".into());
    assert!(dock(&app).contains("omp.composer.to.name"));
    for draft in ["@unknown hello", "@alice_ hello", "@alice hello @bob", "!@alice hurry", "Hello @alice"] {
        app.input.set(draft.into());
        assert!(!dock(&app).contains("omp.composer.to.name"), "{draft}");
    }
    app.input.set("@alice hello @bob".into());
    assert!(dock(&app).contains("→ @alice @bob"));
}

#[test]
fn tern_address_escape_keeps_the_rest_of_the_draft_and_terminal_escape_is_unchanged() {
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    let esc = KeyEvent::from(KeyCode::Esc);
    app.input.set("@alice \t👋 there\nsecond line".into());
    app.input.edit(10, 10, "", 10); // after the emoji, in UTF-16
    app.tern_key(esc);
    assert_eq!(app.input.text(), "👋 there\nsecond line");
    assert_eq!(app.input.cursor(), '👋'.len_utf8());
    app.tern_key(esc);
    assert!(app.input.is_empty());

    app.input.set("@alice hi".into());
    app.tape = true;
    app.tern_key(esc);
    assert!(!app.tape);
    assert_eq!(app.input.text(), "@alice hi");
    app.tern = false;
    app.key(esc);
    assert!(app.input.is_empty());
}

#[test]
fn tern_address_click_only_clears_the_address_it_was_drawn_for() {
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    app.input.set("@bob draft".into());
    app.on_msg(Msg::ClearAddress("alice".into()));
    assert_eq!(app.input.text(), "@bob draft");
    let fx = app.on_msg(Msg::ClearAddress("bob".into()));
    assert_eq!(fx.caret, Some(EDITOR));
    assert_eq!(app.input.text(), "draft");
}

#[test]
fn tern_address_chip_does_not_change_the_saved_message_or_the_member_wake() {
    let draft = "@alice Hello 👋\nSecond line";
    let send = |tern| {
        let mut app = App::offline(&["alice", "bob"]);
        app.tern = tern;
        app.agents[0].status = Status::Working;
        let (tx, rx) = std::sync::mpsc::channel();
        app.hub.set_listener(tx);
        app.input.set(draft.into());
        if tern {
            assert!(app.view().regions()[1].unwrap().to_json().to_string().contains("omp.composer.to.name"));
            app.on_msg(Msg::ComposerSend(draft.into(), None));
        } else {
            app.key(KeyEvent::from(KeyCode::Enter));
        }
        let post = rx.try_recv().unwrap();
        assert_eq!(post.body, draft);
        app.posted(post);
        let mine = app.entries.iter().find(|e| e.kind == Kind::Mine).unwrap();
        assert!(app.agents[1].queue.is_empty());
        assert!(app.agents[0].queue[0].1.contains(draft));
        (mine.text.clone(), app.agents[0].queue[0].1.clone())
    };
    assert_eq!(send(true), send(false));
}

#[test]
#[ignore = "measure on a quiet core"]
fn tern_address_key_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    let draft = if std::env::var_os("ADDRESS_TO").is_some() { "@alice hello" } else { "Hello, group" };
    app.input.set(draft.into());
    let end = draft.encode_utf16().count();
    let n = 5_000;
    let mut pair = || {
        app.on_msg(Msg::Edit(end, end, "!".into(), end + 1, end));
        std::hint::black_box(app.view());
        app.on_msg(Msg::Edit(end, end + 1, String::new(), end, end + 1));
        std::hint::black_box(app.view());
    };
    pair();
    let (a, b) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        pair();
    }
    let keys = f64::from(n * 2);
    eprintln!(
        "{:.2} µs / {:.2} allocations / {:.2} bytes per key",
        start.elapsed().as_secs_f64() * 1e6 / keys,
        (crate::ALLOCS.load(Relaxed) - a) as f64 / keys,
        (crate::ALLOC_BYTES.load(Relaxed) - b) as f64 / keys,
    );
}

#[test]
#[ignore = "capture in a Tern pane"]
fn tern_address_fixture() {
    let mut app = TerminalApp::offline(&["alice", "bob"]);
    app.tern = std::env::var_os("ADDRESS_TERMINAL").is_none();
    app.agents[0].status = if std::env::var_os("ADDRESS_WORKING").is_some() { Status::Working } else { Status::Idle };
    app.entry("alice", Some(0), Kind::Text, "The draft stays here until you send it.".into(), String::new());
    app.input.set("@alice Please review this draft.".into());
    if app.tern {
        let mut session = connect().expect("run in a Tern pane");
        let sf = session.open(SurfaceOptions::inline().title("Address").role("omp.session")).unwrap();
        session.stylesheet(sf, "collab", Some(SHEET)).unwrap();
        session.render(sf, app.view()).unwrap();
        while let Ok(Some(event)) = session.next(Some(Duration::from_secs(30))) {
            match event {
                Input::Key(k) if k.name == "escape" => {
                    app.tern_key(KeyEvent::from(KeyCode::Esc));
                }
                Input::Msg(m, _) => {
                    app.on_msg(m);
                }
                _ => continue,
            }
            session.render(sf, app.view()).unwrap();
        }
    } else {
        crossterm::terminal::enable_raw_mode().unwrap();
        let mut terminal = ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(std::io::stdout())).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
        std::thread::sleep(Duration::from_secs(30));
        crossterm::terminal::disable_raw_mode().unwrap();
    }
}

#[test]
fn collab_s_info_and_errors_are_colored_spans() {
    let mut app = app();
    let info = app.entry("collab", None, Kind::Info, "unknown command /hlep; /help lists them".into(), String::new());
    let error = app.entry("collab", None, Kind::Error, "could not reach @bob".into(), String::new());
    let spans = |i| app.node(i, false, false).to_json()["p"]["spans"].clone();
    assert_eq!(spans(info), serde_json::json!([{ "t": "unknown command /hlep; /help lists them", "s": "dim" }]));
    assert_eq!(spans(error), serde_json::json!([{ "t": "could not reach @bob", "s": "error" }]));
}

#[test]
fn a_folded_tray_still_says_a_context_near_its_compaction() {
    let mut app = app();
    let bar = |app: &App| app.composer_bar(true, Vec::new(), None, None).to_json().to_string();
    (app.agents[0].context, app.agents[0].window) = (130_000, 200_000);
    assert!(!bar(&app).contains("context."), "{}", bar(&app));
    app.agents[0].context = 150_000;
    let b = bar(&app);
    assert!(b.contains(r#""spans":[{"t":"@alice context 75%","s":"warning"}]"#), "{b}");
    app.agents[0].context = 185_000;
    let b = bar(&app);
    assert!(b.contains(r#""spans":[{"t":"@alice context 92%","s":"error"}]"#), "{b}");
    // at work, the tray is open and its card's meter says it
    app.agents[0].status = Status::Working;
    assert!(!bar(&app).contains("context."));
}

#[test]
fn the_composer_bar_keeps_the_members_action_on_narrow_screens() {
    let mut app = app();
    let bar = app.composer_bar(true, Vec::new(), None, None).to_json();
    let segments = bar["c"][0]["c"].as_array().unwrap();
    let crew = segments.iter().find(|seg| seg["p"]["key"] == "crew").unwrap();
    assert_eq!(crew["p"]["priority"], 1);
    let event = concat!("\x1b_tsp;e;", r#"{"ev":"action","sf":"s1","id":"dock.line.bar.extras.crew","act":"click"}"#, "\x1b\\");
    let fake = Fake(Default::default(), vec![event.as_bytes().to_vec()]);
    let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    session.render(sf, app.view()).unwrap();
    let Some(Input::Msg(Msg::Members, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("Members is not clickable") };
    app.on_msg(Msg::Members);
    assert!(matches!(app.panel, Some((Panel::Members, _))));
}

#[test]
fn the_composer_bar_offers_spend_before_the_first_turn() {
    let mut app = app();
    let event = concat!("\x1b_tsp;e;", r#"{"ev":"action","sf":"s1","id":"dock.line.bar.extras.spend","act":"click"}"#, "\x1b\\");
    let fake = Fake(Default::default(), vec![event.as_bytes().to_vec(); 2]);
    let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    for panel in [Some((Panel::Spend, 0)), None] {
        session.render(sf, app.view()).unwrap();
        let Some(Input::Msg(Msg::Spend, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("Spend is not clickable") };
        app.on_msg(Msg::Spend);
        assert!(app.panel == panel);
    }
}

#[test]
fn the_spend_sheet_keeps_totals_off_both_footers() {
    use crate::harness::openai::pricing::Total;
    use ratatui::layout::Rect;
    use unicode_width::UnicodeWidthStr;
    let mut app = TerminalApp::offline(&["alice", "bob", "carol"]);
    app.agents[0].on_turn_end(Some(0.0), 0);
    app.agents[1].carry(&[(90.29, 0)], Some(90.29));
    app.agents[1].harness = crate::harness::Kind::OpenAi;
    app.hub.api_spend.record("bob", Total::count("fixture", true, 1, [12_400_000, 12_152_000, 88_000], 12_400_000));
    let text = |width| app.status_line(Rect::new(0, 0, width, 1)).spans.iter().map(|s| s.content.as_ref()).collect::<String>();
    let bar = app.composer_bar(true, Vec::new(), None, None).to_json().to_string();
    // in lower case, as the bar's other words
    assert!(bar.contains(r#""key":"spend""#) && bar.contains(r#""icon":"gauge""#) && bar.contains(r#""text":"usage""#), "{bar}");
    for words in [&text(100), &bar] {
        assert!(words.contains("usage") && !words.contains("Usage") && !words.contains('$') && !words.contains("tok"), "{words}");
    }
    let narrow = text(26);
    assert!(narrow.width() <= 26 && narrow.contains("usage"), "{narrow}");
    assert!(!text(10).contains("usage") && !text(4).contains("usage"));
    let sheet = app.spend().iter().map(|n| n.to_json().to_string()).collect::<String>();
    for want in ["Reported USD", "Recorded tokens", "Unmeasured", "12.4M in (98% cached) · 88k out"] {
        assert!(sheet.contains(want), "{want}: {sheet}");
    }
}

#[test]
fn ctrl_g_keeps_no_pick_an_empty_enter_would_open_unseen() {
    let mut app = app();
    app.posted(crate::runtime::hub::Posted {
        id: 1,
        author: "bob".into(),
        kind: "question".into(),
        body: "@robin which way?".into(),
        mentions: vec!["robin".into()],
        about: Default::default(),
    });
    let ctrl_g = KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL);
    // Ctrl+G shows the message, and keeps it picked no more
    assert!(app.tern_key(ctrl_g).reveal.is_some());
    assert_eq!((app.sel, app.detail), (None, None));
    // an empty Enter opens nothing unseen, so the next one sends
    app.tern_key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(app.detail, None);
    app.input.set("this way".into());
    app.tern_key(KeyEvent::from(KeyCode::Enter));
    let mut recent = Vec::new();
    app.hub.write(|s| s.recent(10, &mut recent)).unwrap();
    assert!(app.input.is_empty() && recent.iter().any(|m| m.body == "this way"), "not sent");
}

#[test]
fn the_first_screen_is_a_welcome_until_something_is_said() {
    let mut app = app();
    app.surface.logo = Some("test-logo".into());
    app.info("collab for /r. Members: @alice.".into());
    let view = app.view();
    let welcome = &view.regions()[0].unwrap().child_nodes()[0];
    assert_eq!(welcome.props()["align"], "center");
    let logo = welcome.child_nodes().iter().find(|n| n.kind() == "image").unwrap();
    assert_eq!((logo.props()["w"].as_f64(), logo.props()["h"].as_f64()), (Some(126.0), Some(119.0)));
    let main = view.regions()[0].unwrap().to_json().to_string();
    // collab's own welcome, not omp's
    assert!(main.contains(r#""role":"collab.welcome""#) && main.contains(r#""text":"collab""#) && main.contains("@alice"), "{main}");
    assert!(!main.contains("collab for /r") && !main.contains("omp.welcome"), "{main}");
    // it names the members, so no tray yet, and no empty inbox or Keys beside it
    let dock = app.view().regions()[1].unwrap().to_json().to_string();
    assert!(!dock.contains("omp.tray") && !dock.contains(r#""key":"unread""#) && !dock.contains(r#""key":"keys""#), "{dock}");
    // a release's notes do not end it: they show under it
    app.update_notice("news", "Updated to collab 9.9.9 (was 0.1.5)".into(), "- A new logo".into());
    let main = app.view().regions()[0].unwrap().to_json().to_string();
    assert!(main.contains(r#""role":"collab.welcome""#) && main.contains("Updated to collab 9.9.9") && !main.contains("collab for /r"), "{main}");
    assert!(main.contains(r#""role":"collab.news""#) && main.contains("A new logo"), "{main}");
    // collab's own answer is said, not hidden behind it
    app.submit("/uses");
    let main = app.view().regions()[0].unwrap().to_json().to_string();
    assert!(!main.contains("collab.welcome") && main.contains("/rename"), "{main}");
    let dock = app.view().regions()[1].unwrap().to_json().to_string();
    assert!(dock.contains("omp.tray") && dock.contains(r#""key":"unread""#) && dock.contains(r#""key":"keys""#), "{dock}");
    app.entry("robin", None, Kind::Mine, "hello".into(), String::new());
    let main = app.view().regions()[0].unwrap().to_json().to_string();
    assert!(!main.contains("collab.welcome") && main.contains("hello"), "{main}");
    // /clear takes the stream back to it, and a post open in My messages goes with it
    app.reading = Some(app.entries.len() - 1);
    app.submit("/clear");
    let main = app.view().regions()[0].unwrap().to_json().to_string();
    assert!(main.contains(r#""role":"collab.welcome""#) && !main.contains("hello"), "{main}");
    assert_eq!(app.reading, None);
    // and says under it what it did: the members start new conversations
    assert!(main.contains("Cleared: every member starts a new conversation"), "{main}");
    // its words rise in one by one after the logo's bloom, at once for reduced motion
    assert!(SHEET.contains("\n[data-role='collab.word'] { animation-delay: 1.2s; }"));
    assert!(SHEET.contains("\n[data-role='collab.tip'] { animation-delay: 1.65s; }"));
    assert!(SHEET.contains("\n@media (prefers-reduced-motion: reduce) { [data-role='collab.welcome']"));
    // the logo's dots bloom from the centre out, the last at 980ms, while their group closes in
    // from wider about the logo's centre, then the logo remains still
    assert!(SHEET.contains("\n[data-role='collab.logo'] circle { transform-box: fill-box; transform-origin: center; animation: collab-bloom"));
    assert!(SHEET.contains("\n[data-role='collab.logo'] g { transform-box: view-box; transform-origin: 36px 34px; animation: collab-gather"));
    assert!(SHEET.contains("\n[data-role='collab.logo'] circle:nth-child(n+29) { animation-delay: 980ms; }"));
    assert!(!SHEET.contains("collab-turn"));
}

#[test]
fn the_tab_shows_the_persons_name_else_the_members_else_collab() {
    let mut app = app();
    let dir = tempfile::tempdir().unwrap();
    app.paths.data = dir.path().to_path_buf();
    app.retitle();
    assert_eq!(app.surface.title, "collab");
    std::fs::write(dir.path().join(super::super::TITLE_FILE), "Branch panel\n").unwrap();
    app.retitle();
    assert_eq!(app.surface.title, "Branch panel");
    app.opts.name = Some("omp ideas".into());
    app.retitle();
    assert_eq!(app.surface.title, "omp ideas");
}

#[test]
fn a_branch_preview_does_not_read_git_on_the_input_thread() {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(dir.path()).args(args).output().unwrap().status.success(), "{args:?}");
    git(&["init", "-q", "-b", "main"]);
    git(&["-c", "user.name=test", "-c", "user.email=t@t", "commit", "--allow-empty", "-qm", "base"]);
    std::fs::write(dir.path().join("notes.md"), "untracked preview\n").unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths.root = dir.path().into();
    app.agents[0].dir = dir.path().into();
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    app.panel = Some((Panel::Branch, 0));
    app.pick_branch_row("m:alice");
    assert!(app.diff.is_none(), "Git results must not be read on the input thread");
    assert_eq!(app.branch_preview_note(), Some("Reading changes…"));
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    let view = app.branch_picker().to_json().to_string();
    assert!(view.contains("+untracked preview"), "{view}");

    // Nothing drains the response channel during these key repeats. At
    // most the first selection and the final one get a worker.
    for n in 0..19 {
        app.pick_branch_row(&format!("c:missing-{n}"));
    }
    app.pick_branch_row("c:HEAD");
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    assert!(app.diff.is_none(), "a stale worker filled the new selection");
    assert_eq!(app.branch_preview_note(), Some("Reading changes…"));
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    assert!(app.diff.as_ref().is_some_and(|d| d.1 == "c:HEAD"));
    assert!(rx.try_recv().is_err());

    // A stop cancels both the active Git job and the queued selection.
    app.pick_branch_row("m:alice");
    app.pick_branch_row("c:HEAD");
    app.stop_named(&["all".into()]);
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    assert_eq!(app.branch_preview_note(), Some("Preview stopped."));
    assert!(app.diff.is_none() && rx.try_recv().is_err());

    app.pick_branch_row("c:missing-preview");
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    let error = app.branch_preview_note().unwrap();
    assert!(error.starts_with("Could not read changes: ") && error.contains("missing-preview") && !error.contains('\n'), "{error}");

    app.pick_branch_row("m:alice");
    app.pick_branch_row("c:HEAD");
    app.open_branch(); // Close the panel during the read.
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    assert!(app.panel.is_none() && app.diff.is_none() && rx.try_recv().is_err());
}

#[test]
fn branch_keeps_the_picker_and_split_when_the_width_or_selection_changes() {
    let mut app = app();
    app.head = "main · 202 ahead of origin/main".into();
    app.branch_pick = "m:alice".into();
    app.surface.cols = 110;
    let wide = app.branch_picker().to_json();
    let split = &wide["c"][0];
    assert_eq!(split["k"], "split");
    assert_eq!(split["p"]["dir"], "row");
    assert_eq!(split["p"]["sizes"], serde_json::json!([0.4, 0.6]));
    assert_eq!(split["c"][0]["p"]["preview"], "none");
    assert_eq!(split["c"][0]["p"]["selected"], "m:alice");
    assert!(wide.to_string().contains("202 ahead of origin/main"));

    app.surface.cols = 109;
    let narrow = app.branch_picker().to_json();
    assert_eq!(narrow["c"][0]["p"]["dir"], "col");
    assert_eq!(narrow["c"][0]["p"]["key"], split["p"]["key"]);
    assert_eq!(narrow["c"][0]["c"], split["c"]);
    app.branch_pick = "c:head".into();
    let changed = app.branch_picker().to_json();
    assert_eq!(changed["c"][0]["p"], narrow["c"][0]["p"]);
    assert_eq!(changed["c"][0]["c"][0]["p"]["key"], split["c"][0]["p"]["key"]);
    assert_ne!(changed["c"][0]["c"][1]["p"]["key"], split["c"][1]["p"]["key"]);

    app.tern = true;
    app.panel = Some((Panel::Branch, 0));
    let scroll = app.tern_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE)).scroll;
    assert!(matches!(scroll, Some((ref id, tern_sdk::wire::ScrollBy::PageDown)) if id == "layer.branch-screen.branch-split.change:c:head.content"));
    assert_eq!(app.branch_pick, "c:head");
}

#[test]
fn the_branch_seg_opens_the_commits_and_the_members_branches() {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(dir.path()).args(args).output().unwrap().status.success(), "{args:?}");
    let commit = |m: &str| git(&["-c", "user.name=ann", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", m]);
    git(&["init", "-q", "-b", "main"]);
    commit("base");
    std::fs::write(dir.path().join("lex.rs"), "let a = 1;\n").unwrap();
    git(&["add", "lex.rs"]);
    commit("Lexer (bob #9, task 5): the first token");
    std::fs::write(dir.path().join("notes.md"), "wip\n").unwrap();
    let rev = |r: &str| {
        String::from_utf8(std::process::Command::new("git").arg("-C").arg(dir.path()).args(["rev-parse", "--short", r]).output().unwrap().stdout)
            .unwrap()
            .trim()
            .to_owned()
    };
    let mut app = App::offline(&["alice", "bob"]);
    app.paths.root = dir.path().to_path_buf();
    app.agents[0].dir = dir.path().to_path_buf();
    app.head = "main".into();
    app.branches.insert("alice".into(), (2, 1));
    app.hub.set_ready("alice", "abc");
    // alice's task, in review by bob
    let mut t = String::new();
    app.hub.add_task("Lexer: numbers", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
    app.hub.write(|s| s.done(1, "alice", None, Some("bob"), &mut t)).unwrap();
    // the seg in the composer's bar opens it
    let bar = app.composer_bar(true, Vec::new(), None, None).to_json().to_string();
    assert!(bar.contains(r#""text":"main""#) && bar.contains("git-branch"), "{bar}");
    // a pull request a member opened says whose it is
    // said twice, it is one row: tern draws rows of one id over each other (1713)
    for _ in 0..2 {
        app.hub.notice_to("pr", "@alice opened PR #12: https://github.com/o/r/pull/12", None, Default::default()).unwrap();
    }
    // whose a commit is: the merge that brought it, not git's author
    let (base, head) = (rev("HEAD~1"), rev("HEAD"));
    app.hub.post("collab", "merge", &format!("merged collab/alice into main ({base}..{head}): 1 file changed")).unwrap();
    app.open_branch();
    assert!(app.panel == Some((Panel::Branch, 0)));
    let sheet = |app: &App| app.branch_picker().to_json().to_string();
    let s = sheet(&app);
    assert_eq!(s.matches(r##""label":"#12""##).count(), 1, "{s}");
    // tern's picker: the main checkout's name and state at its head
    // tern's own sheet and preview: no rule on its inner parts (1703); the
    // whole window, as omp's git app, in omp's full overlay (1723)
    assert!(!SHEET.contains("collab.branch"));
    assert!(s.starts_with(r#"{"k":"overlay","p":{"key":"branch-screen","role":"omp.app.screen","size":"full","modal":true"#), "{s}");
    for want in [
        r#""role":"collab.branch""#,
        r#""size":"screen""#,
        r#""head":"main""#,
        r#""meta":"1 file not committed · "#,
        // a member: its avatar, the task it holds, its branch and tasks in full the tooltip, its state as badges
        r#""label":"@alice""#,
        r#""detail":"task 1 · Lexer: numbers""#,
        r#""title":"collab/alice\ntask 1 · Lexer: numbers""#,
        r#""title":"collab/bob\nreviews task 1 of @alice""#,
        r#""text":"review @bob""#,
        // the one reviewing it says so
        r#""detail":"reviews task 1 of @alice""#,
        r#""text":"↑2""#,
        r#""text":"↓1""#,
        r#""text":"1 edited""#,
        r#""text":"ready""#,
        // ready: Merge is the picker's action
        r#""label":"Merge @alice""#,
        // a commit: its subject without the group's mark, whose and which task
        r#""label":"Lexer: the first token""#,
        r#""who":"@alice · task 5""#,
        r#""when":"now""#,
        r#""label":"base""#,
        r#""who":"ann""#,
        // a pull request, last
        r##""label":"#12""##,
        r#""who":"@alice""#,
    ] {
        assert!(s.contains(want), "{want} missing: {s}");
    }
    // one close button, at the panel's head as on the other panels; the list draws no head row with a second esc (2305)
    let panel = app.branch_picker().to_json();
    let close = keyed(&panel, "end");
    assert!(close["k"] == "button" && close["p"]["text"] == "esc" && close["p"]["title"] == "Close", "{close}");
    assert_eq!(keyed(keyed(&panel, "branch-split"), "branch")["p"]["search"], "list", "{panel}");
    // the first member picked: what its worktree changed, its new notes.md too
    assert_eq!(app.branch_pick, "m:alice");
    assert!(s.contains("+wip") && s.contains(r#""t":"notes.md""#), "{s}");
    app.tern = true;
    app.tern_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE));
    assert!(matches!(app.panel, Some((Panel::Branch, 0))), "Tern must not merge on a typed letter");
    assert!(sheet(&app).contains(r#""label":"Merge @alice""#), "Tern keeps the explicit Merge action");
    app.tern = false;
    // what gh read of it: its title without "(alice)" and its state
    let url = "https://github.com/o/r/pull/12".to_owned();
    app.review.pr_reading.insert(url.clone());
    app.handle(super::super::Ev::Pr(url.clone(), Some(("Lexer: numbers (alice)".into(), "MERGED".into()))));
    assert!(!app.review.pr_reading.contains(&url));
    app.pick_branch_row("p:12");
    let s = sheet(&app);
    assert!(s.contains(r##""label":"#12 Lexer: numbers""##) && s.contains(r#""text":"merged""#) && s.contains(&format!(r#""href":"{url}""#)), "{s}");
    assert!(!s.contains("Merge @alice"));
    // a commit picked: its change beside
    let hash = app.log.as_ref().unwrap().0[0].short.clone();
    app.pick_branch_row(&format!("c:{hash}"));
    let s = sheet(&app);
    assert!(s.contains(r#""t":"lex.rs""#) && s.contains("+let a = 1;"), "{s}");
    // past the first five, "N more" shows the rest
    app.log.as_mut().unwrap().0 = (0..7)
        .map(|i| crate::app::Commit { full: format!("{i:040x}"), short: format!("h{i}"), who: "ann".into(), when: String::new(), subject: format!("c{i}") })
        .collect();
    let s = sheet(&app);
    assert!(s.contains(r#""label":"2 more""#) && !s.contains(r#""label":"c6""#), "{s}");
    app.pick_branch_row("c:more");
    let s = sheet(&app);
    assert!(!s.contains("2 more") && s.contains(r#""label":"c6""#), "{s}");
    // alice holds a second task, bob one while he reviews hers
    let mut t = String::new();
    app.hub.add_task("Parser: tabs", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.add_task("Docs: the lexer", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.write(|s| s.claim(2, "alice", &mut t)).unwrap();
    app.hub.write(|s| s.claim(3, "bob", &mut t)).unwrap();
    let s = sheet(&app);
    assert!(s.contains(r#""detail":"task 1 · Lexer: numbers +1""#) && s.contains(r#""detail":"task 3 · Docs: the lexer""#), "{s}");
    assert!(s.contains(r#""text":"reviews 1""#), "{s}");
    // The seg toggles the panel; Escape closes it on the screen too.
    app.panel = None;
    app.open_branch();
    app.open_branch();
    assert!(app.panel.is_none());
    app.open_branch();
    app.tern = true;
    app.tern_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.panel.is_none());
}

#[cfg(unix)]
#[test]
fn a_slow_branch_status_does_not_block_keys_or_stop() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(dir.path()).args(args).output().unwrap().status.success(), "{args:?}");
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(dir.path().join("tracked"), "base\n").unwrap();
    git(&["add", "tracked"]);
    git(&["-c", "user.name=test", "-c", "user.email=t@t", "commit", "-qm", "base"]);
    let hook = dir.path().join(".git/slow-status");
    std::fs::write(&hook, "#!/bin/sh\ncd .git\ntouch started\nsleep 2\ntouch finished\nexit 1\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    git(&["config", "core.fsmonitor", hook.to_str().unwrap()]);
    git(&["config", "core.fsmonitorHookVersion", "2"]);
    let started = dir.path().join(".git/started");
    let finished = dir.path().join(".git/finished");
    let stop = std::sync::atomic::AtomicBool::new(true);
    assert!(App::read_branch(dir.path(), "main", &[], &[], &stop).is_none());
    assert!(!started.exists(), "a stopped read ran Git");

    let mut app = App::offline(&[]);
    app.tern = true;
    app.paths.root = dir.path().into();
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);

    let start = Instant::now();
    app.on_msg(Msg::Branch);
    assert!(app.log.is_none(), "Branch read Git on the input thread in {:?}", start.elapsed());
    let picker = app.branch_picker().to_json().to_string();
    assert!(picker.contains(r#""meta":"Reading changes… · "#), "{picker}");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !started.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(started.exists(), "git status did not reach the hook");
    app.on_msg(Msg::Edit(0, 0, "draft".into(), 5, 0));
    assert_eq!(app.input.text(), "draft");
    // Close, reopen, then stop while the replacement is still queued.
    app.on_msg(Msg::ClosePanel);
    app.on_msg(Msg::Branch);
    assert!(app.branch_reading());
    app.submit("/stop @all");
    let ended = rx.recv_timeout(Duration::from_secs(1)).unwrap();
    assert!(matches!(ended, Ev::BranchRead(None)));
    app.handle(ended);
    assert!(app.log.is_none() && !finished.exists());
    assert!(!app.branch_reading() && rx.recv_timeout(Duration::from_millis(60)).is_err());
}

#[test]
fn branch_badge_requires_a_clean_member_status() {
    let dir = tempfile::tempdir().unwrap();
    let status = std::process::Command::new("git").arg("-C").arg(dir.path()).args(["init", "-q", "-b", "main"]).status().unwrap();
    assert!(status.success());
    let mut app = App::offline(&["alice", "bob"]);
    app.paths.root = dir.path().into();
    app.agents[0].dir = dir.path().into();
    app.agents[1].dir = dir.path().join("missing");
    app.open_branch();
    let dirty = &app.log.as_ref().unwrap().1;
    assert_eq!(dirty.get("alice"), Some(&0));
    assert_eq!(dirty.get("bob"), None);

    let app = TerminalApp::new(app);
    let rows = app.branch_rows();
    let picker = app.branch_picker().to_json();
    let items = picker["c"][0]["c"][0]["p"]["items"].as_array().unwrap();
    for (id, clean) in [("m:alice", true), ("m:bob", false)] {
        let item = items.iter().find(|item| item["id"] == id).unwrap();
        let (_, row) = rows.iter().find(|(key, _)| key.as_deref() == Some(id)).unwrap();
        assert_eq!(row.to_string().contains("up to date"), clean, "terminal: {id}");
        assert_eq!(item.to_string().contains(r#""text":"up to date""#), clean, "Tern: {item}");
    }
}

#[test]
fn branch_refresh_drops_a_result_from_the_previous_panel() {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(dir.path()).args(args).output().unwrap().status.success(), "{args:?}");
    let commit = |m: &str| git(&["-c", "user.name=test", "-c", "user.email=t@t", "commit", "--allow-empty", "-qm", m]);
    git(&["init", "-q", "-b", "main"]);
    commit("base");
    let mut app = App::offline(&[]);
    app.tern = true;
    app.paths.root = dir.path().into();
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    app.on_msg(Msg::Branch);
    let old = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(&old, Ev::BranchRead(Some(log)) if log.0[0].subject == "base"));

    app.on_msg(Msg::ClosePanel);
    commit("new commit");
    app.on_msg(Msg::Branch);
    app.posted(crate::runtime::hub::Posted {
        id: 1,
        author: "collab".into(),
        kind: "merge".into(),
        body: "new merge".into(),
        mentions: Vec::new(),
        about: Default::default(),
    });
    // The worker finished, but the input loop hasn't handled its result.
    // Keep at most one result in flight and one replacement queued.
    assert!(rx.recv_timeout(Duration::from_millis(60)).is_err());
    app.handle(old);
    assert!(app.log.is_none());
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    assert_eq!(app.log.as_ref().unwrap().0[0].subject, "new commit");
    assert!(!app.branch_reading() && rx.try_recv().is_err());
}

#[test]
fn a_compaction_is_a_rule_across_the_stream() {
    let mut app = app();
    app.agent_event(0, AgentEvent::Compacted { auto: true, before: 370_110, after: 0, summary: None });
    let e = app.entries.last().unwrap();
    assert_eq!((e.topic.as_str(), e.text.as_str()), ("compacted", "@alice's context was compacted (it was full; 370K tokens before)"));
    let r = app.node(app.entries.len() - 1, false, false).to_json();
    assert_eq!((&r["k"], &r["p"]["label"]), (&serde_json::json!("rule"), &serde_json::json!(e.text)));
    // no count given: none shown
    app.agent_event(0, AgentEvent::Compacted { auto: false, before: 0, after: 0, summary: None });
    assert_eq!(app.entries.last().unwrap().text, "@alice's context was compacted (asked)");
    let metrics = |app: &App| app.hub.measured(|m| m.iter().map(|m| (m.task, m.name.clone(), m.values.clone())).collect::<Vec<_>>()).unwrap();
    // one collab asked for: its numbers on the member's last finished task
    app.agent_event(0, AgentEvent::Compacted { auto: false, before: 180_000, after: 40_000, summary: None });
    assert_eq!(app.entries.last().unwrap().text, "@alice's context was compacted (asked; 180K → 40K tokens)");
    assert!(metrics(&app).is_empty(), "no finished task: nothing kept");
    app.hub
        .write(|s| {
            s.add_task(1, "t", "alice", None, None)?;
            s.claim(1, "alice", &mut String::new())?;
            s.done(1, "alice", None, None, &mut String::new())
        })
        .unwrap();
    app.agent_event(0, AgentEvent::Compacted { auto: false, before: 180_000, after: 40_000, summary: None });
    let kept = [(1, "context after".to_owned(), vec![40_000.0]), (1, "context before".to_owned(), vec![180_000.0])];
    assert_eq!(metrics(&app), kept);
    // one Claude Code did on its own is not collab's to weigh
    app.agent_event(0, AgentEvent::Compacted { auto: true, before: 300_000, after: 50_000, summary: None });
    assert_eq!(metrics(&app), kept);
}

#[test]
fn compaction_summaries_are_local_and_only_render_when_open() {
    let mut app = app();
    let data = tempfile::tempdir().unwrap();
    app.paths.data = data.path().into();
    let summary = "First step\nSecond step";
    let event = || AgentEvent::Compacted { auto: false, before: 180_000, after: 40_000, summary: Some(summary.into()) };
    app.tern = false;
    app.agent_event(0, event());
    assert!(app.entries.last().unwrap().compaction.is_none());
    app.tern = true;
    app.agent_event(0, event());
    let i = app.entries.len() - 1;
    let serial = app.entries[i].serial;
    let node = |app: &App| app.node(i, false, false).to_json();
    let closed = node(&app);
    assert_eq!(closed["k"], "section");
    let head = closed["p"]["head"].to_string();
    assert!(head.contains("@alice's context was compacted (asked; 180K → 40K tokens)"));
    assert!(head.contains(&app.surface.clock(&app.entries[i].at)));
    assert_eq!(closed["p"]["collapsed"], true);
    assert!(!closed.to_string().contains("First step"));
    app.on_msg(Msg::Entry(serial, EntryAction::Unfold(true)));
    let open = node(&app);
    assert_eq!(open["p"]["collapsed"], false);
    assert_eq!(open["c"][0]["k"], "md");
    assert_eq!(open["c"][0]["p"]["run"], false);
    assert!(open.to_string().contains("First step\\nSecond step"), "{open}");
    app.on_msg(Msg::Entry(serial, EntryAction::Unfold(false)));
    assert_eq!(node(&app), closed);
    app.keep().unwrap();
    for kept in std::fs::read_dir(data.path()).unwrap() {
        assert!(!std::fs::read_to_string(kept.unwrap().path()).unwrap().contains("First step"));
    }
    app.drop_oldest(i + 1);
    app.on_msg(Msg::Entry(serial, EntryAction::Unfold(true)));
    assert!(app.entries.is_empty());
}

#[test]
fn a_compaction_summary_masks_a_key_before_the_utf8_cut() {
    let mut app = app();
    app.tern = true;
    // A raw byte cut would retain only a few digits, too few for the mask.
    let summary = format!("{} sk-proj-123456789012345678901234567890 {}", "é".repeat(4078), "é".repeat(30));
    app.agent_event(0, AgentEvent::Compacted { auto: false, before: 0, after: 0, summary: Some(summary) });
    let i = app.entries.len() - 1;
    let summary = app.entries[i].compaction.as_ref().unwrap();
    assert!(!summary.text.contains('1'));
    assert!(summary.truncated);
    assert!(summary.text.len() <= 8 * 1024);
    app.on_msg(Msg::Entry(app.entries[i].serial, EntryAction::Unfold(true)));
    let open = app.node(i, false, false).to_json();
    assert_eq!(open["c"][1]["k"], "text");
    assert!(open["c"][1].to_string().contains("Summary truncated"));
}

#[test]
fn a_compaction_summary_cannot_load_an_image() {
    let mut app = app();
    app.tern = true;
    for (summary, kind) in [
        ("![Image][remote]\n\n[remote]: https://example.invalid/resource", "text"),
        ("<IMG SRC='/tmp/fixture.png'>", "text"),
        ("<Picture><SOURCE srcset='image.png'></Picture>", "text"),
        ("### Fix\n\n- Use `Vec<T>` when `a < b`.", "md"),
    ] {
        app.agent_event(0, AgentEvent::Compacted { auto: false, before: 0, after: 0, summary: Some(summary.into()) });
        let i = app.entries.len() - 1;
        app.on_msg(Msg::Entry(app.entries[i].serial, EntryAction::Unfold(true)));
        assert_eq!(app.node(i, false, false).to_json()["c"][0]["k"], kind);
    }
}

#[test]
fn compacted_and_restarted_labels_wrap_and_keep_the_time_in_a_narrow_pane() {
    let mut app = app();
    for topic in ["compacted", "restarted"] {
        let i = app.entry("alice", Some(0), Kind::Info, format!("A long {topic} label that does not fit on a narrow pane"), String::new());
        app.entries[i].topic = topic.into();
        let time = app.surface.clock(&app.entries[i].at);
        app.surface.cols = 50;
        let narrow = app.node(i, false, false).to_json();
        assert_eq!(narrow["k"], "text");
        assert_eq!(narrow["p"]["wrap"], "word");
        assert!(narrow.to_string().contains(&time));
        app.surface.cols = 80;
        let wide = app.node(i, false, false).to_json();
        assert_eq!(wide["k"], "rule");
        assert_eq!(wide["p"]["time"], time);
    }
}

#[test]
#[ignore = "capture in a Tern pane"]
fn compaction_summary_fixture() {
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    let restarted = app.entry("collab", None, Kind::Info, "collab started again".into(), String::new());
    app.entries[restarted].topic = "restarted".into();
    app.agent_event(0, AgentEvent::Text("The parser passes the first checks. The saved fixture still needs a second case.".into()));
    app.agent_event(
        0,
        AgentEvent::Compacted {
            auto: false,
            before: 180_000,
            after: 40_000,
            summary: Some("### Parser checks\n\n- The parser keeps line numbers on errors.\n- The `blank_line` fixture is next.".into()),
        },
    );
    app.agent_event(1, AgentEvent::Compacted { auto: true, before: 123_000, after: 0, summary: None });
    let mut session = connect().expect("run in a Tern pane");
    let sf = session.open(SurfaceOptions::inline().title("Compaction summaries").role("omp.session")).unwrap();
    session.stylesheet(sf, "collab", Some(SHEET)).unwrap();
    app.surface.cols = session.caps().cols;
    session.render(sf, app.view()).unwrap();
    while let Ok(Some(event)) = session.next(Some(Duration::from_secs(12))) {
        let cols = session.caps().cols;
        let resized = cols != app.surface.cols;
        app.surface.cols = cols;
        if let Input::Msg(msg, _) = event {
            app.on_msg(msg);
            session.render(sf, app.view()).unwrap();
        } else if resized {
            session.render(sf, app.view()).unwrap();
        }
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
    let model = models::Model { slug: "gpt-6-sol".into(), display_name: "GPT-6 Sol".into(), window: Some(500_000), priority: None, tiers: None };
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
        super::super::openai_card(a, &before.hub, None, crate::harness::openai::auth::Route::Plan);
        let card = tray_card(a, None, "").to_json().to_string();
        assert!(card.contains(r#""k":"meter""#) && card.contains(&format!(r#""label":"{share}""#)), "{card}");
        after.peek = Some("test".into());
        let after = TerminalApp::new(after);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        term.draw(|f| after.draw(f)).unwrap();
        let text = super::super::buffer_text(term.backend().buffer(), false);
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
    let mut app = TerminalApp::offline(&["astra", "claude", "openai"]);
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
        app.peek = Some("astra".into());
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
    let mut app = TerminalApp::offline(&["astra", "bob"]);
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
    app.hub.set_roles(vec![("astra".into(), crate::runtime::hub::Role::Reviewer)]);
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
        app.peek = Some("astra".into());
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
    let names = ["astra", "claude", "sol", "fable", "luna", "terra"];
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
fn a_background_shell_is_a_job_card_in_the_tray() {
    use crate::runtime::member::AgentEvent;
    let mut app = app();
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    // past the welcome, which has no tray
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    let tray = |app: &App| {
        let view = app.view();
        view.regions()[1].unwrap().child_nodes().iter().find(|n| n.props().get("role") == Some(&serde_json::json!("omp.tray"))).unwrap().to_json()
    };
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("shell.output");
    app.agent_event(0, AgentEvent::Jobs(vec![("b1".into(), "Watch the tests".into())]));
    let started = format!("Command running in background with ID: b1. Output is being written to: {}. You will be notified when it completes.", out.display());
    app.agent_event(0, AgentEvent::ToolResult { id: "x".into(), is_error: false, text: started });
    std::fs::write(&out, "Compiling collab\n   Running tests\n50%\r100%\n").unwrap();
    std::fs::File::options().write(true).open(&out).unwrap().set_modified(std::time::SystemTime::now()).unwrap();
    assert!(app.handle_drawn(rx.recv_timeout(Duration::from_secs(3)).unwrap()));
    let t = tray(&app);
    // a running shell keeps the tray open, its card after the members'
    assert_eq!(t["p"]["quiet"], false);
    let card = t["c"].as_array().unwrap().iter().find(|c| c["p"]["item"] == "job").expect("the job card");
    assert_eq!((&card["p"]["ref"], &card["p"]["status"]), (&serde_json::json!("alice/b1"), &serde_json::json!("running")));
    let c = card.to_string();
    for want in [r#""text":"Watch the tests""#, r#""text":"@alice""#, r#""k":"elapsed""#, r#""text":"100%""#] {
        assert!(c.contains(want), "{want} missing: {c}");
    }
    // its closer look: the last lines it wrote, a progress bar at its latest
    app.peek = Some("alice/b1".into());
    let t = tray(&app);
    let peek = t["c"].as_array().unwrap().last().unwrap();
    assert_eq!((&peek["p"]["role"], &peek["p"]["ref"]), (&serde_json::json!("omp.tray.peek"), &serde_json::json!("alice/b1")));
    assert!(peek.to_string().contains(r#""text":"Compiling collab\n   Running tests\n100%""#), "{peek}");
    // its Stop: the request to its member, whose process here is gone
    let stop = &peek["c"][0]["c"].as_array().unwrap().iter().find(|n| n["p"]["key"] == "stop").expect("Stop");
    assert_eq!(stop["p"]["text"], "Stop", "{stop}");
    app.stop("alice/b1".into());
    assert!(app.entries.last().unwrap().text.contains("could not stop @alice's Watch the tests: not running"));
    // a job gone already: nothing
    let n = app.entries.len();
    app.stop("alice/b9".into());
    assert_eq!(app.entries.len(), n);
    // Claude Code refusing it: said, not left at "stopping"
    app.agent_event(0, AgentEvent::StopRefused("No task found with ID: b1".into()));
    assert!(app.entries.last().unwrap().text.contains("@alice could not stop a background task: No task found with ID: b1"));
    // a list that changes keeps the start; an ended shell's card goes
    let since = app.agents[0].jobs[0].since;
    app.agent_event(0, AgentEvent::Jobs(vec![("b1".into(), "Watch the tests".into()), ("b2".into(), "Serve".into())]));
    assert_eq!((app.agents[0].jobs[0].since, app.agents[0].jobs.len()), (since, 2));
    app.agent_event(0, AgentEvent::Jobs(Vec::new()));
    let t = tray(&app);
    assert!(!t.to_string().contains(r#""item":"job""#));
    assert_eq!(t["p"]["quiet"], true);
}

#[cfg(unix)]
#[test]
fn background_fifo_does_not_block_cards_or_peeks() {
    use std::os::unix::ffi::OsStrExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shell.output");
    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let (done, result) = std::sync::mpsc::channel();
    let render = std::thread::spawn(move || {
        let mut app = app();
        let (tx, _rx) = std::sync::mpsc::channel();
        app.tx = Some(tx);
        app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
        app.agent_event(
            0,
            AgentEvent::ToolUse { id: "x".into(), name: "Bash".into(), input: serde_json::json!({"command": "cargo nextest run", "run_in_background": true}) },
        );
        app.agent_event(0, AgentEvent::Jobs(vec![("b1".into(), "Watch tests".into())]));
        let text = format!("Command running in background with ID: b1. Output is being written to: {}.", path.display());
        app.agent_event(0, AgentEvent::ToolResult { id: "x".into(), is_error: false, text });
        assert!(app.job_reader.is_some());
        app.peek = Some("alice/b1".into());
        let app = TerminalApp::new(app);
        let dock = app.view().regions()[1].unwrap().to_json().to_string();
        assert!(dock.contains("Watch tests") && dock.contains("no output yet"), "{dock}");
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
        terminal.draw(|f| app.draw_peek(f, f.area())).unwrap();
        let shown = super::super::buffer_text(terminal.backend().buffer(), false);
        assert!(shown.contains("Watch tests") && shown.contains("no output yet"), "{shown}");
        done.send(()).unwrap();
    });
    result.recv_timeout(Duration::from_secs(3)).expect("background output blocks a renderer");
    render.join().unwrap();
}

#[test]
fn background_progress_shows_nextest_while_compiling() {
    background_progress_before_counts("cargo nextest run", "Compiling collab\n");
}

#[test]
fn background_progress_keeps_the_nextest_row_when_the_summary_clears_its_counter() {
    use crate::app::job_output::Readout;
    use crate::runtime::member::AgentEvent;
    let mut app = app();
    app.tx = None;
    app.agent_event(0, AgentEvent::Jobs(vec![("test".into(), "Run tests".into())]));
    start_background_job(&mut app, "test", "cargo nextest run", std::path::Path::new("/nonexistent/test.output"));
    let key = "alice/test";
    let begun = app.agents[0].jobs[0].since;
    app.job_readouts.insert(key.into(), None);
    let row = |app: &App| app.job_hud(false).unwrap().to_json()["c"][0].clone();
    let pending = row(&app);
    let progress = crate::nextest::Progress { done: 1, total: 2, failed: 0 };
    assert!(app.handle_drawn(Ev::JobOutput(key.into(), begun, Some(Readout::Tests(progress, vec![])))));
    let running = row(&app);
    assert!(running.to_string().contains("1/2"), "{running}");
    assert!(app.handle_drawn(Ev::JobOutput(key.into(), begun, Some(Readout::Tail(vec!["Summary [ 0.1s] 2 tests run".into()])))));
    let summary = row(&app);
    assert!(!summary.to_string().contains("1/2"), "{summary}");
    assert_eq!((&pending["p"]["key"], &summary["p"]["key"]), (&running["p"]["key"], &running["p"]["key"]));
}

#[test]
fn background_progress_shows_ci_before_the_jobs_block() {
    background_progress_before_counts(
        r#"until id=$(gh run list -q '.[0].databaseId' 2>/dev/null); do sleep 1; done; gh run watch "$id""#,
        "Refreshing run status every 30 seconds.\n",
    );
}

#[test]
fn background_progress_shows_ci_even_if_its_output_is_discarded() {
    for command in
        [r#"gh run watch "$id" > /dev/null"#, r#"gh run watch "$id" | tail"#, r#"gh run watch "$id" > relative.log"#, r#"gh run watch "$id" > "$log""#]
    {
        // Even a recognizable counter in the shell's own log is only a
        // plain tail; it is not the redirected runner's output.
        background_progress_before_counts(command, "JOBS\n✓ Build in 21s (ID 1)\n\n");
    }
}

#[test]
fn background_progress_keeps_the_literal_ci_run_poll_even_without_log_counts() {
    use crate::runtime::member::AgentEvent;
    let mut app = app();
    app.tx = None; // Observe the registered watch without starting gh.
    app.agent_event(0, AgentEvent::Jobs(vec![("ci".into(), "Watch CI".into())]));
    start_background_job(&mut app, "ci", "gh run watch 123 > /dev/null", std::path::Path::new("/nonexistent/ci.output"));
    assert_eq!(app.watched.get("alice/ci"), Some(&None));
    assert_eq!(app.progress_jobs()[0].key, "alice/ci");
    let ci = "\nJOBS\n✓ Build in 21s (ID 1)\n* Test (ID 2)\n\n";
    app.watched.insert("alice/ci".into(), crate::app::ci::read_watch_tail(ci));
    let row = app.job_hud(false).unwrap().to_json().to_string();
    assert!(row.contains("Watch CI @alice") && row.contains("1/2"), "{row}");
}

fn start_background_job(app: &mut App, id: &str, command: &str, path: &std::path::Path) {
    use crate::runtime::member::AgentEvent;
    app.agent_event(0, AgentEvent::ToolUse { id: id.into(), name: "Bash".into(), input: serde_json::json!({"command": command, "run_in_background": true}) });
    app.agent_event(
        0,
        AgentEvent::ToolResult {
            id: id.into(),
            is_error: false,
            text: format!("Command running in background with ID: {id}. Output is being written to: {}.", path.display()),
        },
    );
}

fn background_progress_before_counts(command: &str, log: &str) {
    use crate::runtime::member::AgentEvent;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shell.output");
    let mut app = TerminalApp::new(app());
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    app.agent_event(0, AgentEvent::Jobs(vec![("run".into(), "Background run".into()), ("serve".into(), "Serve docs".into())]));
    start_background_job(&mut app, "run", command, &path);
    start_background_job(&mut app, "serve", "serve-docs", &dir.path().join("serve.output"));

    let check_row = |app: &TerminalApp| {
        let view = app.view();
        let jobs = view.regions()[1].unwrap().child_nodes().iter().find(|n| n.props().get("role") == Some(&serde_json::json!("omp.hud.jobs")));
        let rows = jobs.expect(command).to_json();
        let row = &rows["c"][0];
        assert_eq!(rows["c"].as_array().unwrap().len(), 1, "{rows}");
        assert_eq!(row["p"]["key"], "alice/run");
        let text = row.to_string();
        assert!(text.contains("Background run @alice") && text.contains("elapsed") && !text.contains("0/0"), "{text}");
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 24)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let text = super::super::buffer_text(term.backend().buffer(), false);
        assert!(text.contains("└─ Background run @alice") && !text.contains("0/0") && !text.contains("└─ Serve docs"), "{text}");
    };
    // Neither log has produced bytes yet.
    check_row(&app);
    std::fs::write(&path, log).unwrap();
    std::fs::File::options().write(true).open(&path).unwrap().set_modified(std::time::SystemTime::now() + Duration::from_secs(1)).unwrap();
    assert!(app.handle_drawn(rx.recv_timeout(Duration::from_secs(3)).unwrap()));
    assert_eq!(app.job_tail("alice/run"), log.lines().filter(|line| !line.is_empty()).collect::<Vec<_>>());
    assert!(app.job_ci("alice/run").is_none());
    assert!(app.job_tests("alice/run").is_none());
    assert!(!app.watched.contains_key("alice/run"));
    check_row(&app);
    let begun = app.agents[0].jobs[0].since;
    let late = app.job_readouts["alice/run"].clone();
    app.agent_event(0, AgentEvent::Jobs(vec![("serve".into(), "Serve docs".into())]));
    assert!(!app.handle_drawn(Ev::JobOutput("alice/run".into(), begun, late)));
    assert!(app.progress_jobs().is_empty());
}

#[test]
fn background_progress_rows_share_counters_and_open_the_job_in_both_views() {
    use crate::app::job_output::Readout;

    let mut app = TerminalApp::new(app());
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    let jobs = [("first", "Earlier test"), ("ci", "Watch release CI"), ("test", "Run tests"), ("plain", "Serve")];
    app.agent_event(0, AgentEvent::Jobs(jobs.into_iter().map(|(id, name)| (id.into(), name.into())).collect()));
    let now = Instant::now();
    for (n, j) in app.agents[0].jobs.iter_mut().enumerate() {
        j.since = now - Duration::from_secs(30 - n as u64);
    }
    let ci = "\nJOBS\n✓ Build in 21s (ID 1)\nX Lint in 9s (ID 2)\n- Upload (ID 3)\n* Test (ID 4)\n* Package (ID 5)\n\n";
    app.job_readouts.insert("alice/ci".into(), crate::app::ci::read_watch_tail(ci).map(Readout::Ci));
    for key in ["alice/first", "alice/test"] {
        app.job_readouts.insert(key.into(), Some(Readout::Tests(crate::nextest::Progress { done: 7, total: 10, failed: 0 }, vec![])));
    }
    app.job_readouts.insert("alice/plain".into(), Some(Readout::Tail(vec!["ready".into()])));

    let rows = |app: &App| {
        let view = app.view();
        let dock = view.regions()[1].unwrap().child_nodes();
        let at = dock.iter().position(|n| n.props().get("role") == Some(&serde_json::json!("omp.hud.jobs"))).unwrap();
        assert_eq!(dock[at - 1].props().get("role"), Some(&serde_json::json!("omp.hud.activity")));
        dock[at].to_json()["c"].as_array().unwrap().clone()
    };
    let idle = rows(&app);
    assert_eq!(idle.len(), 3);
    for (row, name, count) in [(&idle[0], "Watch release CI @alice", "3/5"), (&idle[1], "Run tests @alice", "7/10"), (&idle[2], "+1 more", "")] {
        let s = row.to_string();
        assert!(s.contains(name) && s.contains(count) && !s.contains("omp.hud.job.hook"), "{s}");
    }
    let failure = &idle[0]["c"][2]["p"]["spans"][1];
    assert_eq!(failure, &serde_json::json!({"t":" · 1 failed", "s":"error"}));
    app.agents[0].status = Status::Working;
    app.agents[0].since = Some(now);
    assert!(rows(&app).iter().all(|r| r.to_string().contains("omp.hud.job.hook")));

    let action = r#"{"ev":"action","sf":"s1","id":"dock.jobs.more","act":"click"}"#;
    let fake = Fake(Default::default(), vec![format!("\x1b_tsp;e;{action}\x1b\\").into_bytes()]);
    let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    session.render(sf, app.view()).unwrap();
    let Some(Input::Msg(Msg::Peek(key), _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("no overflow action") };
    assert_eq!(key, "alice/first");

    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 24)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let text = super::super::buffer_text(term.backend().buffer(), false);
    for want in ["├─ Watch release CI @alice 3/5 · 1 failed", "├─ Run tests @alice 7/10", "└─ +1 more"] {
        assert!(text.contains(want), "{want} missing from {text}");
    }
    let y = text.lines().position(|line| line.contains("├─ Watch release CI @alice")).unwrap() as u16;
    assert!(app.layout.hits.borrow().iter().any(|(area, m)| area.y == y && matches!(m, Msg::Peek(key) if key == "alice/ci")));

    let since = app.agents[0].jobs.iter().find(|j| j.id == "ci").unwrap().since;
    let readout = app.job_readouts["alice/ci"].clone();
    assert!(!app.handle_drawn(Ev::JobOutput("alice/ci".into(), since, readout)));
    app.agent_event(0, AgentEvent::Jobs(vec![("first".into(), "Earlier test".into()), ("test".into(), "Run tests".into())]));
    let new = rows(&app);
    assert_eq!(new.len(), 2);
    assert!(new[0].to_string().contains("Earlier test"));
    assert_eq!(idle[1]["p"]["key"], new[1]["p"]["key"]);
}

#[test]
fn a_background_subagent_is_a_job_card_in_the_tray() {
    use crate::runtime::member::AgentEvent;
    let mut app = app();
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    let tray = |app: &App| {
        let view = app.view();
        view.regions()[1].unwrap().child_nodes().iter().find(|n| n.props().get("role") == Some(&serde_json::json!("omp.tray"))).unwrap().to_json()
    };
    let card = |app: &App| tray(app)["c"].as_array().unwrap().iter().find(|c| c["p"]["item"] == "job").cloned();
    // one in the foreground has no card: its member's card says it works
    let input = serde_json::json!({ "description": "Look", "subagent_type": "Explore" });
    app.agent_event(0, AgentEvent::ToolUse { id: "f1".into(), name: "Agent".into(), input });
    assert!(card(&app).is_none());
    app.agent_event(0, AgentEvent::ToolResult { id: "f1".into(), is_error: false, text: "found it".into() });
    // one sent to the background is a card from its launch to its report
    let input = serde_json::json!({ "description": "Review the branch", "subagent_type": "general-purpose", "run_in_background": true });
    app.agent_event(0, AgentEvent::ToolUse { id: "t1".into(), name: "Agent".into(), input });
    app.agent_event(0, AgentEvent::ToolResult { id: "t1".into(), is_error: false, text: "Async agent launched successfully.".into() });
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    app.agent_event(0, AgentEvent::SubAgent { id: "t1".into(), doing: "Reading tui.rs".into(), last: "Read".into(), calls: 3 });
    let t = tray(&app);
    assert_eq!(t["p"]["quiet"], false);
    let c = card(&app).expect("the subagent's card");
    assert_eq!(
        (&c["p"]["ref"], &c["p"]["status"], &c["p"]["look"]),
        (&serde_json::json!("alice/t1"), &serde_json::json!("running"), &serde_json::json!(false))
    );
    let s = c.to_string();
    for want in [r#""text":"Review the branch""#, r#""text":"@alice""#, r#""k":"elapsed""#, r#""text":"Reading tui.rs · Read · 3 tool calls""#] {
        assert!(s.contains(want), "{want} missing: {s}");
    }
    // what it does is words in the member cards' font, not a shell's output
    let doing = c["c"].as_array().unwrap().iter().find(|n| n["p"]["key"] == "doing").unwrap();
    assert_eq!((&doing["p"]["role"], &doing["c"][0]["p"]["role"]), (&serde_json::json!("omp.tray.doing"), &serde_json::json!("omp.tray.call")));
    // a click opens its member
    app.open("alice/t1");
    assert!(matches!(app.panel, Some((Panel::Member(0), _))));
    // its report ends the card
    app.agent_event(0, AgentEvent::SubAgentDone { id: "t1".into(), is_error: false, report: "Fine.".into() });
    assert!(card(&app).is_none());
    assert_eq!(tray(&app)["p"]["quiet"], true);
}

#[test]
fn a_command_of_several_lines_shows_whole_in_its_card() {
    use crate::runtime::member::AgentEvent;
    let mut app = app();
    let commit = "git commit -m \"$(cat <<'EOF'\nIndex: one read\nEOF\n)\"";
    app.agent_event(0, AgentEvent::ToolUse { id: "x".into(), name: "Bash".into(), input: serde_json::json!({ "command": commit }) });
    app.agent_event(0, AgentEvent::ToolUse { id: "y".into(), name: "Bash".into(), input: serde_json::json!({ "command": "git log -1" }) });
    let n = app.entries.len();
    // the head has it as one line, the heredoc's first line in its place;
    // the card's body the whole of it
    assert_eq!(tool_line(&app.entries[n - 2].text).target, "git commit -m \"Index: one read\"");
    let cmd = command_node(&app.entries[n - 2]).expect("its command").to_json();
    assert_eq!((&cmd["k"], &cmd["p"]["text"], &cmd["p"]["lang"]), (&serde_json::json!("code"), &serde_json::json!(commit), &serde_json::json!("bash")));
    // one line: the head says it all
    assert!(command_node(&app.entries[n - 1]).is_none());
}

#[test]
fn a_background_ci_watch_reads_the_redirected_log_without_a_literal_run_id() {
    use crate::runtime::member::AgentEvent;

    let mut app = app();
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ci.log");
    let command = format!(
        r#"id=$(gh run list --limit 1 --json databaseId -q '.[0].databaseId'); gh run watch "$id" --exit-status --interval 30 > '{}' 2>&1"#,
        log.display()
    );
    app.agent_event(0, AgentEvent::ToolUse { id: "x".into(), name: "Bash".into(), input: serde_json::json!({"command": command, "run_in_background": true}) });
    app.agent_event(0, AgentEvent::Jobs(vec![("b1".into(), "Watch CI".into())]));
    std::fs::write(&log, "Refreshing run status every 30 seconds. Press Ctrl+C to quit.\n\n* main CI · 123\n\nJOBS\n✓ Build in 21s (ID 1)\nX Lint in 9s (ID 2)\n* Test (ID 3)\n\n").unwrap();
    std::fs::File::options().write(true).open(&log).unwrap().set_modified(std::time::SystemTime::now() + Duration::from_secs(1)).unwrap();
    let started = format!("Command running in background with ID: b1. Output is being written to: {}.", dir.path().join("shell.output").display());
    app.agent_event(0, AgentEvent::ToolResult { id: "x".into(), is_error: false, text: started });
    assert!(app.job_reader.is_some());
    let read = rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(app.handle_drawn(read));

    let view = app.view();
    let dock = view.regions()[1].unwrap().to_json().to_string();
    assert!(dock.contains("1 failed · 1 running · 1 passed"), "the background card has no CI counts from the redirected log");
}

#[test]
fn a_shell_waiting_on_a_ci_run_shows_its_jobs() {
    use crate::app::ci::{Job as CiJob, State};
    use crate::runtime::member::AgentEvent;
    let mut app = app();
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    let tray = |app: &App| {
        let view = app.view();
        view.regions()[1].unwrap().child_nodes().iter().find(|n| n.props().get("role") == Some(&serde_json::json!("omp.tray"))).unwrap().to_json()
    };
    let wait = "until [ \"$(gh run view 5 -R o/r --json status -q .status)\" = completed ]; do sleep 30; done";
    app.agent_event(0, AgentEvent::ToolUse { id: "x".into(), name: "Bash".into(), input: serde_json::json!({"command": wait, "run_in_background": true}) });
    app.agent_event(0, AgentEvent::Jobs(vec![("b1".into(), "Wait for the run".into())]));
    let started = "Command running in background with ID: b1. Output is being written to: /nonexistent/b1.output.".to_owned();
    app.agent_event(0, AgentEvent::ToolResult { id: "x".into(), is_error: false, text: started });
    // collab reads the run itself; until gh answers, the card is as before
    assert!(app.watched.contains_key("alice/b1"));
    let job = |name: &str, state, why: &str| CiJob { name: name.into(), state, took: String::new(), link: String::new(), why: why.into() };
    let jobs = vec![job("build (linux)", State::Pass, ""), job("build (macos)", State::Running, ""), job("test", State::Fail, "Run cargo test")];
    let args = vec!["run".to_owned(), "view".to_owned(), "5".to_owned(), "-R".to_owned(), "o/r".to_owned()];
    app.handle(super::super::Ev::Run("alice/b1".into(), args.clone(), Some(jobs)));
    let t = tray(&app);
    let card = t["c"].as_array().unwrap().iter().find(|c| c["p"]["item"] == "job").expect("the job card");
    assert!(card.to_string().contains(r#""text":"1 failed · 1 running · 1 passed""#), "{card}");
    // its closer look: each job and its state, in a tail that scrolls
    app.peek = Some("alice/b1".into());
    let t = tray(&app);
    let peek = t["c"].as_array().unwrap().last().unwrap();
    let tail = peek["c"].as_array().unwrap().iter().find(|c| c["p"]["role"] == "omp.tray.tail").expect("its tail");
    let p = tail.to_string();
    for want in ["build (linux)", "build (macos)", "Run cargo test"] {
        assert!(p.contains(want), "{want} missing: {p}");
    }
    // the shell ended: the next read forgets the run
    app.agent_event(0, AgentEvent::Jobs(Vec::new()));
    app.handle(super::super::Ev::Run("alice/b1".into(), args, None));
    assert!(!app.watched.contains_key("alice/b1"));
}

#[test]
fn the_members_are_tern_tray_over_the_composer() {
    use crate::runtime::member::AgentEvent;
    let mut app = app();
    // past the welcome, which has no tray
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    let tray = |app: &App| {
        let view = app.view();
        let dock = view.regions()[1].unwrap().child_nodes().to_vec();
        let at = dock.iter().position(|n| n.props().get("role") == Some(&serde_json::json!("omp.tray"))).expect("the tray");
        // right after the status row it rides under, the composer next
        assert_eq!(dock[at - 1].props()["role"], "omp.hud.activity");
        assert_eq!(dock[at + 1].props()["role"], "omp.editor");
        dock[at].clone()
    };
    let idle = tray(&app);
    assert_eq!(idle.props()["quiet"], true);
    assert_eq!(idle.child_nodes()[0].props()["status"], "queued");
    app.agents[0].status = crate::agents::Status::Working;
    app.agents[0].since = Some(Instant::now());
    app.agent_event(0, AgentEvent::ToolUse { id: "1".into(), name: "Bash".into(), input: serde_json::json!({ "command": "cargo build --release" }) });
    let working = tray(&app);
    assert_eq!(working.props()["quiet"], false);
    // omp's activity row over it: a spinner, the turn's time, how many work
    let row = |app: &App| {
        let view = app.view();
        view.regions()[1]
            .unwrap()
            .child_nodes()
            .iter()
            .find(|n| n.props().get("role") == Some(&serde_json::json!("omp.hud.activity")))
            .unwrap()
            .to_json()
            .to_string()
    };
    let r = row(&app);
    for want in [r#""role":"omp.working""#, r#""k":"spinner""#, r#""k":"elapsed""#, r#""text":"1 working""#] {
        assert!(r.contains(want), "{want} missing: {r}");
    }
    let activity: serde_json::Value = serde_json::from_str(&r).unwrap();
    let label = &activity["c"][0]["c"][0]["c"][3];
    assert_eq!(label["k"], "shimmer");
    assert_eq!(label["p"]["key"], "label");
    assert_eq!(label["p"]["role"], "omp.working.label");
    assert_eq!(label["p"]["mode"], "classic");
    assert_eq!(label["p"]["palette"], serde_json::json!({ "low": "dim", "mid": "muted", "high": "accent" }));
    // what each does is on its card, not again over it; who waits for the
    // person is there by name, its card perhaps out of view
    assert!(!r.contains("@alice Bash cargo build"), "{r}");
    let mut bob = crate::app::Agent::new("bob", std::env::temp_dir(), None, None);
    (bob.status, bob.since) = (crate::agents::Status::Asking, Some(Instant::now()));
    app.agents.push(bob);
    assert!(row(&app).contains(r#""text":"1 working · @bob waits for you""#), "{}", row(&app));
    app.agents[0].status = crate::agents::Status::Idle;
    assert!(row(&app).contains(r#""text":"@bob waits for you""#), "{}", row(&app));
    app.agents[0].status = crate::agents::Status::Working;
    app.agents.pop();
    // once tern holds the spinner's svg, the spinner is the bloom in pixels, lit from the centre out
    app.surface.spin = Some("spin-blob".into());
    let r = row(&app);
    assert!(r.contains(r#""role":"collab.spin""#) && r.contains("spin-blob") && !r.contains(r#""k":"spinner""#), "{r}");
    // round, and a pixel goes out completely
    assert!(SHEET.contains("\n[data-role='collab.spin'] rect { animation: collab-pix 1.6s steps(1, end) infinite;"));
    assert!(SHEET.contains("\n[data-role='collab.spin'] rect:nth-child(16) { animation-delay: -0.85s; }"));
    assert!(SHEET.contains("@keyframes collab-pix { 0% { opacity: 1; } 55%, 100% { opacity: 0; } }"));
    assert_eq!(SPIN.matches("<rect ").count(), 16);
    app.surface.spin = None;
    let card = &working.child_nodes()[0];
    let p = serde_json::to_string(&card.to_json()).unwrap();
    for want in [r#""ref":"alice""#, r#""status":"running""#, r#""text":"@alice""#, "cargo build", r#""id":"tray.stop=alice""#, r#""k":"elapsed""#] {
        assert!(p.contains(want), "{want} missing: {p}");
    }
    // a click on the card: its closer look inside the tray, its calls timed
    assert!(card.props().get("look").is_none());
    app.peek = Some("alice".into());
    let t = tray(&app);
    assert_eq!(t.props()["peek"], "alice");
    let peek = t.child_nodes().last().unwrap().to_json();
    assert_eq!((&peek["p"]["role"], &peek["p"]["ref"]), (&serde_json::json!("omp.tray.peek"), &serde_json::json!("alice")));
    let tail = peek["c"].as_array().unwrap().iter().find(|c| c["p"]["role"] == "omp.tray.tail").expect("its calls");
    assert_eq!((&tail["c"][0]["p"]["state"], &tail["c"][0]["c"][1]["p"]["text"]), (&serde_json::json!("run"), &serde_json::json!("cargo build --release")));
    let p = peek.to_string();
    assert!(p.contains(r#""text":"Stop turn""#) && p.contains(r#""text":"Open""#) && p.contains(r#""text":"Steer""#), "{p}");
    // what it has cost so far, in a line under its head (poll 11)
    (app.agents[0].context, app.agents[0].window) = (150_000, 200_000);
    app.branches.insert("alice".into(), (2, 0));
    let calls = app.entries.iter().filter(|e| e.agent == Some(0) && matches!(e.kind, Kind::Tool(_))).count();
    let peek = tray(&app).child_nodes().last().unwrap().to_json();
    let facts = peek["c"].as_array().unwrap().iter().find(|c| c["p"]["key"] == "facts").expect("its facts");
    let text = format!("context 75% (150k of 200k tokens) · {calls} tool call{} · collab/alice 2 ahead", if calls == 1 { "" } else { "s" });
    // dim as a span: tern draws no text's tone there
    assert_eq!(facts["p"]["spans"], serde_json::json!([{ "t": text, "s": "dim" }]));
    // the tray is Tern's, as omp's: the sheet sets none of it (1692)
    assert!(!SHEET.contains("omp.tray") && !SHEET.contains(".sf-tray"));
    // Tern aligns the task pill over the tray, as it does for omp.
    assert!(!SHEET.contains("omp.hud.todo"));
    app.peek = None;
    assert!(tray(&app).props().get("peek").is_none());
    // the status bar holds no member: the tray has them
    let bar = extras(&app).to_string();
    assert!(!bar.contains("alice"), "{bar}");
    // a click opens the member's sheet at the right: its row, then
    // its stream following the newest; another click closes it
    app.open("alice");
    assert!(app.panel == Some((Panel::Member(0), 0)));
    let view = app.view();
    let sheet = &view.regions()[2].expect("the layer").child_nodes()[0];
    assert_eq!((&sheet.props()["side"], &sheet.props()["head"]), (&serde_json::json!("right"), &serde_json::json!("@alice")));
    let rows = sheet.child_nodes();
    assert_eq!((rows[0].kind(), rows[1].kind(), &rows[1].props()["stick"]), ("agent", "scroll", &serde_json::json!("end")));
    assert!(serde_json::to_string(&rows[1].to_json()).unwrap().contains("cargo build"));
    assert!(app.filter == Filter::All);
    app.open("alice");
    assert!(app.panel.is_none());
    // the card names the task the member holds, not one it reviews, by
    // its number alone, uncut; its title on hover
    let board = "task 97 (@bob, in review by @alice) [part of 72] Tern: the toast\ntask 98 (@alice) [part of 72] Tern: the tape";
    app.agents[0].model = Some("openai/gpt-6.2-astra".into());
    let node = tray_card(&app.agents[0], None, board).to_json();
    let task = node["c"][2]["c"].as_array().and_then(|c| c.iter().find(|c| c["p"]["key"] == "model").cloned()).expect("the task");
    assert_eq!(
        (&task["p"]["text"], &task["p"]["title"], &task["p"]["shrink"]),
        (&serde_json::json!("#98"), &serde_json::json!("Tern: the tape"), &serde_json::json!(0))
    );
    assert!(task["p"].get("truncate").is_none(), "{task}");
    let model = node["c"][2]["c"].as_array().unwrap().iter().find(|c| c["p"]["key"] == "runs").expect("the model");
    assert_eq!(model["p"]["title"], "gpt-6.2-astra");
    assert_eq!(model["c"][0]["p"]["text"], "gpt-6.2-astra");
    let card = serde_json::to_string(&node).unwrap();
    assert!(!card.contains("97") && card.contains(r#""wrap":"none""#), "{card}");
    // a task over its budget says what it cost, the card in warning tone
    app.agents[0].over = vec![(98, 4.5)];
    let card = serde_json::to_string(&tray_card(&app.agents[0], None, board).to_json()).unwrap();
    assert!(card.contains(r##""text":"#98 · $4.50 over budget""##) && card.contains(r#""tone":"warning""#), "{card}");
    app.agents[0].over.clear();
    // the Tape: a lane per member, a span per call, open while it runs
    app.tape = true;
    let tape = |app: &App| {
        let view = app.view();
        let layer = view.regions()[2].expect("the layer").to_json();
        let o = layer["c"].as_array().unwrap().iter().find(|n| n["p"]["role"] == "omp.overlay.tape").cloned().expect("the tape");
        assert_eq!((&o["p"]["size"], &o["p"]["modal"]), (&serde_json::json!("full"), &serde_json::json!(true)));
        o["c"][0].clone()
    };
    let t = tape(&app);
    assert_eq!(t["p"]["role"], "omp.tape");
    let lane = &t["c"][0];
    assert_eq!((&lane["p"]["ref"], &lane["p"]["status"]), (&serde_json::json!("alice"), &serde_json::json!("running")));
    let span = &lane["c"][0]["p"];
    assert!(span["state"] == "run" && span.get("t1").is_none() && span["label"].as_str().unwrap().contains("cargo build") && span["tool"] == "bash", "{span}");
    assert!(t["p"]["start"].as_u64().unwrap() <= span["t0"].as_u64().unwrap());
    app.agent_event(0, AgentEvent::ToolResult { id: "1".into(), is_error: true, text: "error".into() });
    let span = tape(&app)["c"][0]["c"][0]["p"].clone();
    assert!(span["state"] == "err" && span["t1"].as_u64() >= span["t0"].as_u64(), "{span}");
    // a permission it waits on is a span too, open until answered; its
    // spend is the lane's meta
    assert!(tape(&app)["c"][0]["p"].get("meta").is_none());
    app.agent_event(
        0,
        AgentEvent::Ask {
            request_id: "r".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command":"git push"}),
            suggestions: serde_json::Value::Null,
            why: String::new(),
        },
    );
    let ix = *app.asks.front().unwrap();
    app.agents[0].on_turn_end(Some(1.2), 0);
    let lane = tape(&app)["c"][0].clone();
    let span = lane["c"][1]["p"].clone();
    assert!(span["state"] == "run" && span.get("t1").is_none() && span["label"] == "asks: Run a command: git push" && span["tool"] == "ask", "{span}");
    assert_eq!(lane["p"]["meta"], "$1.20");
    app.settle(ix, AskState::Denied);
    let span = tape(&app)["c"][0]["c"][1]["p"].clone();
    assert!(span["state"] == "err" && span["t1"].as_u64() >= span["t0"].as_u64(), "{span}");
}

#[test]
fn completed_tools_without_a_duration_do_not_keep_counting() {
    use crate::runtime::member::{AgentEvent, ApiAttempt};
    let mut app = app();
    app.tern = true;
    app.agents[0].harness = crate::harness::Kind::OpenAi;
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Begin));
    let first = app.entries.len();
    for (name, input) in [("WebSearch", serde_json::json!({"query": "lexer"})), ("WebFetch", serde_json::json!({"url": "https://example.invalid/lexer"}))] {
        app.agent_event(0, AgentEvent::RemoteTool { name: name.into(), input, timing: None });
    }
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Commit));
    for e in &mut app.entries[first..first + 2] {
        assert!(e.kind == Kind::Tool(ToolState::Ok) && e.took.is_none());
        e.since -= Duration::from_secs(3600);
    }
    assert!(app.runs[0].is_none() && app.tools.is_empty());

    let failed = app.entry("alice", Some(0), Kind::Tool(ToolState::Failed), "Bash ended".into(), String::new());
    let ended_ask = app.entry("alice", Some(0), Kind::Ask(AskState::Withdrawn), "Bash withdrawn".into(), String::new());
    let (_, now, lanes) = app.tape_lanes();
    let lane = lanes.iter().find(|lane| lane.key == "alice").unwrap();
    for ix in [first, first + 1, failed, ended_ask] {
        let span = lane.spans.iter().find(|span| span.key == ix).unwrap();
        assert_eq!(span.t1, Some(span.t0 + 1), "a finished {} still runs", span.label);
        if ix != ended_ask {
            let card = app.transcript_node(ix, false, false, true).to_json();
            assert!(["at", "age", "took"].iter().all(|p| card["p"].get(p).is_none()), "{card}");
        }
    }
    assert!(now - lane.spans.iter().find(|span| span.key == first).unwrap().t0 >= 3_599_000);
}

#[test]
fn an_observed_search_wait_is_shared_by_both_front_ends_but_not_saved() {
    use crate::runtime::member::ApiAttempt;
    let mut app = TerminalApp::new(app());
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Begin));
    let i = app.entries.len();
    let end = Instant::now();
    let start = end - Duration::from_secs(3);
    app.agent_event(0, AgentEvent::RemoteTool { name: "WebSearch".into(), input: serde_json::json!({"query":"lexer"}), timing: Some((start, end)) });
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Commit));
    assert!(app.runs[0].is_none() && app.tools.is_empty() && app.agents[0].calls.is_empty());
    let span = |app: &App| {
        let (begin, now, lanes) = app.tape_lanes();
        let span = lanes.into_iter().find(|lane| lane.key == "alice").unwrap().spans.pop().unwrap();
        (span.t1.unwrap() - span.t0, now - begin)
    };
    let (width, timeline) = span(&app);
    assert_eq!(width, 3000);
    assert!(timeline >= 3000);
    let node = app.transcript_node(i, false, false, true).to_json();
    assert_eq!(node["p"]["took"], 3000);
    let (rows, _) = app.render_entry(&app.entries[i], false, false, 6, 80);
    assert!(rows[0].to_string().contains("WebSearch lexer · 3.0s"));

    app.keep().unwrap();
    app.entries.clear();
    assert!(app.restore());
    assert_eq!(span(&app).0, 1, "history falls back to a closed point");
    let i = app.entries.iter().position(|e| e.text.starts_with("WebSearch lexer")).unwrap();
    assert!(app.transcript_node(i, false, false, true).to_json()["p"].get("took").is_none());
    assert!(!app.render_entry(&app.entries[i], false, false, 6, 80).0[0].to_string().contains("3.0s"));
}

#[test]
fn the_tape_s_task_lanes_are_read_again_only_after_a_new_message() {
    let app = app();
    let tasks = |app: &App| app.tape_lanes().2.into_iter().filter(|l| !l.member).map(|l| l.key).collect::<Vec<_>>();
    app.hub.post(crate::runtime::hub::SYSTEM, "claim", "@ann claimed task 7: Lexer").unwrap();
    assert_eq!(tasks(&app), ["task 7"]);
    let kept = app.surface.flow_lanes.borrow().0;
    assert_eq!(tasks(&app), ["task 7"]);
    assert_eq!(app.surface.flow_lanes.borrow().0, kept);
    // the next notice is on the next frame
    app.hub.post(crate::runtime::hub::SYSTEM, "claim", "@bob claimed task 8: Parser").unwrap();
    assert_eq!(tasks(&app), ["task 7", "task 8"]);
    assert!(app.surface.flow_lanes.borrow().0 > kept);
}

#[test]
fn a_task_is_a_lane_of_its_stages_on_the_tape() {
    let n = |kind: &str, body: &str, at: i64| (kind.to_owned(), body.to_owned(), at, crate::runtime::hub::About::default());
    // a notice that says whose and which task it is: those, not its text
    let about = |kind: &str, body: &str, at: i64, who: &str, step: Option<&str>| {
        (kind.to_owned(), body.to_owned(), at, crate::runtime::hub::About::of(who, Some(13), step))
    };
    let flow = [
        n("claim", "@ann claimed task 7: Lexer", 10),
        n("done", "@ann finished task 7 at abc (x); @bob reviews it once its check passes", 20),
        n("check", "✓ task 7's check passed at abc in 0m10s: @bob reviews it", 30),
        n("review", "@bob sent back task 7 by @ann (Lexer): a.rs:1", 40),
        n("done", "@ann finished task 7 at abd (y); @bob reviews it once its check passes", 50),
        n("review", "@collab sent back task 7 by @ann (Lexer): its check failed at abd", 60),
        n("done", "@ann finished task 7 at abe (z); @bob reviews it once its check passes", 70),
        n("check", "✓ task 7's check passed at abe in 0m10s: @bob reviews it", 80),
        n("review", "@bob approved task 7 by @ann (Lexer): ok", 90),
        n("claim", "@bob claimed task 8: Parser", 95),
        n("merge", "merged collab/bob into master (a..b): 1 file changed", 97),
        n("merge", "merged collab/ann into master (a..c): 1 file changed", 100),
        n("check", "✓ task 6's check passed at f00 in 0m09s: its approval carries over the rebase, @bob can call ready", 98),
        // alone: approved as it is, its check no stage of its own
        n("done", "@ann finished task 9 at f01 (w)", 99),
        n("check", "✓ task 9's check passed at f01 in 0m09s", 99),
        // a note that says "reviews it" is the member's, not collab's
        n("done", "@ann finished task 10 at f02 (as @bob reviews it; so ann waits)\n- accept: x (y); @z reviews it", 99),
        n("done", "@ann finished task 11 at f03; @bob reviews it: look at the change, then call review with task 11", 99),
        // done again with no note: its since clause holds a "; " of its own
        n("done", "@ann finished task 12 at f04; @bob reviews it once its check passes (it was approved at f01; only what changed since: git range-diff)", 99),
        about("claim", "@ann claimed task 1: x", 101, "cy", None),
        about("done", "@ann finished task 1 at f05 (x)", 102, "cy", Some("done.check")),
        about("check", "✓ task 1's check passed: @bob reviews it", 103, "cy", Some("check.alone")),
        about("merge", "@ann collab/ann does not fast-forward master", 104, "cy", Some("merge.fail")),
        about("merge", "merged collab/ann into master (a..d): 1 file changed", 105, "cy", Some("merge.ok")),
    ];
    let lanes = task_lanes(&flow);
    fn s(l: &tape::TaskLane) -> Vec<(&str, i64, Option<i64>, bool)> {
        l.stages.iter().map(|(label, t0, t1, err)| (label.as_str(), *t0, *t1, *err)).collect()
    }
    assert_eq!(
        s(&lanes[0]),
        [
            ("@ann works on it", 10, Some(20), false),
            ("check", 20, Some(30), false),
            ("@bob sent it back", 30, Some(40), true),
            ("@ann fixes it", 40, Some(50), false),
            ("check failed", 50, Some(60), true),
            ("@ann fixes it", 60, Some(70), false),
            ("check", 70, Some(80), false),
            ("@bob approved it", 80, Some(90), false),
            ("merged", 90, Some(100), false),
        ]
    );
    assert!(lanes[0].merged && lanes[0].owner == "ann");
    // bob's merge brings none of his: task 8 is still at work
    assert_eq!((s(&lanes[1]), lanes[1].merged), (vec![("@bob works on it", 95, None, false)], false));
    // a lane whose claim is older than the notices: no owner, a rebase's
    // check leaves it waiting for its merge
    assert_eq!((lanes[2].id, lanes[2].owner.as_str(), s(&lanes[2])), (6, "", vec![("waits for merge", 98, None, false)]));
    assert_eq!((lanes[3].id, s(&lanes[3])), (9, vec![("waits for merge", 99, None, false)]));
    assert_eq!((lanes[4].id, s(&lanes[4])), (10, vec![("waits for merge", 99, None, false)]));
    assert_eq!((lanes[5].id, s(&lanes[5])), (11, vec![("review", 99, None, false)]));
    assert_eq!((lanes[6].id, s(&lanes[6])), (12, vec![("check", 99, None, false)]));
    assert_eq!(
        (lanes[7].id, lanes[7].owner.as_str(), s(&lanes[7]), lanes[7].merged),
        (13, "cy", vec![("@cy works on it", 101, Some(102), false), ("check", 102, Some(103), false), ("merged", 103, Some(105), false)], true)
    );

    // on the Tape, under the members: its spans, its owner and title
    let mut app = app();
    // the stream begins before the notices: what ended before it is not drawn
    app.info("collab for the project".into());
    std::thread::sleep(Duration::from_millis(5));
    app.hub.post("collab", "claim", "@alice claimed task 3: Lexer: numbers").unwrap();
    app.titles.insert(3, "Lexer: numbers".into());
    app.hub.post("collab", "done", "@alice finished task 3 at abc (x); @bob reviews it: look at the change, then call review with task 3").unwrap();
    app.hub.post("collab", "drop", "@alice dropped task 2 (Old): not needed").unwrap();
    app.tape = true;
    let layer = app.view().regions()[2].expect("the layer").to_json();
    let t = layer["c"].as_array().unwrap().iter().find(|n| n["p"]["role"] == "omp.overlay.tape").cloned().unwrap()["c"][0].clone();
    let lane = t["c"].as_array().unwrap().iter().find(|l| l["p"]["ref"] == "task 3").cloned().expect("task 3's lane");
    assert_eq!(
        (&lane["p"]["kind"], &lane["p"]["status"], &lane["p"]["meta"]),
        (&serde_json::json!("job"), &serde_json::json!("running"), &serde_json::json!("@alice · Lexer: numbers"))
    );
    let spans: Vec<_> = lane["c"].as_array().unwrap().iter().map(|s| (s["p"]["label"].clone(), s["p"]["state"].clone(), s["p"].get("t1").is_some())).collect();
    assert_eq!(
        spans,
        [(serde_json::json!("@alice works on it"), serde_json::json!("ok"), true), (serde_json::json!("review"), serde_json::json!("run"), false)]
    );
    // a drop with no stage open: its lane is stopped, with nothing on it
    // since the stream began
    assert!(t["c"].as_array().unwrap().iter().all(|l| l["p"]["ref"] != "task 2"));
}

#[test]
fn a_narrowed_stream_says_so_in_the_status_bar() {
    let mut app = app();
    let seg = |app: &App| {
        let bar = extras(app);
        bar["c"].as_array().and_then(|c| c.iter().find(|s| s["p"]["key"] == "filter")).map(|s| {
            // its tone shows on its icon; a narrow bar drops it last
            assert_eq!((s["p"]["icon"].clone(), s["p"]["priority"].clone()), (serde_json::json!("funnel-x"), serde_json::json!(2)));
            s["p"]["text"].clone()
        })
    };
    assert_eq!(seg(&app), None);
    // one member's stream: the viewing header and tern's MAIN say it
    app.filter = Filter::Agent(0);
    assert_eq!(seg(&app), None);
    app.filter = Filter::Group;
    assert_eq!(seg(&app), Some(serde_json::json!("group only · click for all")));
}

#[test]
fn the_composer_has_omps_bar_its_branch_and_send_or_stop() {
    let mut app = app();
    app.head = "master".into();
    let bar = |app: &App| {
        let view = app.view();
        let composer =
            view.regions()[1].unwrap().child_nodes().iter().find(|n| n.props().get("role") == Some(&serde_json::json!("omp.editor"))).unwrap().clone();
        let bar = composer.child_nodes().last().unwrap().to_json();
        assert_eq!(bar["p"]["role"], "omp.composer.bar");
        bar
    };
    let b = bar(&app);
    assert_eq!(
        (b["c"][0]["c"][0]["p"]["text"].clone(), b["c"][0]["c"][0]["p"]["icon"].clone()),
        (serde_json::json!("master"), serde_json::json!("git-branch"))
    );
    assert_eq!(b["c"][1]["p"]["role"], "omp.composer.send");
    // while a member works, Stop takes the send key's place
    app.agents[0].status = crate::agents::Status::Working;
    assert_eq!(bar(&app)["c"][1]["p"]["role"], "omp.composer.stop");
    let dir = std::env::temp_dir().join(format!("collab-head-{}", std::process::id()));
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    assert_eq!(head(&dir), "main");
    std::fs::write(dir.join(".git/HEAD"), "0123456789abcdef\n").unwrap();
    assert_eq!(head(&dir), "0123456");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sign_in_omits_the_main_composer_input_row() {
    let mut app = app();
    app.open_sign_in(Provider::Codex);
    let view = app.view();
    let composer = view.regions()[1].unwrap().child_nodes().iter().find(|n| n.props().get("role").is_some_and(|r| r == "omp.editor")).unwrap();
    let [bar] = composer.child_nodes() else { panic!("sign-in keeps only the composer's bar") };
    assert_eq!(bar.props()["role"], "omp.composer.bar");
}

#[test]
fn the_main_composer_caps_the_editor_without_cutting_its_draft() {
    let mut app = app();
    let draft = "line\n".repeat(40);
    app.input.set(draft.clone());
    let dock = app.view().regions()[1].unwrap().to_json();
    let composer = dock["c"].as_array().unwrap().iter().find(|node| node["p"]["role"] == "omp.editor").unwrap();
    let editor = keyed(composer, "ed");
    assert_eq!(editor["p"]["maxLines"], 12);
    assert_eq!(editor["p"]["text"], draft);
    assert_eq!(keyed(composer, "bar")["p"]["role"], "omp.composer.bar");
}

#[test]
fn up_and_down_walk_what_the_person_sent() {
    let mut app = app();
    let up = KeyEvent::from(KeyCode::Up);
    let down = KeyEvent::from(KeyCode::Down);
    assert!(!app.recall(&up), "nothing sent yet: the key is the app's");
    for text in ["first", "second", "second"] {
        app.input.set(text.into());
        app.key(KeyEvent::from(KeyCode::Enter));
    }
    app.input.set("a draft".into());
    let walk = |app: &mut App, k: &KeyEvent| {
        assert!(app.recall(k));
        app.input.text().to_owned()
    };
    // the same message twice is one step; the oldest holds
    assert_eq!(walk(&mut app, &up), "second");
    assert_eq!(walk(&mut app, &up), "first");
    assert_eq!(walk(&mut app, &up), "first");
    assert_eq!(walk(&mut app, &down), "second");
    // past the newest, the draft comes back
    assert_eq!(walk(&mut app, &down), "a draft");
    assert!(!app.recall(&down));
    // a recalled message edited is the draft ↓ comes back to
    assert_eq!(walk(&mut app, &up), "second");
    app.input.set("second, edited".into());
    assert_eq!(walk(&mut app, &up), "second");
    assert_eq!(walk(&mut app, &down), "second, edited");
    // a draft of several lines keeps its ↑
    app.input.set("one\ntwo".into());
    assert!(!app.recall(&up));
    // a recalled command opens the / list, but ↑ walks on past it
    app.input.clear();
    app.surface.recall = None;
    app.sent.push("/help".into());
    assert_eq!(walk(&mut app, &up), "/help");
    assert!(!app.list().is_empty());
    assert_eq!(walk(&mut app, &up), "second");
    // typed, not recalled, the list keeps ↑
    app.surface.recall = None;
    app.input.set("/he".into());
    assert!(!app.recall(&up));
}

#[test]
fn pause_holds_what_members_are_sent_until_resume() {
    use crate::{agents::Status, runtime::member::AgentEvent};
    let mut app = app();
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    let paused = |app: &App| {
        let bar = extras(app);
        bar["c"].as_array().unwrap().iter().find(|s| s["p"]["key"] == "paused").cloned()
    };
    assert!(paused(&app).is_none());
    app.submit("/pause");
    assert!(app.paused);
    // an idle member is sent nothing: it waits
    app.agents[0].status = Status::Idle;
    app.tell(0, 5, "first".into());
    // at work, its turn ends: what it got meanwhile waits too
    app.agents[0].status = Status::Working;
    app.tell(0, 6, "second".into());
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    assert!(app.agents[0].queue.is_empty());
    let held: Vec<(&str, i64)> = app.held.iter().map(|(n, a, _)| (n.as_str(), *a)).collect();
    assert_eq!(held, [("alice", 5), ("alice", 6)]);
    // the bar says so, and how much waits
    let s = paused(&app).expect("the paused seg");
    assert_eq!((&s["p"]["text"], &s["p"]["tone"]), (&serde_json::json!("Paused · 2 waiting"), &serde_json::json!("warning")));
    // twice says so and changes nothing
    app.submit("/pause");
    assert_eq!(app.held.len(), 2);
    assert!(app.entries.last().unwrap().text.contains("already paused"));
    // /resume sends each what waited, once (queued here: they work)
    app.agents[0].status = Status::Working;
    app.submit("/resume");
    assert!(!app.paused && app.held.is_empty() && paused(&app).is_none());
    let queue: Vec<i64> = app.agents[0].queue.iter().map(|(a, _)| *a).collect();
    assert_eq!(queue, [5, 6]);
    app.submit("/resume");
    assert!(app.entries.last().unwrap().text.contains("not paused"));
    // the Help sheet lists both
    let help = super::keys_panel(String::new(), String::new(), false, super::HELP_SECTIONS - 2).to_json().to_string();
    assert!(help.contains("/pause") && help.contains("/resume"));
}

#[test]
fn ctrl_r_searches_what_the_person_sent() {
    let mut app = app();
    app.sent = vec!["@bob deploy the build".into(), "hi all".into(), "Deploy it\nnow, @maria".into()];
    app.input.set("a draft".into());
    let ctrl_r = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL);
    app.key(ctrl_r);
    // the line is the query: empty, it lists everything sent, newest first
    assert_eq!(app.input.text(), "");
    assert_eq!(app.list().iter().map(|(a, _)| a.as_str()).collect::<Vec<_>>(), ["Deploy it", "hi all", "@bob deploy the build"]);
    assert!(!app.recall(&KeyEvent::from(KeyCode::Up)), "↑ picks in the list, it does not walk");
    // every word must be in it, in any case; a message of lines says how many more
    for c in "deploy @".chars() {
        app.key(KeyEvent::from(KeyCode::Char(c)));
    }
    assert_eq!(app.list(), [("Deploy it".to_owned(), "+1 lines".to_owned()), ("@bob deploy the build".to_owned(), String::new())]);
    // each of its words marked on its own, wherever it is, in any case;
    // not tern's filter, which marks the query as one run
    let layer = app.view().regions()[2].expect("the layer").to_json().to_string();
    assert!(layer.contains(r#"[{"t":"@","s":"strong"},{"t":"bob "},{"t":"deploy","s":"strong"},{"t":" the build"}]"#), "{layer}");
    assert!(layer.contains(r#"[{"t":"Deploy","s":"strong"},{"t":" it"}]"#) && !layer.contains(r#""filter""#), "{layer}");
    assert_eq!(marked("abc", &[]).len(), 1);
    // Enter takes the pick whole into the line, unsent
    app.key(KeyEvent::from(KeyCode::Down));
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!((app.input.text(), app.searching.is_none(), app.sent.len()), ("@bob deploy the build", true, 3));
    // nothing found: Enter sends nothing; Esc gives the draft back
    app.input.set("draft two".into());
    app.key(ctrl_r);
    for c in "zzz".chars() {
        app.key(KeyEvent::from(KeyCode::Char(c)));
    }
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!((app.input.text(), app.sent.len()), ("zzz", 3));
    app.key(KeyEvent::from(KeyCode::Esc));
    assert_eq!((app.input.text(), app.searching.is_none()), ("draft two", true));
}

#[test]
fn the_composer_bar_has_no_exit_segment() {
    let mut app = app();
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    app.paused = true;
    for (restart, expected) in [(None, "keys"), (Some("New build: /restart"), "restart")] {
        app.review.stale = restart;
        let bar = extras(&app);
        let keys: Vec<_> = bar["c"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|seg| seg["p"]["key"].as_str())
            .filter(|key| matches!(*key, "paused" | "keys" | "restart" | "exit"))
            .collect();
        assert_eq!(keys, ["paused", expected]);
    }
}

#[test]
fn the_browser_keeps_help_beside_the_restart_and_tern_does_not() {
    let keys = |app: &App| -> Vec<String> {
        extras(app)["c"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|seg| seg["p"]["key"].as_str())
            .filter(|key| matches!(*key, "keys" | "restart"))
            .map(str::to_owned)
            .collect()
    };
    let mut app = app();
    app.review.stale = Some("New build: /restart");
    // the first screen has no Help on either surface
    for browser in [false, true] {
        app.surface.browser = browser;
        assert_eq!(keys(&app), ["restart"], "browser {browser}");
    }
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    for (browser, stale, expected) in [
        (false, Some("New build: /restart"), &["restart"][..]),
        (true, Some("New build: /restart"), &["restart", "keys"][..]),
        (false, None, &["keys"][..]),
        (true, None, &["keys"][..]),
    ] {
        app.surface.browser = browser;
        app.review.stale = stale;
        assert_eq!(keys(&app), expected, "browser {browser}, restart {stale:?}");
    }
}

#[test]
fn a_new_build_stands_out_in_the_status_bar() {
    let mut app = app();
    // past the welcome, which has no inbox seg
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    app.review.stale = Some("New build: /restart");
    let seg = |app: &App| {
        let bar = extras(app);
        bar["c"].as_array().unwrap().iter().find(|s| s["p"]["key"] == "restart").cloned().expect("the restart seg")
    };
    // the strip has no band of its own: the screen shows through
    assert_eq!(extras(&app)["p"]["transparent"], true);
    let s = seg(&app);
    assert_eq!(
        (s["p"]["tone"].clone(), s["p"]["icon"].clone(), s["p"]["text"].clone()),
        (serde_json::json!("success"), serde_json::json!("repeat"), serde_json::json!("New build: /restart"))
    );
    // at the right, apart from the person's inbox at the left
    assert_eq!(s["p"]["side"], "right");
    // in the Keys seg's place
    let bar = extras(&app);
    assert!(!bar["c"].as_array().unwrap().iter().any(|s| s["p"]["key"] == "keys"));
    // while it builds it says so, in the same tone
    app.building = true;
    assert_eq!(seg(&app)["p"]["text"], "Building");
}

#[test]
fn a_notice_that_moves_the_work_is_a_card_easy_to_read() {
    let mut app = app();
    let card = |app: &mut App, topic: &str, text: &str| {
        let n = app.entry("collab", None, Kind::Notice, text.into(), String::new());
        app.entries[n].topic = topic.into();
        let tone = loud(&app.entries[n]).unwrap();
        serde_json::to_value(Node::from(loud_card(&app.entries[n], tone, None)).to_json()).unwrap()
    };
    // a review: the short head in its color, the title muted, the note plain and folded
    let c = card(
        &mut app,
        "review",
        "@bob approved task 92 by @claude (Tern: the board as a pill (mode hud)): read d3f0312.\nIt is done; its owner marks the branch ready when it is committed and rebased.",
    );
    assert_eq!((c["p"]["head"].clone(), c["p"]["tone"].clone()), (serde_json::json!("@bob approved task 92 by @claude"), serde_json::json!("success")));
    assert_eq!(c["c"][0]["p"]["spans"], serde_json::json!([{"t": "Tern: the board as a pill (mode hud)", "s": "dim"}]));
    assert_eq!(c["c"][1]["p"]["text"], "read d3f0312.");
    // a short note is whole; a long one folds to three lines
    assert!(c["p"]["preview"].is_null());
    let c = card(&mut app, "review", "@bob approved task 93 by @claude (t): one\ntwo\nthree\nfour");
    assert_eq!(c["p"]["preview"]["lines"], 3);
    // a done's receipt is a dim facts line, not the note
    let c = card(&mut app, "done", "@bob finished task 94 (fixed); @claude reviews it\n· 14m · $1.20");
    assert_eq!(c["c"][0]["p"]["text"], "(fixed); @claude reviews it");
    assert_eq!(c["c"][1]["p"]["spans"], serde_json::json!([{"t": "14m · $1.20", "s": "dim"}]));
    // a note's own "→ next" stays the note's
    let c = card(&mut app, "review", "@bob sent back task 95 by @claude (t): the lexer\n→ next: the parser");
    assert_eq!(c["c"][1]["p"]["text"], "the lexer\n→ next: the parser");
    assert!(c["c"][2].is_null());
    // a done notice: what the members are told is cut to who reviews
    let c = card(
        &mut app,
        "done",
        "@bob finished task 90 (7eeec7e: a sheet); @claude reviews it: look at the change, then call review with task 90 to approve it or send it back",
    );
    assert_eq!(c["p"]["head"], "@bob finished task 90");
    assert_eq!(c["c"][0]["p"]["text"], "(7eeec7e: a sheet); @claude reviews it");
    // a title with its own parentheses ends at the one that closes it
    let c = card(
        &mut app,
        "review",
        "@bob approved task 85 by @alice (After a restart every member goes on (robin #700): one holding nothing is woken too): read af3fe4c (it is fine).",
    );
    assert_eq!(c["c"][0]["p"]["spans"][0]["t"], "After a restart every member goes on (robin #700): one holding nothing is woken too");
    assert_eq!(c["c"][1]["p"]["text"], "read af3fe4c (it is fine).");
    // and a note with them stays whole
    let c = card(
        &mut app,
        "done",
        "@claude finished task 89 (after 50c7dcb (was 48b34dc, claude #709): restart); @bob reviews it: look at the change, then call review with task 89 to approve it or send it back",
    );
    assert_eq!(c["p"]["head"], "@claude finished task 89");
    assert_eq!(c["c"][0]["p"]["text"], "(after 50c7dcb (was 48b34dc, claude #709): restart); @bob reviews it");
    // a refused merge: the head up to its reason
    let c = card(&mut app, "merge", "@bob collab/bob does not fast-forward master: rebase it");
    assert_eq!(
        (c["p"]["head"].clone(), c["p"]["tone"].clone()),
        (serde_json::json!("@bob collab/bob does not fast-forward master"), serde_json::json!("warning"))
    );
}

#[test]
fn a_done_with_a_shot_shows_it_small_and_open() {
    let mut app = app();
    let n = app.entry("collab", None, Kind::Notice, "@bob finished task 90 (a seg); @claude reviews it: look at the change, then call review with task 90 to approve it or send it back\nshot: /r/.collab/shots/task-90-1.png".into(), String::new());
    app.entries[n].topic = "done".into();
    assert_eq!(shot_of(&app.entries[n]), Some("/r/.collab/shots/task-90-1.png"));
    // a png tern does not hold yet is not drawn
    let c = app.node(n, false, false).to_json();
    assert!(!c.to_string().contains("collab.shot"), "{c}");
    let path = "/r/.collab/shots/task-90-1.png";
    for ((w, h), (preview_w, preview_h)) in
        [((1200, 700), (360.0, 210.0)), ((400, 800), (120.0, 240.0)), ((900, 3600), (60.0, 240.0)), ((48, 32), (48.0, 32.0))]
    {
        let (w, h) = shot_preview_size(w, h);
        app.surface.shots.insert(path.into(), Some(("b1".into(), w, h)));
        let c = app.node(n, false, false).to_json();
        // the note without the path, then the image, unfolded and with the original blob
        assert_eq!(c["c"][0]["p"]["text"], "(a seg); @claude reviews it");
        assert_eq!(c["p"]["collapsed"], serde_json::Value::Null);
        let image = &c["c"][1];
        assert_eq!(image["k"], "image");
        assert_eq!(image["p"]["blob"], "b1");
        assert_eq!(image["p"]["path"], path);
        assert_eq!(image["p"]["w"], preview_w);
        assert_eq!(image["p"]["h"], preview_h);
    }
    assert_eq!(png_size(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\x04\xb0\0\0\x02\xbc"), Some((1200, 700)));
    assert_eq!(png_size(b"GIF89a"), None);
}

#[test]
fn tern_keys_reach_the_app_as_its_own() {
    let ctrl_c = Key { ctrl: true, ..Key::named("c") };
    assert_eq!(key_event(&ctrl_c), Some(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    let big_a = Key { shift: true, text: Some("A".into()), ..Key::named("a") };
    assert_eq!(key_event(&big_a).map(|k| k.code), Some(KeyCode::Char('A')));
    assert_eq!(key_event(&Key::named("page_up")).map(|k| k.code), Some(KeyCode::PageUp));
    assert_eq!(key_event(&Key::named("f5")), None);
    assert_eq!(key_event(&Key { meta: true, ..Key::named("t") }), None);
    let undo = Key { meta: true, ..Key::named("z") };
    assert_eq!(key_event(&undo), Some(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL)));
    let redo = Key { shift: true, ..undo };
    assert_eq!(key_event(&redo), Some(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL | KeyModifiers::SHIFT)));
}

#[test]
fn tern_shift_tab_moves_back_through_the_endpoint_fields() {
    use super::super::other_endpoints::{Action, Window};
    let home = tempfile::tempdir().unwrap();
    let mut w = Window::new(home.path().into(), false);
    assert!(!w.act(Action::Add));
    let tab = key_event(&Key::named("tab")).unwrap();
    let back = key_event(&Key { shift: true, ..Key::named("tab") }).unwrap();
    assert!(!w.key(tab));
    let name = w.focus();
    assert!(!w.key(tab));
    assert!(!w.key(back));
    assert_eq!(w.focus(), name, "Shift+Tab from Tern goes back one field");
}

#[test]
fn times_follow_the_clock_tern_reports() {
    let mut app = app();
    app.tern = true;
    let n = app.entry("carol", None, Kind::Post { to_me: false }, "[finding] hello".into(), "hello".into());
    app.entries[n].at = "15:05".into();
    let time = |app: &App| {
        let view = app.view();
        let [Some(main), ..] = view.regions() else { panic!("no main") };
        main.child_nodes().last().unwrap().props()["time"].as_str().unwrap().to_owned()
    };
    // no hello's hour12, or a 24-hour one: today's
    assert_eq!(time(&app), "15:05 · finding");
    app.surface.hour12 = true;
    assert_eq!(time(&app), "3:05 PM · finding");
    assert_eq!(app.surface.clock("00:30"), "12:30 AM");
    // what is no clock time stays
    assert_eq!(app.surface.clock("Dec 3"), "Dec 3");
    // a limit's reset on Spend, today
    let soon = (chrono::Local::now() + chrono::TimeDelta::minutes(1)).timestamp();
    let (mut h24, mut h12) = (String::new(), String::new());
    super::super::limit_reset(&mut h24, Some(soon), false);
    super::super::limit_reset(&mut h12, Some(soon), true);
    assert!(!h24.ends_with('M') && (h12.ends_with(" AM") || h12.ends_with(" PM")), "{h24} / {h12}");
}

#[test]
fn web_clock_formats_recorded_retry_and_reset_times_only_when_drawing() {
    let mut app = app();
    let retry = app.entry("alice", Some(0), Kind::Info, "@alice's turn failed; collab retries at 15:05".into(), "Overloaded".into());
    app.entries[retry].topic = "failed".into();
    let reset = app.entry("collab", None, Kind::Info, "The account's usage limit is reached · resets Fri 15:05".into(), "1 rejected".into());
    app.entries[reset].topic = "limit".into();
    for (browser, hour12, clock) in [(false, true, "15:05"), (true, false, "15:05"), (true, true, "3:05 PM")] {
        app.surface.browser = browser;
        app.surface.hour12 = hour12;
        let retry_card = app.node(retry, false, false).to_json().to_string();
        let reset_card = app.node(reset, false, false).to_json().to_string();
        assert!(retry_card.contains(&format!("retries at {clock}")), "{retry_card}");
        assert!(reset_card.contains(&format!("resets Fri {clock}")), "{reset_card}");
    }
    assert!(app.entries[retry].text.ends_with("retries at 15:05"));
    assert!(app.entries[reset].text.ends_with("resets Fri 15:05"));
}

#[test]
fn a_reply_streams_while_it_arrives_where_tern_paces_it() {
    let mut app = app();
    app.tern = true;
    let stream = |app: &App| {
        let view = app.view();
        let [Some(main), ..] = view.regions() else { panic!("no main") };
        main.child_nodes().last().unwrap().to_json()["c"].as_array().unwrap().iter().find(|c| c["p"]["key"] == "t").unwrap()["p"]["stream"].clone()
    };
    app.agent_event(0, AgentEvent::Delta("Fixed: the lexer ".into()));
    // a Tern that does not pace: the text as it is
    assert_eq!(stream(&app), serde_json::Value::Null);
    app.surface.pace = true;
    assert_eq!(stream(&app), serde_json::json!(true));
    // The model is done. Tern still writes the final text in the same node.
    app.agent_event(0, AgentEvent::Text("Fixed: the lexer stops at EOF.".into()));
    assert!(app.live[0].is_none());
    assert_eq!(stream(&app), true);
    let now = Instant::now();
    app.surface.replies.submitted(now, None);
    let end = app.surface.replies.next().unwrap();
    assert!(!app.surface.replies.tick(now));
    assert!(app.surface.replies.tick(end));
    assert_eq!(stream(&app), serde_json::Value::Null);
}

#[test]
fn a_thought_keeps_its_fold_and_streams_until_tern_finishes() {
    use crate::runtime::member::Preview;
    let mut app = app();
    app.tern = true;
    app.surface.pace = true;
    let delta = |s: &str| AgentEvent::Preview(Preview::ThoughtDelta(s.into()));
    app.agent_event(0, delta("Inspecting the parser."));
    let row = app.thoughts[0].row.unwrap();
    let thought = |app: &App| app.transcript_node(row, false, false, false).to_json()["c"][0].clone();
    assert_eq!(thought(&app)["p"]["collapsed"], true);
    assert_eq!(thought(&app)["c"][0]["p"]["stream"], true);
    app.filter = Filter::Group;
    app.agent_event(0, delta(" Next I will examine the lexer."));
    let main = |app: &App| app.view().regions()[0].as_ref().unwrap().to_json().to_string();
    assert!(!main(&app).contains("examine the lexer"));
    app.filter = Filter::All;
    assert!(main(&app).contains("examine the lexer"));
    assert_eq!(thought(&app)["p"]["collapsed"], true);
    app.agent_event(0, AgentEvent::Thinking("Inspecting the parser. Next I will examine the lexer.".into()));
    assert!(app.thoughts[0].row.is_none());
    assert_eq!(thought(&app)["c"][0]["p"]["stream"], true);
    app.surface.replies.submitted(Instant::now(), None);
    let next = app.surface.replies.next().unwrap();
    assert!(app.surface.replies.tick(next));
    assert_eq!(thought(&app)["p"]["collapsed"], true);
    assert!(thought(&app)["c"][0]["p"]["stream"].is_null());
}

#[test]
fn browser_marks_an_active_thought_without_advertising_pace() {
    use crate::runtime::member::Preview;
    let mut app = app();
    app.tern = true;
    app.agent_event(0, AgentEvent::Preview(Preview::ThoughtDelta("Check the parser.".into())));
    let row = app.thoughts[0].row.unwrap();
    let thought = |app: &App| app.transcript_node(row, false, false, true).to_json()["c"][0].clone();
    let tern = thought(&app);
    assert!(tern["p"]["live"].is_null());
    assert!(tern["p"]["author"].is_null());
    assert_eq!(tern["c"][0]["p"]["text"], "@alice · Check the parser.");
    app.surface.browser = true;
    assert_eq!(thought(&app)["p"]["live"], true);
    assert_eq!(thought(&app)["p"]["actor"]["text"], "alice");
    assert!(thought(&app)["p"]["author"].is_null());
    assert_eq!(thought(&app)["c"][0]["p"]["text"], "Check the parser.");
    assert!(thought(&app)["c"][0]["p"]["stream"].is_null());
    let unnamed = app.transcript_node(row, false, false, false).to_json();
    assert!(unnamed["c"][0]["p"]["author"].is_null());
    assert_eq!(unnamed["c"][0]["p"]["actor"], thought(&app)["p"]["actor"]);
    app.surface.browser = false;
    assert_eq!(thought(&app), tern);
    app.surface.browser = true;
    app.entries[row].text = "**First** and **last**".into();
    assert_eq!(thought(&app)["c"][0]["p"]["text"], "**First** and **last**");
    app.agent_event(0, AgentEvent::Thinking("**Compare headers**\n\nCheck the parser and lexer.".into()));
    assert!(thought(&app)["p"]["live"].is_null());
    assert_eq!(thought(&app)["c"][0]["p"]["text"], "**Compare headers**\n\nCheck the parser and lexer.");
    app.surface.browser = false;
    assert_eq!(thought(&app)["c"][0]["p"]["text"], "**@alice · Compare headers**\n\nCheck the parser and lexer.");
}

#[test]
fn paced_replies_keep_separate_deadlines_across_tools_and_transcript_trimming() {
    let mut app = app();
    app.tern = true;
    app.surface.pace = true;
    app.info("an old entry".into());
    let first = app.entries.len();
    for part in ["Long ", "answer. ", "One chunk at a time."] {
        app.agent_event(0, AgentEvent::Delta(part.into()));
    }
    app.agent_event(0, AgentEvent::Text("Long answer. One chunk at a time.".into()));
    let first_serial = app.entries[first].serial;
    let now = Instant::now();
    app.surface.replies.submitted(now, None);
    let first_end = app.surface.replies.next().unwrap();

    app.agent_event(0, AgentEvent::ToolUse { id: "tool".into(), name: "Bash".into(), input: serde_json::json!({"command":"true"}) });
    app.agent_event(0, AgentEvent::ToolResult { id: "tool".into(), is_error: false, text: "ok".into() });
    app.agent_event(0, AgentEvent::Delta("The original text. ".repeat(50)));
    app.agent_event(0, AgentEvent::Text(format!("Revised text. {}", "Another sentence. ".repeat(50))));
    let second = app.entries.len() - 1;
    let second_serial = app.entries[second].serial;
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    app.drop_oldest(1);
    let body = |app: &App, at| {
        let node = app.transcript_node(at, false, false, false);
        node.child_nodes().iter().find(|n| n.kind() == "md").unwrap().to_json()
    };
    assert_eq!(app.entries[first - 1].serial, first_serial);
    assert_eq!(app.entries[second - 1].serial, second_serial);
    assert_eq!(body(&app, first - 1)["p"]["stream"], true);
    assert_eq!(body(&app, second - 1)["p"]["stream"], true);
    assert!(body(&app, second - 1)["p"]["text"].as_str().unwrap().starts_with("Revised text."));
    app.surface.replies.submitted(now, None);
    assert!(app.surface.replies.tick(first_end));
    assert_eq!(body(&app, first - 1)["p"]["stream"], serde_json::Value::Null);
    assert_eq!(body(&app, second - 1)["p"]["stream"], true);
    assert!(app.surface.replies.tick(now + Duration::from_secs(3)));
    assert_eq!(body(&app, second - 1)["p"]["stream"], serde_json::Value::Null);
}

#[test]
fn paced_reply_stores_only_the_masked_final_text_and_does_not_survive_a_hidden_pane() {
    let mut app = app();
    app.tern = true;
    app.surface.pace = true;
    app.agent_event(0, AgentEvent::Delta("The draft. ".repeat(100)));
    app.agent_event(0, AgentEvent::Text("The revised reply has token ghp_fixture0123456789abcdef".into()));
    let serial = app.entries.last().unwrap().serial;
    assert!(app.surface.replies.contains(serial));
    let saved = &app.entries.last().unwrap().text;
    assert!(saved.starts_with("The revised reply") && saved.contains("[secret]") && !saved.contains("fixture"));

    let mut visible = true;
    let event = serde_json::json!({"ev":"visible","sf":"s1","visible":false}).as_object().unwrap().clone();
    app.terminal_event(Event::decode(event), "s1", &mut visible);
    assert!(!visible && !app.surface.replies.contains(serial));
    let ix = app.entries.len();
    app.agent_event(0, AgentEvent::Text("While hidden".into()));
    assert!(!app.surface.replies.contains(app.entries[ix].serial));
    assert_eq!(app.entries[ix].text, "While hidden");
}

#[test]
fn discarded_reply_stops_pacing_and_restarted_transcript_keeps_the_complete_reply() {
    use crate::runtime::member::ApiAttempt;
    let dir = tempfile::tempdir().unwrap();
    let mut first = app();
    first.paths.data = dir.path().to_path_buf();
    first.tern = true;
    first.surface.pace = true;
    first.agents[0].works();
    first.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Begin));
    first.agent_event(0, AgentEvent::Text("Discard this".into()));
    let discarded = first.entries.last().unwrap().serial;
    assert!(first.surface.replies.contains(discarded));
    first.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Discard(None)));
    assert!(!first.surface.replies.contains(discarded));
    first.agent_event(0, AgentEvent::Text("Keep the whole final reply".into()));
    let kept = first.entries.last().unwrap().serial;
    first.stop_named(&[first.agents[0].name.clone()]);
    first.agent_event(0, AgentEvent::Exited);
    first.keep().unwrap();
    assert!(first.surface.replies.contains(kept));
    let now = Instant::now();
    first.surface.replies.submitted(now, None);
    assert!(first.surface.replies.tick(now + Duration::from_secs(3)));

    let mut resumed = app();
    resumed.paths.data = dir.path().to_path_buf();
    resumed.tern = true;
    resumed.surface.pace = true;
    assert!(resumed.restore());
    let ix = resumed.entries.iter().position(|e| e.text == "Keep the whole final reply").unwrap();
    let node = resumed.transcript_node(ix, false, true, false);
    let body = node.child_nodes().iter().find(|n| n.kind() == "md").unwrap();
    assert_eq!(body.props()["text"], "Keep the whole final reply");
    assert!(!body.props().contains_key("stream"));
    assert!(resumed.entries.iter().all(|e| e.text != "Discard this"));
}

#[test]
fn final_reply_pacing_excludes_terminal_old_tern_and_posts() {
    for (tern, pace) in [(false, false), (true, false), (true, true)] {
        let mut app = app();
        app.tern = tern;
        app.surface.pace = pace;
        app.agent_event(0, AgentEvent::Text("A complete model reply".into()));
        assert_eq!(app.surface.replies.contains(app.entries.last().unwrap().serial), tern && pace);
        let post = app.entry("alice", Some(0), Kind::Post { to_me: false }, "[answer] A complete group post".into(), String::new());
        let node = app.transcript_node(post, false, true, false);
        let body = node.child_nodes().iter().find(|n| n.kind() == "md").unwrap();
        assert!(!body.props().contains_key("stream"));
    }
}

#[test]
fn the_stream_is_drawn_as_messages_and_tool_cards() {
    let mut app = app();
    // collab's notices in a row are one block
    for who in ["@carol", "@dan"] {
        let n = app.entry("collab", None, Kind::Notice, format!("{who} joined"), String::new());
        app.entries[n].topic = "join".into();
    }
    app.entry("carol", None, Kind::Post { to_me: false }, "[finding] hello".into(), "hello".into());
    app.entry(
        "alice",
        Some(0),
        Kind::Tool(ToolState::Failed),
        "Bash cargo test · 5.1s → exit 101: error[E0425]".into(),
        "{}\n\n── result ──\nExit code 101\nCompiling\nerror[E0425]".into(),
    );
    app.entry("robin", None, Kind::Mine, "@alice look".into(), String::new());
    app.input.set("hé".into());
    let view = app.view();
    let [Some(main), Some(dock), _] = view.regions() else { panic!("no main or dock") };
    let kinds: Vec<&str> = main.child_nodes().iter().map(|n| n.kind()).collect();
    assert_eq!(kinds[kinds.len() - 3..], ["message", "tool", "message"]);
    // a message carries its author's avatar, colored from the name
    let carol = main.child_nodes()[kinds.len() - 3].child_nodes();
    assert_eq!((carol[0].kind(), &carol[0].props()["seed"]), ("avatar", &serde_json::json!("carol")));
    // its kind goes by the time, out of the text
    assert!(main.child_nodes()[kinds.len() - 3].props()["time"].as_str().unwrap().ends_with(" · finding"));
    assert_eq!(carol[1].props()["text"], "hello");
    // joins in a row are one work step, as a tool call's
    let joins = &main.child_nodes()[kinds.len() - 4];
    assert_eq!((joins.kind(), &joins.props()["key"]), ("tool", &serde_json::json!(0)));
    assert_eq!(joins.props()["title"], "@carol, @dan joined");
    // one that went wrong stays a card, in its color, between steps
    let n = app.entry("collab", None, Kind::Notice, "@bob sent back task 1 by @carol (Docs: the flow (robin #1)): a finding".into(), String::new());
    app.entries[n].topic = "review".into();
    let n = app.entry("collab", None, Kind::Notice, "@dan left".into(), String::new());
    app.entries[n].topic = "leave".into();
    let view = app.view();
    let tail: Vec<String> = view.regions()[0].unwrap().child_nodes().iter().rev().take(2).map(|n| serde_json::to_string(&n.to_json()).unwrap()).collect();
    assert!(tail[1].contains("sent back") && tail[1].contains(r#""warning""#), "{}", tail[1]);
    assert!(tail[0].contains(r#""k":"tool""#) && tail[0].contains("@dan left"), "{}", tail[0]);
    // and it is a toast too, its head with the task's title under it
    let toast = view.regions()[1].unwrap().child_nodes().iter().find(|n| n.kind() == "toast").expect("a toast");
    let p = toast.props();
    assert_eq!(
        (&p["text"], &p["sub"], &p["tone"]),
        (&serde_json::json!("@bob sent back task 1 by @carol"), &serde_json::json!("Docs: the flow (robin #1)"), &serde_json::json!("error"))
    );
    // news of a task has no Open: only a message does
    assert!(p.get("action").is_none() && p.get("label").is_none(), "{p:?}");
    // every message can be copied; the latest reply keeps the button up
    let messages: Vec<&Node<Msg>> = view.regions()[0].unwrap().child_nodes().iter().filter(|n| n.kind() == "message").collect();
    assert!(messages.iter().all(|m| m.props()["actions"][0]["act"] == "copy"));
    assert_eq!(messages.iter().filter(|m| m.props().get("reveal").is_some_and(|r| r == "always")).count(), 1);
    // green is only for what went through
    for (topic, text, want) in [
        ("merge", "merged collab/bob into master (a..b): 1 file changed", "success"),
        ("merge", "@bob collab/bob does not fast-forward master: rebase it", "warning"),
        ("review", "@bob approved task 1 by @carol", "success"),
        ("review", "@alex cannot review task 1 by @carol; @bob reviews it", "info"),
    ] {
        let n = app.entry("collab", None, Kind::Notice, text.into(), String::new());
        app.entries[n].topic = topic.into();
        assert_eq!(loud(&app.entries[n]).map(|t| serde_json::to_value(t).unwrap()), Some(serde_json::json!(want)), "{text}");
    }
    let tool = &main.child_nodes()[kinds.len() - 2];
    assert_eq!(tool.props()["status"], "error");
    assert_eq!(tool.props()["target"], "cargo test");
    assert_eq!(tool.props()["targetKind"], "command");
    assert_eq!(tool.props()["name"], "bash");
    // the time is tern's timer, not text
    assert_eq!(tool.props()["meta"], serde_json::json!(["@alice"]));
    // the exit code is tern's chip; the output folds under the card, a
    // failure's last lines showing
    assert_eq!(tool.props()["exit"], 101);
    // the error is in those lines, not said again in the head
    assert!(tool.props().get("note").is_none());
    // an older one, its output no longer held, still says it
    let line = tool_line("Bash cargo test → exit 101: error[E0425]");
    assert_eq!(tool_card_parts(Some("alice"), line, ToolStyle::from_heading("Bash", ""), "error", 0, true, false).props()["note"], "error[E0425]");
    assert_eq!((tool.props()["collapsed"].clone(), tool.props()["preview"]["tail"].clone()), (serde_json::json!(true), serde_json::json!(3)));
    assert_eq!(tool.child_nodes()[0].props()["text"], "Compiling\nerror[E0425]");
    assert_eq!(main.child_nodes()[kinds.len() - 1].props()["side"], "end");
    // the person's own message has no face
    assert!(main.child_nodes()[kinds.len() - 1].child_nodes().iter().all(|n| n.kind() != "avatar"));
    let composer = dock.child_nodes().iter().find(|n| n.props().get("role").is_some_and(|r| r == "omp.editor")).expect("composer");
    let [lead, ed, bar] = composer.child_nodes() else { panic!("the composer has a hidden lead before its editor and bar") };
    assert_eq!(lead.kind(), "col");
    assert_eq!(lead.props()["hidden"], true);
    assert!(lead.child_nodes().is_empty());
    assert_eq!(bar.props()["role"], "omp.composer.bar");
    assert_eq!(ed.kind(), "editor");
    assert_eq!(ed.props()["text"], "hé");
    assert_eq!(ed.props()["cursor"], 2);
    // the task panel and the picked item of the / list show over the stream
    app.panel = Some((Panel::Tasks, 0));
    app.input.set("/".into());
    app.pick = 1;
    let view = app.view();
    let dock = view.regions()[1].unwrap();
    let kinds: Vec<&str> = dock.child_nodes().iter().map(|n| n.kind()).collect();
    assert_eq!(kinds, ["toast", "row", "col", "col"]);
    // the panel is a sheet at the right that a click outside closes
    let layer = view.regions()[2].expect("the layer");
    let sheet = &layer.child_nodes()[0];
    assert_eq!(
        (sheet.kind(), &sheet.props()["side"], &sheet.props()["actions"]["outside"]),
        ("overlay", &serde_json::json!("right"), &serde_json::json!("close"))
    );
    // the list rises from the composer's caret, over the stream, not in the dock
    let ac = &layer.child_nodes()[1];
    assert_eq!((ac.kind(), &ac.props()["anchor"]), ("overlay", &serde_json::json!({"caret": EDITOR})));
    let list = &ac.child_nodes()[0].child_nodes()[0];
    assert_eq!(list.props()["selected"], format!("{LIST}.1"));
    assert!(list.props()["max"].is_object());
    // the members card says what each holds
    let mut t = String::new();
    app.hub.add_task("Docs: the merge flow", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.add_task("Docs: the panel", "robin", Some(1), &[], i64::MAX, &mut t).unwrap();
    app.hub.add_task("Docs: the poll", "robin", Some(1), &[], i64::MAX, &mut t).unwrap();
    app.hub.add_task("Fix the build", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.add_task("Docs: the tray", "robin", Some(1), &[], i64::MAX, &mut t).unwrap();
    app.hub.write(|s| s.drop_task(2, "robin", "not needed", &mut t)).unwrap();
    app.hub.add_task("Fix the docs", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.write(|s| s.claim(3, "alice", &mut t)).unwrap();
    // the board as a checklist: a task with parts is a phase, a part
    // that left the board still counts in its ring; newest first
    // throughout, whatever their state
    app.panel = Some((Panel::Tasks, 0));
    let view = app.view();
    let list = view.regions()[2].unwrap().child_nodes()[0].child_nodes()[0].props().clone();
    assert_eq!(list["phases"][0]["title"], "task 1 · open · Docs: the merge flow");
    let items: Vec<(&str, &str)> =
        list["phases"][0]["items"].as_array().unwrap().iter().map(|i| (i["text"].as_str().unwrap(), i["status"].as_str().unwrap())).collect();
    assert_eq!(items, [("5 · Docs: the tray", "pending"), ("3 · Docs: the poll", "active"), ("2 · Docs: the panel", "dropped")]);
    assert_eq!(list["phases"][1]["title"], "other tasks");
    assert_eq!(
        (&list["phases"][1]["items"][0]["text"], &list["phases"][1]["items"][1]["text"]),
        (&serde_json::json!("6 · Fix the docs"), &serde_json::json!("4 · Fix the build"))
    );
    // a task's measurements in its note, first to last, once their
    // notice comes: no board line changed (poll 11)
    for (task, name, value, unit) in [(3, "q6", 12.5, Some("ms")), (3, "q6", 9.0, Some("ms")), (3, "q6", 7.25, Some("ms")), (6, "rows", 40.0, None)] {
        app.hub.add_metric(task, "alice", name, value, unit, None, None).unwrap();
    }
    app.posted(crate::runtime::hub::Posted {
        id: 90,
        author: crate::runtime::hub::SYSTEM.into(),
        kind: "metric".into(),
        body: "@alice measured task 3".into(),
        mentions: vec![],
        about: Default::default(),
    });
    let view = app.view();
    let list = view.regions()[2].unwrap().child_nodes()[0].child_nodes()[0].props().clone();
    assert_eq!(list["phases"][0]["items"][1]["note"], "@alice · q6 12.5 → 7.25 ms (3)");
    assert_eq!(list["phases"][1]["items"][0]["note"], "rows 40");
    // a done card charts each measurement its task has more than one of
    let n = app.entry("collab", None, Kind::Notice, "@alice finished task 3 (faster); @bob reviews it".into(), String::new());
    app.entries[n].topic = "done".into();
    let card = app.node(n, false, false).to_json();
    let chart = card.to_string();
    assert!(chart.contains(r#""kind":"line""#) && chart.contains(r#""summary":"q6 12.5 → 7.25 ms (3)""#) && chart.contains(r#""unit":"ms""#), "{chart}");
    assert!(chart.contains(r#"{"value":12.5},{"value":9.0},{"value":7.25}"#), "{chart}");
    // ones measured since, once their notice comes, are read again
    for v in [3.0, 2.0] {
        app.hub.add_metric(9, "alice", "size", v, Some("MB"), None, None).unwrap();
    }
    app.posted(crate::runtime::hub::Posted {
        id: 91,
        author: crate::runtime::hub::SYSTEM.into(),
        kind: "metric".into(),
        body: "@alice measured task 9".into(),
        mentions: vec![],
        about: Default::default(),
    });
    let later = app.entry("collab", None, Kind::Notice, "@alice finished task 9 (smaller); @bob reviews it".into(), String::new());
    app.entries[later].topic = "done".into();
    assert!(app.node(later, false, false).to_json().to_string().contains(r#"{"value":3.0},{"value":2.0}"#));
    // one measured once draws no chart
    let one = app.entry("collab", None, Kind::Notice, "@alice finished task 6 (rows); @bob reviews it".into(), String::new());
    app.entries[one].topic = "done".into();
    assert!(!app.node(one, false, false).to_json().to_string().contains(r#""kind":"line""#));
    // closed, the board is a pill over the composer, from the same phases
    app.panel = None;
    let view = app.view();
    let dock: Vec<&Node<Msg>> = view.regions()[1].unwrap().child_nodes().iter().collect();
    // at the right of omp's activity row, over the tray and the composer
    let hud = dock.iter().position(|n| n.props().get("role") == Some(&serde_json::json!("omp.hud.activity"))).expect("the activity row");
    assert!(hud < dock.iter().position(|n| n.props().get("role") == Some(&serde_json::json!("omp.editor"))).unwrap());
    let pill = dock[hud].child_nodes().last().expect("the pill");
    assert_eq!((pill.kind(), &pill.props()["mode"], &pill.props()["role"]), ("checklist", &serde_json::json!("hud"), &serde_json::json!("omp.hud.todo")));
    assert_eq!(pill.props()["phases"], list["phases"]);
    app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
    app.panel = Some((Panel::Members, 0));
    let view = app.view();
    let card = &view.regions()[2].unwrap().child_nodes()[0];
    assert_eq!((card.kind(), &card.props()["title"]), ("picker", &serde_json::json!("Members")));
    // Claude's models by its company's mark, none of the codex wrapper's;
    // a click on one switches the member to it
    let s = card.to_json().to_string();
    assert!(!s.contains("openai/") && s.contains(r#"{"text":"opus","icon":"provider:anthropic"}"#), "{s}");
    app.on_msg(Msg::SetModel(0, "haiku".into()));
    assert_eq!(app.agents[0].model.as_deref(), Some("haiku"));
    app.on_msg(Msg::SetModel(0, "default".into()));
    // the picked member, the first, is a tern agent row in the preview: state, the task it holds, the tool it runs, its stats
    app.agents[0].status = crate::agents::Status::Working;
    app.agents[0].since = Some(Instant::now());
    app.agents[0].doing = Some("Bash cargo test".into());
    (app.agents[0].context, app.agents[0].window) = (50_000, 200_000);
    // a branch even with the main checkout says so too, as the ratatui panel
    app.branches.insert("alice".into(), (0, 0));
    let view = app.view();
    let preview = &view.regions()[2].unwrap().child_nodes()[0].child_nodes()[0];
    let alice = preview.child_nodes().iter().find(|n| n.kind() == "agent").expect("the member row");
    let p = serde_json::to_string(alice.props()).unwrap();
    for want in [
        r#""name":"@alice""#,
        r#""status":"running""#,
        r#""task":"task 1 (@alice) Docs: the merge flow""#,
        r#""context":0.25"#,
        r#""tool":{"name":"bash","intent":"cargo test"}"#,
    ] {
        assert!(p.contains(want), "{want} missing: {p}");
    }
    let row = alice.to_json().to_string();
    assert!(row.contains(r#"{"t":"context 25% (50k of 200k tokens) · collab/alice even with the main checkout","s":"dim"}"#), "{row}");
    // its other task under it, dim too
    assert!(row.contains(r#"{"t":"task 3 ⊂ 1 (@alice) Docs: the poll","s":"dim"}"#), "{row}");
    // no role, no word; its role as tern's agent type
    assert!(!p.contains(r#""agent":"#), "{p}");
    app.hub.set_roles(vec![("alice".into(), crate::runtime::hub::Role::Writer)]);
    let view = app.view();
    let preview = &view.regions()[2].unwrap().child_nodes()[0].child_nodes()[0];
    let alice = preview.child_nodes().iter().find(|n| n.kind() == "agent").expect("the member row");
    assert_eq!(alice.props()["agent"], "writer");
    app.hub.set_roles(Vec::new());
    // as omp's model selector: the members in the rail,
    // and the picked one's models as rows, the one it runs on checked
    let props = |app: &App| app.view().regions()[2].unwrap().child_nodes()[0].props().clone();
    let p = props(&app);
    let rail: Vec<_> = p["scopes"].as_array().unwrap().iter().map(|s| s["label"].as_str().unwrap().to_owned()).collect();
    assert_eq!(rail, app.agents.iter().map(|a| format!("@{}", a.name)).collect::<Vec<_>>());
    assert_eq!((&p["scope"], &p["current"], &p["selected"]), (&serde_json::json!("alice"), &serde_json::json!(["default"]), &serde_json::json!("default")));
    let models: Vec<_> = p["items"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap()).collect();
    assert!(models.into_iter().eq(app.picker_models().map(|(m, _)| m)));
    assert!(p.get("strip").is_none(), "{p:?}");
    // a member picked in the rail that is gone: the first again
    app.agents[0].model = Some("opus".into());
    app.crew = Some("gone".into());
    let p = props(&app);
    assert_eq!((&p["scope"], &p["current"]), (&serde_json::json!("alice"), &serde_json::json!(["opus"])));
    // an open poll shows in the status bar and the task panel
    app.submit("/poll Sub-agents? | yes | no");
    app.panel = Some((Panel::Tasks, 0));
    let view = app.view();
    let [_, Some(dock), Some(layer)] = view.regions() else { panic!("no dock or layer") };
    let (dock, layer) = (serde_json::to_string(&dock.to_json()).unwrap(), serde_json::to_string(&layer.to_json()).unwrap());
    assert!(dock.contains("poll 1 · vote · Sub-agents?") && layer.contains("**poll 1** · 0/0 voted"), "{dock}\n{layer}");
}

/// A terminal that says hello as tern does, with plenty of credits, and
/// counts what is written.
struct Fake(std::rc::Rc<std::cell::Cell<usize>>, Vec<Vec<u8>>);

impl tern_sdk::term::Terminal for Fake {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.set(self.0.get() + bytes.len());
        if bytes.windows(7).any(|w| w == b"tsp;q;{") {
            let hello = r#"{"r":"hello","v":1,"term":"tern","ver":"0.4.3","kinds":["col","text","el"],"features":["flow"],"apc":1048576,"credits":1000000,"cols":160,"dark":true,"reduceMotion":false}"#;
            self.1.insert(0, format!("\x1b_tsp;r;{hello}\x1b\\\x1b[?62;52;c").into_bytes());
        }
        Ok(())
    }
    fn read(&mut self, buf: &mut [u8], _: Option<Duration>) -> io::Result<Option<usize>> {
        if self.1.is_empty() {
            return Ok(None);
        }
        let c = self.1.remove(0);
        buf[..c.len()].copy_from_slice(&c);
        Ok(Some(c.len()))
    }
    fn modes(&mut self, _: bool, _: bool) {}
    fn restore(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn waker(&self) -> Option<tern_sdk::Waker> {
        None
    }
}

/// What the view costs each frame with runs of steps: alice's edits and
/// commands in a row, then one of bob's, 150 times. STEPS_THOUGHTS=1 adds
/// a thought between two shell calls. STEPS_LONG=1 uses long tool runs.
/// FRAMES=0
/// and FRAMES=n under `perf stat -e instructions:u` give a frame's
/// instructions. Build the unoptimized binary with `cargo nextest list`.
#[test]
#[ignore]
fn steps_cost() {
    use crate::runtime::member::AgentEvent;
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = App::offline(&["alice", "bob"]);
    let call = |app: &mut App, who: usize, id: String, name: &str, input: serde_json::Value| {
        app.agent_event(who, AgentEvent::ToolUse { id: id.clone(), name: name.into(), input });
        app.agent_event(who, AgentEvent::ToolResult { id, is_error: false, text: "ok".into() });
    };
    if std::env::var_os("STEPS_LONG").is_some() {
        for turn in 0..10 {
            for step in 0..24 {
                call(&mut app, 0, format!("{turn}.{step}"), "Bash", serde_json::json!({ "command": format!("printf 'check {step}'") }));
            }
            app.agent_event(0, AgentEvent::Text("Checks complete.".into()));
        }
    } else {
        let thoughts = std::env::var_os("STEPS_THOUGHTS").is_some();
        for i in 0..150 {
            let edit = |n: usize| serde_json::json!({ "file_path": format!("/x/{i}.rs"), "old_string": format!("a{n}"), "new_string": "b\nc" });
            call(&mut app, 0, format!("a{i}"), "Edit", edit(0));
            call(&mut app, 0, format!("b{i}"), "Bash", serde_json::json!({ "command": format!("cargo test {i}") }));
            if thoughts {
                app.agent_event(0, AgentEvent::Thinking("**Check the result**\n\nRead the summary before moving on.".into()));
                call(&mut app, 0, format!("t{i}"), "Bash", serde_json::json!({ "command": "git status --short" }));
            }
            call(&mut app, 0, format!("c{i}"), "Edit", edit(1));
            call(&mut app, 1, format!("d{i}"), "Edit", edit(2));
        }
    }
    let n: u64 = std::env::var("FRAMES").ok().and_then(|n| n.parse().ok()).unwrap_or(500);
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        drop(std::hint::black_box(app.view()));
    }
    let took = start.elapsed() / n.max(1) as u32;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n.max(1), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n.max(1));
    println!("view: {allocs} allocations, {bytes} bytes, {took:?} per frame");
}

#[test]
fn spend_says_a_claude_member_on_an_api_key_and_that_its_limits_do_not_come() {
    use super::super::{CLAUDE_NO_LIMITS, CLAUDE_PLAN, CLAUDE_ROUTE_UNKNOWN, buffer_text, staged};
    // claude and bob are Claude Code members, alice an OpenAI one; "" is
    // a member with no init yet; "none" pays as its login,
    // "console" is "none" with a Console (API) login
    let draw = |sources: [&str; 2]| {
        use crate::store::Paid;
        let mut app = TerminalApp::new(staged("spend").unwrap());
        for (i, source) in [0, 2].into_iter().zip(sources) {
            let (source, login) = match source {
                "console" => ("none", Paid::Api),
                "none" => ("none", Paid::Plan),
                s => (s, Paid::Unknown),
            };
            app.agents[i].init = (!source.is_empty()).then(|| crate::runtime::member::Init { key_source: source.into(), ..Default::default() });
            app.agents[i].login = login;
        }
        let Ok(mut term) = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 60));
        term.draw(|f| app.draw(f)).unwrap();
        let tern = app.spend().iter().map(|n| n.to_json().to_string()).collect::<String>();
        (buffer_text(term.backend().buffer(), false), tern)
    };
    let row = |text: &str, name: &str| text.lines().find(|r| r.contains(name)).unwrap_or_else(|| panic!("{name}: {text}")).to_owned();
    // both on a key: the API's dollars, and one line for the limits Claude
    // Code does not send; no plan row nor limit bar; a row the API's
    // dollars only, not its $6.40 and $2.20 from before
    let (text, tern) = draw(["ANTHROPIC_API_KEY", "ANTHROPIC_API_KEY"]);
    let api = "$0.00 API";
    assert!(row(&text, "@claude ·").contains(api) && row(&text, "@bob ·").contains(api), "{text}");
    for both in [&text, &tern] {
        assert!(both.contains("Claude API · $0.00") && both.contains(CLAUDE_NO_LIMITS), "{both}");
        assert!(!both.contains("5-hour limit") && !both.contains(CLAUDE_PLAN), "{both}");
        assert!(both.contains("$6.40 reported") && both.contains("$2.20 reported"), "{both}");
    }
    assert!(tern.contains(api), "{tern}");
    // a Console login and a key: both the API
    let (text, tern) = draw(["console", "ANTHROPIC_API_KEY"]);
    assert!(row(&text, "@claude ·").contains(api) && row(&text, "@bob ·").contains(api), "{text}");
    assert!(text.contains(CLAUDE_NO_LIMITS) && tern.contains(CLAUDE_NO_LIMITS) && tern.contains(api), "{text}{tern}");
    // "none" whose login is not known yet: neither plan nor API
    let mut app = staged("spend").unwrap();
    app.agents[0].init = Some(crate::runtime::member::Init { key_source: "none".into(), ..Default::default() });
    app.agents[0].login = crate::store::Paid::Unknown;
    assert_eq!(app.spend_member_value(&app.agents[0]), "login not known");
    // both on the subscription: the plan row and its limits, no API line;
    // a row names the plan, no dollars
    let (text, tern) = draw(["none", "none"]);
    assert!(row(&text, "@claude ·").contains("Claude plan") && row(&text, "@bob ·").contains("Claude plan"), "{text}");
    for both in [&text, &tern] {
        assert!(both.contains(CLAUDE_PLAN) && both.contains("5-hour limit"), "{both}");
        assert!(!both.contains("Claude API") && !both.contains(CLAUDE_NO_LIMITS), "{both}");
    }
    // one on a key, one on the subscription: the section says the route
    // is not known and shows neither; each row its own route
    let (text, tern) = draw(["ANTHROPIC_API_KEY", "none"]);
    assert!(row(&text, "@claude ·").contains(api) && row(&text, "@bob ·").contains("Claude plan"), "{text}");
    for both in [&text, &tern] {
        assert!(both.contains(CLAUDE_ROUTE_UNKNOWN), "{both}");
        for not in ["Claude API", CLAUDE_NO_LIMITS, CLAUDE_PLAN, "5-hour limit"] {
            assert!(!both.contains(not), "{not}: {both}");
        }
    }
    // not started: the route not known, no API dollars on a row
    let (text, tern) = draw(["", ""]);
    assert!(!row(&text, "@claude ·").contains("API") && !row(&text, "@bob ·").contains("API"), "{text}");
    assert!(!text.contains("5-hour limit") && text.contains(CLAUDE_ROUTE_UNKNOWN), "{text}");
    assert!(tern.contains(CLAUDE_ROUTE_UNKNOWN), "{tern}");
}

/// Spend has a section per provider under its heading, OpenAI then
/// Claude; the ChatGPT plan row only while a member is on the plan now.
#[test]
fn spend_puts_each_provider_under_its_heading() {
    use super::super::{CLAUDE_NO_LIMITS, CLAUDE_PLAN, PLAN_USAGE, buffer_text, staged};
    use crate::harness::openai::pricing::{Estimate, Total};
    // claude and bob are Claude Code members, alice an OpenAI one
    let draw = |api: bool, claude_key: bool, alice: crate::harness::Kind| {
        let mut app = TerminalApp::new(staged("spend").unwrap());
        app.agents[1].harness = alice;
        let source = if claude_key { "ANTHROPIC_API_KEY" } else { "none" };
        for i in [0, 2] {
            app.agents[i].init = Some(crate::runtime::member::Init { key_source: source.into(), ..Default::default() });
        }
        if alice == crate::harness::Kind::OpenAi {
            // a plan request and an API one, both earlier
            app.hub.api_spend.record("alice", Total { api: Estimate::count("gpt-5.4", 1, [100, 0, 10], 100), plan_requests: 1, tokens: [100, 0, 10] });
            app.hub.api_spend.select_api(api);
        }
        let Ok(mut term) = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 60));
        term.draw(|f| app.draw(f)).unwrap();
        let tern = app.spend().iter().map(|n| n.to_json().to_string()).collect::<String>();
        (buffer_text(term.backend().buffer(), false), tern)
    };
    let at = |s: &str, want: &str| s.find(want).unwrap_or_else(|| panic!("{want} missing: {s}"));
    // every member on an API key: no plan row, OpenAI's section first
    let (text, tern) = draw(true, true, crate::harness::Kind::OpenAi);
    assert!(at(&text, "│OpenAI ") < at(&text, "│OpenAI API · ") && at(&text, "OpenAI API") < at(&text, "│Claude "), "{text}");
    assert!(at(&text, "│Claude ") < at(&text, CLAUDE_NO_LIMITS) && !text.contains(PLAN_USAGE), "{text}");
    assert!(at(&tern, "limits-OpenAI") < at(&tern, "api-usage") && at(&tern, "api-exclusions") < at(&tern, "limits-Claude"), "{tern}");
    assert!(at(&tern, "limits-Claude") < at(&tern, CLAUDE_NO_LIMITS) && !tern.contains(PLAN_USAGE), "{tern}");
    // on the plan now, with API spend from before: the plan row alone
    // under OpenAI
    let (text, tern) = draw(false, false, crate::harness::Kind::OpenAi);
    assert!(at(&text, "│OpenAI ") < at(&text, PLAN_USAGE) && at(&text, PLAN_USAGE) < at(&text, "│Claude ") && !text.contains("OpenAI API"), "{text}");
    assert!(at(&text, "│Claude ") < at(&text, CLAUDE_PLAN) && at(&text, CLAUDE_PLAN) < at(&text, "5-hour limit"), "{text}");
    assert!(!text.contains(CLAUDE_NO_LIMITS) && !text.contains("Claude API"), "{text}");
    assert!(at(&tern, "limits-OpenAI") < at(&tern, PLAN_USAGE) && at(&tern, PLAN_USAGE) < at(&tern, "limits-Claude"), "{tern}");
    assert!(!tern.contains("api-usage") && !tern.contains("api-exclusions") && !tern.contains("claude-api"), "{tern}");
    // Claude members only: no OpenAI heading
    let (text, tern) = draw(false, false, crate::harness::Kind::Claude);
    assert!(!text.contains("│OpenAI") && !text.contains(PLAN_USAGE) && at(&text, "│Claude ") < at(&text, "5-hour limit"), "{text}");
    assert!(!tern.contains("limits-OpenAI") && at(&tern, "limits-Claude") < at(&tern, "5-hour limit"), "{tern}");
}

#[test]
fn claude_names_its_fable_weekly_limit_in_both_views_and_the_warning() {
    use crate::runtime::member::{AgentEvent, Init};
    let mut app = TerminalApp::offline(&["ann"]);
    app.agents[0].init = Some(Init { key_source: "none".into(), ..Default::default() });
    app.agents[0].login = crate::store::Paid::Plan;
    let events = crate::harness::claude::events(serde_json::json!({
        "type": "rate_limit_event",
        "rate_limit_info": { "unifiedWindows": {
            "seven_day": { "utilization": 0.91, "resetsAt": 1_800_000_000, "status": "allowed" },
            "seven_day_overage_included": { "utilization": 0.85, "resetsAt": 1_800_000_000, "status": "allowed_warning" },
            "a_new_window": { "utilization": 0.2, "resetsAt": 1_800_000_000, "status": "allowed" }
        } }
    }));
    for event in events {
        if let AgentEvent::Limits(limits) = event {
            app.take_limits(limits);
        }
    }
    assert!(app.entries.iter().any(|e| e.topic == "limit" && e.text.contains("Claude Fable 7-day usage limit is 85% used")));
    app.panel = Some((Panel::Spend, 0));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let terminal = super::super::buffer_text(term.backend().buffer(), false);
    let tern = app.spend().iter().map(|n| n.to_json().to_string()).collect::<String>();
    for view in [&terminal, &tern] {
        assert!(view.contains("Fable 7-day limit") && view.contains("a new window limit"), "{view}");
        assert!(view.find("7-day limit").unwrap() < view.find("Fable 7-day limit").unwrap(), "{view}");
        assert!(!view.contains("included overage"), "{view}");
    }
}

#[test]
fn a_claude_member_moved_to_an_api_key_keeps_its_dollars_apart_from_the_route() {
    // $90 spent on the subscription before a restart, then started on a
    // key with no request yet: the $90 is not called the key's bill
    let mut app = super::super::staged("spend").unwrap();
    let a = &mut app.agents[0];
    a.carry(&[(90.0, 1000)], Some(90.0));
    a.init = Some(crate::runtime::member::Init { key_source: "ANTHROPIC_API_KEY".into(), ..Default::default() });
    assert_eq!(app.spend_member_value(&app.agents[0]), "$0.00 API");
}

#[cfg(unix)]
fn fake_agy(app: &mut App, dir: &std::path::Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;

    let path = dir.join("agy");
    std::fs::write(
        &path,
        format!("#!/bin/sh\n[ \"$1\" = usage ] && [ \"$2\" = --json ] || exit 1\ncd '{}' || exit 1\necho start >> starts\n{body}\n", dir.display()),
    )
    .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    app.spend.agy = path.display().to_string();
}

#[cfg(unix)]
#[test]
fn antigravity_spend_reuses_recent_quota_and_shares_quota_and_tokens() {
    let mut app = TerminalApp::offline(&["gemini"]);
    let dir = tempfile::tempdir().unwrap();
    fake_agy(&mut app, dir.path(), "cat quota.json");
    std::fs::write(dir.path().join("quota.json"), include_bytes!("../../../tests/fixtures/agy-usage.json")).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    app.refresh_antigravity_quota();
    app.submit("/spend");
    assert!(app.spend.quota_read.is_none());
    assert!(!dir.path().join("starts").exists());
    app.panel = None;
    app.agents[0].harness = crate::harness::Kind::Antigravity;
    (app.agents[0].context, app.agents[0].window) = (12_000, 1_000_000);
    app.hub.write(|s| s.add_turn("gemini", 0.0, 0.0, 0, [0, 12000, 7000, 900], None, crate::harness::Kind::Antigravity.provider(), None, true)).unwrap();
    app.submit("/spend");
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    app.on_msg(Msg::SpendDetail(0));

    let reset = super::super::resets_at(chrono::DateTime::parse_from_rfc3339("2030-01-02T09:00:00Z").unwrap().timestamp(), chrono::Local::now()).unwrap();
    let used_first = 1.0 - 0.8018183708190918;
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let text = super::super::buffer_text(term.backend().buffer(), false);
    let colored = super::super::buffer_text(term.backend().buffer(), true);
    let tern_nodes: Vec<serde_json::Value> = app.spend().into_iter().map(|n| n.to_json()).collect();
    let tern = serde_json::Value::Array(tern_nodes.clone()).to_string();

    let term_first = format!("Gemini Models · 7-day limit  {} 20% · resets {reset}", super::super::meter(used_first, 20));
    let term_second = format!("Other Models · 7-day limit  {} 80%", super::super::meter(0.8, 20));
    assert!(text.contains(&term_first), "missing {term_first}: {text}");
    let second_line = text.lines().find(|l| l.contains("Other Models · 7-day limit")).unwrap_or_else(|| panic!("{text}"));
    assert!(second_line.contains(&term_second) && !second_line.contains("resets"), "{second_line}");
    assert!(
        colored.contains(&format!("\x1b[36m{}", super::super::meter(used_first, 20))) && colored.contains(&format!("\x1b[33m{}", super::super::meter(0.8, 20))),
        "{colored}"
    );

    let section = tern_nodes.iter().find(|n| n["p"]["key"] == "limits-Antigravity").unwrap_or_else(|| panic!("{tern}"));
    let children = section["c"].as_array().unwrap();
    // heading + timestamp + two quota limit rows
    assert_eq!(children.len(), 4, "{section}");
    let first_caption = format!("Gemini Models · 7-day limit · 20% · resets {reset}");
    assert_eq!(children[2]["c"][0]["p"]["text"].as_str(), Some(first_caption.as_str()), "{section}");
    assert_eq!(children[3]["c"][0]["p"]["text"].as_str(), Some("Other Models · 7-day limit · 80%"), "{section}");
    for (row, want) in [(&children[2], used_first), (&children[3], 0.8)] {
        let bar = &row["c"][1];
        assert_eq!(bar["k"].as_str(), Some("meter"), "{bar}");
        assert_eq!(bar["p"]["style"].as_str(), Some("bar"), "{bar}");
        assert_eq!(bar["p"]["thresholds"], serde_json::json!({"warn": 0.75, "bad": 0.9}), "{bar}");
        assert!((bar["p"]["value"].as_f64().unwrap() - want).abs() < 1e-9, "{bar}");
    }

    for view in [&text, &tern] {
        for wanted in ["12K in, 7K cached, 900 out", "Antigravity quota", "Weekly quota read"] {
            assert!(view.contains(wanted), "missing {wanted}: {view}");
        }
        let lower = view.to_lowercase();
        assert!(!lower.contains("remaining") && !lower.contains("unknown"), "{view}");
        assert!(!view.contains("Fake response text") && !view.contains("Spent $0.00"), "{view}");
    }
    assert!(!tern.contains("$0.00"), "{tern}");
    app.submit("/spend");
    app.info("A new message".into());
    drop(app.spend());
    assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
    let starts = || std::fs::read_to_string(dir.path().join("starts")).unwrap().lines().count();
    assert_eq!(starts(), 1);
    app.panel = None;
    app.submit("/spend");
    let cached = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(&cached, Ev::AntigravityQuota(usage) if usage.quota.is_none()));
    app.handle(cached);
    assert_eq!(starts(), 1);
}

#[cfg(unix)]
#[test]
fn antigravity_quota_stop_releases_the_next_turn_and_timeout_is_silent() {
    use crate::runtime::member::AgentEvent;

    let mut app = App::offline(&["gemini"]);
    app.agents[0].harness = crate::harness::Kind::Antigravity;
    let dir = tempfile::tempdir().unwrap();
    fake_agy(&mut app, dir.path(), "if [ ! -f quota.json ]; then exec sleep 30; fi; cat quota.json");
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    app.submit("/spend");
    let until = Instant::now() + Duration::from_secs(5);
    while !dir.path().join("starts").is_file() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
    }
    app.submit("/stop @gemini");
    let stopped = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(&stopped, Ev::AntigravityQuota(usage) if matches!(usage.quota, Some(Err(io::ErrorKind::Interrupted)))));
    app.handle(stopped);
    let view = |app: &App| app.spend().iter().map(|n| n.to_json().to_string()).collect::<String>();
    assert!(view(&app).contains("Weekly quota read stopped"));

    let end = || AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never };
    let quota = dir.path().join("quota.json");
    std::fs::write(&quota, include_bytes!("../../../tests/fixtures/agy-usage.json")).unwrap();
    app.agents[0].stopped = false;
    app.agent_event(0, end());
    let next = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(&next, Ev::AntigravityQuota(usage) if matches!(usage.quota, Some(Ok(_)))));
    app.handle(next);

    std::fs::remove_file(quota).unwrap();
    app.spend.quota_read = None;
    app.read_antigravity_usage(Duration::from_millis(30), false);
    let timed_out = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(&timed_out, Ev::AntigravityQuota(usage) if matches!(usage.quota, Some(Err(io::ErrorKind::TimedOut)))));
    app.handle(timed_out);
    assert!(view(&app).contains("Weekly quota read timed out"));
    assert!(!app.entries.iter().any(|e| e.topic == "limit"));
    app.agent_event(0, end());
    assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
}

#[cfg(unix)]
#[test]
fn antigravity_quota_says_each_group_state_and_rearms_at_reset() {
    use crate::runtime::member::AgentEvent;

    let mut app = App::offline(&["gemini"]);
    app.agents[0].harness = crate::harness::Kind::Antigravity;
    let dir = tempfile::tempdir().unwrap();
    fake_agy(&mut app, dir.path(), "cat quota.json");
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    let end = || AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never };
    let fixture: serde_json::Value = serde_json::from_slice(include_bytes!("../../../tests/fixtures/agy-usage.json")).unwrap();
    let write = |remaining, reset: chrono::DateTime<chrono::Utc>| {
        let mut body = fixture.clone();
        let buckets = body["command"]["data"]["groups"][0]["buckets"].as_array_mut().unwrap();
        buckets[0]["remaining_fraction"] = serde_json::json!(remaining);
        buckets[0]["reset_time"] = serde_json::json!(reset.to_rfc3339());
        buckets.push(serde_json::json!({"id": "gemini-other-weekly", "window": "weekly", "remaining_fraction": 0.8}));
        std::fs::write(dir.path().join("quota.json"), body.to_string()).unwrap();
    };
    let cards = |app: &App| app.entries.iter().filter(|e| e.topic == "limit").count();
    let last_card = |app: &App| app.entries.iter().rposition(|e| e.topic == "limit").unwrap();
    let expire = |app: &mut App| app.spend.quota_read = Instant::now().checked_sub(Duration::from_secs(121));
    let old_reset = chrono::Utc::now() - chrono::TimeDelta::minutes(1);
    write(0.1, old_reset);
    app.refresh_antigravity_quota();
    app.agent_event(0, end());
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    assert_eq!(cards(&app), 1, "the other group is at exactly 80%");
    // its reset has passed: the card names no time
    assert!(app.entries[last_card(&app)].text.ends_with("Antigravity Gemini Models 7-day usage limit is 90% used"));
    let spend = app.spend().into_iter().map(|n| n.to_json().to_string()).collect::<String>();
    assert!(spend.contains("Gemini Models · 7-day limit · 90%") && spend.contains("Gemini Models · 7-day limit · 20%"), "{spend}");
    assert_eq!(std::fs::read_to_string(dir.path().join("starts")).unwrap().lines().count(), 1);
    app.agent_event(0, end());
    assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());

    let new_reset = old_reset + chrono::TimeDelta::days(7);
    for (remaining, reset, want) in [(0.1, old_reset, 1), (0.07, old_reset, 1), (0.0, old_reset, 2), (0.0, old_reset, 2), (0.15, new_reset, 3)] {
        expire(&mut app);
        write(remaining, reset);
        app.agent_event(0, end());
        app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
        assert_eq!(cards(&app), want);
        if remaining == 0.0 {
            let i = last_card(&app);
            assert!(app.entries[i].text.contains("is reached"));
            assert_eq!(app.entries[i].detail, "1 rejected");
        }
    }
    assert!(app.entries[last_card(&app)].text.contains("is 85% used"));

    expire(&mut app);
    std::fs::write(dir.path().join("quota.json"), br#"{"response":"fixture@example.invalid"}"#).unwrap();
    app.agent_event(0, end());
    let invalid = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(&invalid, Ev::AntigravityQuota(usage) if matches!(usage.quota, Some(Err(io::ErrorKind::InvalidData)))));
    app.handle(invalid);
    assert_eq!(cards(&app), 3);
    assert!(!app.entries.iter().any(|e| e.text.contains("fixture@example.invalid")));

    expire(&mut app);
    app.spend.agy = dir.path().join("no-agy").display().to_string();
    app.agent_event(0, end());
    let missing = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(&missing, Ev::AntigravityQuota(usage) if matches!(usage.quota, Some(Err(io::ErrorKind::NotFound)))));
    app.handle(missing);
    assert_eq!(cards(&app), 3);
}

#[cfg(unix)]
#[test]
fn closing_cancels_the_antigravity_quota_and_refuses_another_read() {
    let mut app = App::offline(&["gemini"]);
    app.agents[0].harness = crate::harness::Kind::Antigravity;
    let (hub, server) = crate::runtime::server::start(&app.paths).unwrap();
    app.hub = hub;
    let dir = tempfile::tempdir().unwrap();
    fake_agy(&mut app, dir.path(), "exec sleep 30");
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    app.refresh_antigravity_quota();
    let closing = app.begin_close(server).unwrap();
    let mut stopped = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    if matches!(stopped, Ev::Redraw) {
        stopped = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    }
    assert!(matches!(&stopped, Ev::AntigravityQuota(usage) if matches!(usage.quota, Some(Err(io::ErrorKind::Interrupted)))));
    app.handle(stopped);
    app.refresh_antigravity_quota();
    assert!(app.spend.quota_read.is_none());
    closing.result.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
}

#[cfg(unix)]
#[test]
fn antigravity_spend_isolates_platforms_and_omits_empty_tokens() {
    use crate::harness::Kind;
    use crate::runtime::member::AgentEvent;

    let mut app = TerminalApp::offline(&["alex", "idle"]);
    let dir = tempfile::tempdir().unwrap();
    fake_agy(&mut app, dir.path(), "cat quota.json");
    std::fs::write(dir.path().join("quota.json"), include_bytes!("../../../tests/fixtures/agy-usage.json")).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);

    // Turns recorded on Claude Code, OpenAI, or before `turns.provider` existed
    // must not be counted as Antigravity tokens after switching @alex to Antigravity.
    app.hub
        .write(|s| {
            s.add_turn("alex", 1.2, 0.0, 40_000, [4, 200_000, 190_000, 8_000], None, None, None, false)?;
            s.add_turn("alex", 2.5, 0.0, 80_000, [2, 80_000, 75_000, 3_000], Some(false), Kind::Claude.provider(), None, false)?;
            s.add_turn("alex", 2.5, 0.0, 30_000, [1, 40_000, 35_000, 1_500], None, Kind::OpenAi.provider(), None, false)
        })
        .unwrap();
    for a in &mut app.agents {
        a.harness = Kind::Antigravity;
        (a.context, a.window) = (12_000, 1_000_000);
    }

    app.submit("/spend");
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let empty_term = super::super::buffer_text(term.backend().buffer(), false);
    let empty_tern = serde_json::Value::Array(app.spend().into_iter().map(|n| n.to_json()).collect()).to_string();
    for view in [&empty_term, &empty_tern] {
        assert!(!view.contains("recorded turns") && !view.contains('▸'), "fabricated empty tokens: {view}");
    }
    app.on_msg(Msg::SpendDetail(1));
    assert_eq!(app.spend_detail, None, "a member with no tokens opens no row");

    // End-to-end Antigravity turn on @alex records only Antigravity tokens; @idle stays omitted.
    app.panel = None;
    app.agent_event(0, AgentEvent::Used([0, 12_000, 7_000, 900]));
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 1_000_000, error: String::new(), retry: Never });
    app.submit("/spend");
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    let line = "12K in, 7K cached, 900 out in all recorded turns";
    let views = |app: &TerminalApp, term: &mut ratatui::Terminal<ratatui::backend::TestBackend>| {
        term.draw(|f| app.draw(f)).unwrap();
        let text = super::super::buffer_text(term.backend().buffer(), false);
        let tern = serde_json::Value::Array(app.spend().into_iter().map(|n| n.to_json()).collect()).to_string();
        [text, tern]
    };
    // closed, as another member's row: ▸ on @alex only, no token line
    for view in views(&app, &mut term) {
        assert!(!view.contains(line), "{view}");
        assert_eq!(view.matches('▸').count(), 1, "expected only @alex to open: {view}");
    }
    app.on_msg(Msg::SpendDetail(0));
    for view in views(&app, &mut term) {
        assert!(view.contains(line) && view.contains('▾'), "{view}");
        assert_eq!(view.matches("recorded turns").count(), 1, "expected only @alex to have a token row: {view}");
    }
    app.on_msg(Msg::SpendDetail(0));
    for view in views(&app, &mut term) {
        assert!(!view.contains(line), "{view}");
    }
}

// Spend with an Antigravity and an OpenAI member, both with tokens, in a
// Tern pane, with no processes or account. OPEN=0 or OPEN=1 opens that
// member's token row; TERMINAL=1 draws the terminal sheet instead.
#[test]
#[ignore]
fn spend_token_rows_shot() {
    let mut app = TerminalApp::offline(&["carbon", "astra"]);
    app.tern = true;
    let [carbon, astra] = &mut app.agents[..] else { unreachable!() };
    carbon.harness = crate::harness::Kind::Antigravity;
    carbon.tokens = [0, 8_500_000, 7_900_000, 49_000];
    astra.harness = crate::harness::Kind::OpenAi;
    astra.model = Some("openai/gpt-6.2-astra".into());
    (astra.context, astra.window) = (132_900, 272_000);
    astra.tokens = [41, 2_400_000, 2_100_000, 38_000];
    app.panel = Some((Panel::Spend, 0));
    if let Some(i) = std::env::var("OPEN").ok().and_then(|n| n.parse().ok()) {
        app.on_msg(Msg::SpendDetail(i));
    }
    if std::env::var_os("TERMINAL").is_some() {
        app.tern = false;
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
    let sf = s.open(SurfaceOptions::inline().title("Spend").role("omp.session")).unwrap();
    s.stylesheet(sf, "collab", Some(SHEET)).unwrap();
    s.render(sf, app.view()).unwrap();
    std::thread::sleep(Duration::from_secs(8));
}

#[test]
fn task_usage_metrics_record_antigravity_tokens_without_requests() {
    use crate::harness::Kind;
    use crate::runtime::hub::{About, Posted, SYSTEM};
    use crate::runtime::member::AgentEvent;

    let mut app = App::offline(&["alex", "claude"]);
    app.agents[0].harness = Kind::Antigravity;

    let metrics_of = |app: &App, task: i64| -> String {
        app.hub.read(|s| {
            let mut out = String::new();
            s.query(
                &format!(
                    "SELECT name, CAST(value AS INTEGER) AS v, COALESCE(note, '-') AS note \
                     FROM metrics WHERE task = {task} AND author = 'collab' AND name <> 'cost' ORDER BY id"
                ),
                4096,
                &mut out,
            )
            .unwrap();
            out
        })
    };

    // Direct helper cases: all-zero writes nothing; unknown request count with tokens omits `requests`.
    super::super::used(&app.hub, 1, [0, 0, 0, 0]).unwrap();
    assert_eq!(metrics_of(&app, 1), "name | v | note");

    // End-to-end delivery for an Antigravity task: claim -> turn with 0 requests & non-zero tokens -> done.
    let mut body = String::new();
    let id = app.hub.add_task("Antigravity metrics", "sam", None, &[], i64::MAX, &mut body).unwrap().unwrap();
    let mut title = String::new();
    app.hub.write(|s| s.claim(id, "alex", &mut title)).unwrap();
    app.posted(Posted {
        id: 10,
        author: SYSTEM.into(),
        kind: "claim".into(),
        body: format!("@alex claimed task {id}: Antigravity metrics"),
        mentions: Vec::new(),
        about: About::of("alex", Some(id), None),
    });
    app.agents[0].status = crate::agents::Status::Working;
    app.agent_event(0, AgentEvent::Used([0, 12_000, 7_000, 900]));
    app.hub.write(|s| s.done(id, "alex", Some("done"), None, &mut title)).unwrap();
    app.posted(Posted {
        id: 11,
        author: SYSTEM.into(),
        kind: "done".into(),
        body: format!("@alex finished task {id}: done"),
        mentions: Vec::new(),
        about: About::of("alex", Some(id), None),
    });
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 1_000_000, error: String::new(), retry: Never });

    assert_eq!(
        metrics_of(&app, id),
        "name | v | note\n\
         tokens_input | 12000 | cache reads and writes in it\n\
         tokens_cached | 7000 | -\n\
         tokens_output | 900 | -"
    );

    // Claude/OpenAI tasks with known request count still write `requests` first.
    super::super::used(&app.hub, 3, [4, 12_000, 7_000, 900]).unwrap();
    assert_eq!(
        metrics_of(&app, 3),
        "name | v | note\n\
         requests | 4 | -\n\
         tokens_input | 12000 | cache reads and writes in it\n\
         tokens_cached | 7000 | -\n\
         tokens_output | 900 | -"
    );

    drop(app.spend());
}

#[test]
fn task_note_keeps_member_measurements_and_owner_without_raw_usage() {
    use crate::runtime::hub::SYSTEM;

    let app = App::offline(&["alex"]);
    let mut body = String::new();
    let id = app.hub.add_task("Layout", "sam", None, &[], i64::MAX, &mut body).unwrap().unwrap();
    let mut title = String::new();
    app.hub.write(|s| s.claim(id, "alex", &mut title)).unwrap();
    app.hub.write(|s| s.done(id, "alex", Some("done"), None, &mut title)).unwrap();
    super::super::used(&app.hub, id, [4, 12_000, 7_000, 900]).unwrap();
    app.hub.add_metric(id, SYSTEM, "group cost", 0.17, Some("$"), None, None).unwrap();
    for v in [12.5, 7.25] {
        app.hub.add_metric(id, "alex", "layout", v, Some("ms"), None, None).unwrap();
    }
    let mut board = String::new();
    app.hub.board(&mut board).unwrap();
    let phases = app.board_phases(&board).unwrap();
    assert_eq!(phases[0]["items"][0]["note"], "@alex · layout 12.5 → 7.25 ms (2)", "{phases}");
}

/// What Tern's Spend sheet costs a frame for a group of plan and API
/// members with the key's limits.
/// `cargo test --release --lib mixed_spend_frame -- --ignored --nocapture`
#[test]
#[ignore]
fn mixed_spend_frame() {
    use crate::harness::openai::{
        pricing::{Estimate, Total},
        responses::{ApiLimit, ApiLimits},
    };
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = App::offline(&["claude", "fable", "astra", "luna", "sol"]);
    for a in &mut app.agents[2..] {
        a.harness = crate::harness::Kind::OpenAi;
        a.model = Some("openai/gpt-6.2-sol".into());
    }
    app.agents[2].carry(&[(90.29, 36_900)], None);
    let ledger = &app.hub.api_spend;
    let epoch = ledger.select_api(true);
    let limits = ApiLimits {
        tokens: ApiLimit { limit: Some(1_000_000), remaining: Some(962_537), reset: Some(Duration::from_millis(2247)) },
        requests: ApiLimit { limit: Some(5000), remaining: Some(4999), reset: Some(Duration::from_millis(12)) },
        ..ApiLimits::default()
    };
    for name in ["astra", "luna", "sol"] {
        ledger.record(
            name,
            Total {
                api: Estimate::count("gpt-6.2-sol", 40, [4_000_000, 3_600_000, 20_000], 120_000),
                plan_requests: 3,
                tokens: [4_000_000, 3_600_000, 20_000],
            },
        );
        ledger.report(ledger.capture(epoch, name).unwrap(), name, "gpt-6.2-sol", limits);
    }
    let n: u64 = std::env::var("FRAMES").ok().and_then(|n| n.parse().ok()).unwrap_or(20_000);
    drop(std::hint::black_box(app.spend()));
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        drop(std::hint::black_box(app.spend()));
    }
    let took = start.elapsed() / n as u32;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n, (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n);
    println!("spend: {allocs} allocations, {bytes} bytes, {took:?} per frame");
}

/// Spend frame with an existing provider limit and two Antigravity weekly quota rows.
#[cfg(unix)]
#[test]
#[ignore]
fn antigravity_spend_frame() {
    use std::sync::atomic::Ordering::Relaxed;

    let mut app = TerminalApp::offline(&["alice", "gemini"]);
    app.agents[0].init = Some(crate::runtime::member::Init { key_source: "none".into(), ..Default::default() });
    app.agents[0].login = crate::store::Paid::Plan;
    app.limits = vec![crate::runtime::member::Limit { name: "five_hour".into(), used: 0.42, resets: 1_893_574_800, status: String::new() }];
    let a = &mut app.agents[1];
    a.harness = crate::harness::Kind::Antigravity;
    a.model = Some("google/gemini-fixture".into());
    (a.context, a.window) = (12_000, 1_000_000);
    app.hub.write(|s| s.add_turn("gemini", 0.0, 0.0, 0, [0, 12_000, 7_000, 900], None, crate::harness::Kind::Antigravity.provider(), None, true)).unwrap();
    let dir = tempfile::tempdir().unwrap();
    fake_agy(&mut app, dir.path(), "cat quota.json");
    std::fs::write(
        dir.path().join("quota.json"),
        r#"{"command":{"name":"usage","data":{"groups":[
            {"name":"Gemini Models","buckets":[{"id":"gemini-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":0.8018183708190918,"reset_time":"2030-01-02T09:00:00Z"}]},
            {"name":"Other Models","buckets":[{"id":"other-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":0.2}]}
        ]}}}"#,
    )
    .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    app.submit("/spend");
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    app.spend_detail = Some(1);
    let n: u32 = std::env::var("FRAMES").ok().and_then(|n| n.parse().ok()).unwrap_or(10_000);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
    let terminal = std::env::var_os("TERMINAL").is_some();
    let mut frame = || {
        if terminal {
            term.draw(|f| app.draw(f)).unwrap();
        } else {
            drop(std::hint::black_box(app.spend()));
        }
    };
    frame();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        frame();
    }
    let took = start.elapsed();
    if n > 0 {
        let (allocs, bytes) = (crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
        println!("{:.2} allocations, {:.2} bytes, {:?} per frame", allocs as f64 / f64::from(n), bytes as f64 / f64::from(n), took / n);
    }
}

/// What a frame costs with a long stream: building the view, and the
/// whole render (view, the SDK's document and diff, the bytes out).
#[test]
#[ignore]
fn frame_cost() {
    use crate::runtime::hub::Posted;
    use crate::runtime::member::AgentEvent;
    use std::time::Instant;
    let mut app = app();
    let post = "**Task 22** is ready for review. The commit is on master: `dbc8d22`.\n\n- `done` moves the task to **review**.\n- A new tool, `review(id, approve, note, findings)`.";
    for i in 0..400 {
        app.posted(Posted { id: i, author: "bob".into(), kind: "review".into(), body: post.into(), mentions: Vec::new(), about: Default::default() });
        let input = serde_json::json!({ "command": "cargo test 2>&1 | grep -E 'test result' | head -3" });
        app.agent_event(0, AgentEvent::ToolUse { id: format!("t{i}"), name: "Bash".into(), input });
        app.agent_event(0, AgentEvent::ToolResult { id: format!("t{i}"), is_error: false, text: "test result: ok. 47 passed\n".repeat(80) });
        app.agent_event(0, AgentEvent::Text(post.into()));
    }
    let n = 200;
    let t = Instant::now();
    for _ in 0..n {
        std::hint::black_box(app.view());
    }
    let view = t.elapsed() / n;
    let out = std::rc::Rc::new(std::cell::Cell::new(0));
    let mut s: Session<Msg> = Session::with_terminal(Fake(out.clone(), Vec::new()), Options::new().app("collab").record(None)).unwrap().expect("hello");
    let sf = s.open(SurfaceOptions::inline().title("collab")).unwrap();
    s.render(sf, app.view()).unwrap();
    let first = out.replace(0);
    let t = Instant::now();
    for _ in 0..n {
        app.input.insert('a');
        s.render(sf, app.view()).unwrap();
    }
    let render = t.elapsed() / n;
    eprintln!("view {view:?}; key + render {render:?}, {} bytes out (first frame {first})", out.get() / n as usize);
}

/// What a working member's progress tick costs the Tern loop with a long
/// stream: one wake per tick, as OpenAI's reasoning summary sends them.
/// TICKS=0 gives the setup alone, to take off `perf stat`'s count.
#[test]
#[ignore]
fn quiet_progress_cost() {
    use crate::runtime::hub::Posted;
    use crate::runtime::member::{AgentEvent, RequestState};
    use std::sync::atomic::Ordering::Relaxed;
    use std::time::Instant;
    let mut app = app();
    let post = "**Task 22** is ready for review. The commit is on master: `dbc8d22`.\n\n- `done` moves the task to **review**.\n- A new tool, `review(id, approve, note, findings)`.";
    for i in 0..400 {
        app.posted(Posted { id: i, author: "bob".into(), kind: "review".into(), body: post.into(), mentions: Vec::new(), about: Default::default() });
        let input = serde_json::json!({ "command": "cargo test 2>&1 | grep -E 'test result' | head -3" });
        app.agent_event(0, AgentEvent::ToolUse { id: format!("t{i}"), name: "Bash".into(), input });
        app.agent_event(0, AgentEvent::ToolResult { id: format!("t{i}"), is_error: false, text: "test result: ok. 47 passed\n".repeat(80) });
        app.agent_event(0, AgentEvent::Text(post.into()));
    }
    let out = std::rc::Rc::new(std::cell::Cell::new(0));
    let mut s: Session<Msg> = Session::with_terminal(Fake(out.clone(), Vec::new()), Options::new().app("collab").record(None)).unwrap().expect("hello");
    let sf = s.open(SurfaceOptions::inline().title("collab")).unwrap();
    s.render(sf, app.view()).unwrap();
    out.set(0);
    let n: u32 = std::env::var("TICKS").ok().and_then(|n| n.parse().ok()).unwrap_or(100);
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let mut renders = 0;
    let t = Instant::now();
    for _ in 0..n {
        if app.handle_drawn(Ev::Agent(0, AgentEvent::RequestState(RequestState::Progress))) {
            s.render(sf, app.view()).unwrap();
            renders += 1;
        }
    }
    let took = t.elapsed() / n.max(1);
    let n = u64::from(n.max(1));
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n, (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n);
    eprintln!("per tick: {allocs} allocations, {bytes} bytes, {took:?}; {renders} renders, {} bytes out", out.get());
}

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
        app.handle(super::super::Ev::ExternalModels(job, Ok(models.clone())));
        s.render(sf, app.view()).unwrap();
        assert_eq!(out.get(), 0);

        // A failed refresh preserves the existing Google rows and appends the disabled error row.
        let fail_job = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        app.picker.external_job = Some(fail_job.clone());
        app.handle(super::super::Ev::ExternalModels(fail_job, Err("Antigravity: model query timed out")));
        let after_fail = app.view().regions()[2].unwrap().to_json().to_string();
        assert!(
            after_fail.contains("google/gemini-4-hydrogen")
                && after_fail.contains("google/fixture-pro")
                && after_fail.contains("Antigravity: model query timed out"),
            "{after_fail}"
        );
    }
}
#[cfg(test)]
#[test]
#[ignore]
fn mcp_card_frame_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = TerminalApp::new(crate::app::staged("mcp-ask").unwrap());
    app.tern = std::env::var_os("TERN_UI").is_some();
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    let mut draw = || {
        if app.tern {
            drop(std::hint::black_box(app.view()));
        } else {
            std::hint::black_box(term.draw(|frame| app.draw(frame)).unwrap());
        }
    };
    draw();
    let n = 3000;
    let (a, b, start) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed), Instant::now());
    for _ in 0..n {
        draw();
    }
    println!(
        "MCP card: {} allocations, {} B, {:?} per frame",
        (crate::ALLOCS.load(Relaxed) - a) / u64::from(n),
        (crate::ALLOC_BYTES.load(Relaxed) - b) / u64::from(n),
        start.elapsed() / n
    );
}

/// An Always Allow notice's arguments, JSON text with a key in it: Tern
/// shows the key's head line, not its body.
#[test]
fn tern_shows_an_always_allow_notice_with_its_key_hidden() {
    let mut app = App::offline(&["alice"]);
    app.tern = true;
    let args = serde_json::json!({"text": "-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEA\n-----END RSA PRIVATE KEY-----\n"});
    app.agent_event(0, AgentEvent::McpNotice(format!("fixture · fixture_echo: Allowed by an Always Allow approval. Arguments: {args}")));
    let tern = app.view().regions().into_iter().flatten().map(|n| n.to_json().to_string()).collect::<Vec<_>>().join("\n");
    assert!(tern.contains("Always Allow") && tern.contains("PRIVATE KEY") && tern.contains(super::super::secrets::HIDDEN), "{tern}");
    assert!(!tern.contains("MIIEpAIBAAKCAQEA"), "{tern}");
}

#[test]
fn the_tasks_sheet_delegates_plan_approval_for_each_root_task() {
    let mut app = App::offline(&["alice", "bob"]);
    app.hub.set_person("robin");
    let (tx, rx) = std::sync::mpsc::channel();
    app.hub.set_listener(tx);
    let mut t = String::new();
    let parser = app.hub.add_task("Parser", "robin", None, &[], i64::MAX, &mut t).unwrap().unwrap();
    app.hub.add_task("Lexer", "robin", Some(parser), &[], i64::MAX, &mut t).unwrap();
    let docs = app.hub.add_task("Docs", "robin", None, &[], i64::MAX, &mut t).unwrap().unwrap();
    // a scheduled task is not on the board yet: no row
    app.hub.add_task_due("Later", "robin", None, &[], i64::MAX, Some((4_000_000_000, None)), None, &mut t).unwrap();
    // each root's row: its title, then the label and the buttons' text
    let rows = |app: &App| -> Vec<String> {
        let mut board = String::new();
        app.hub.board(&mut board).unwrap();
        app.checklist(&board, "full");
        let Some(plans) = app.plan_approval(&board) else { return Vec::new() };
        let plans = plans.to_json();
        plans["c"].as_array().unwrap().iter().map(|r| r.to_string()).collect()
    };
    let has = |row: &String, s: &str| row.contains(&format!(r#""{s}""#));
    let shown = rows(&app);
    // the head, then the roots as the checklist orders them: a part is no row
    assert_eq!(shown.len(), 3, "{shown:?}");
    assert!(has(&shown[1], &format!("task {parser} · Parser")) && has(&shown[2], &format!("task {docs} · Docs")), "{shown:?}");
    assert!(shown.iter().skip(1).all(|r| has(r, "Delegate") && !has(r, "Revoke")), "{shown:?}");
    let posted = |app: &mut App| rx.try_iter().for_each(|p| app.posted(p));
    posted(&mut app);
    // the button takes the command's path, which reads the roots again:
    // the board kept is the same
    let _ = rows(&app);
    app.on_msg(Msg::PlanDelegation(parser, false));
    posted(&mut app);
    let shown = rows(&app);
    assert!(has(&shown[1], "members approve plans") && has(&shown[1], "Revoke") && !has(&shown[1], "Delegate"), "{shown:?}");
    assert!(has(&shown[2], "Delegate"), "{shown:?}");
    // the command and the button are one path: revoked, the row offers it again
    app.submit(&format!("/plan-delegate {parser} revoke"));
    posted(&mut app);
    let shown = rows(&app);
    assert!(has(&shown[1], "Delegate") && !has(&shown[1], "Revoke"), "{shown:?}");
    // a second revoke is refused, as the command's
    app.on_msg(Msg::PlanDelegation(parser, true));
    assert!(app.entries.last().is_some_and(|e| e.text.contains(&format!("Task {parser} has no delegation to revoke."))));
    // a group of one: the command's reason where the buttons would be
    app.agents[1].removed = true;
    let shown = rows(&app);
    assert!(has(&shown[1], super::super::commands::ONE_MEMBER) && shown.iter().skip(2).all(|r| !has(r, "Delegate")), "{shown:?}");
    app.agents[1].removed = false;
    // a read that fails shows no button, as either may be wrong, and is not
    // kept: with the store mended, the same board reads the grant
    app.on_msg(Msg::PlanDelegation(docs, false));
    app.hub.write(|s| s.exec("ALTER TABLE tasks RENAME COLUMN plan_delegate_through TO hidden_through")).unwrap();
    let shown = rows(&app);
    assert_eq!(shown.len(), 2, "{shown:?}");
    assert!(shown[1].contains("Could not read plan approval") && shown.iter().all(|r| !has(r, "Revoke") && !has(r, "Delegate")), "{shown:?}");
    app.hub.write(|s| s.exec("ALTER TABLE tasks RENAME COLUMN hidden_through TO plan_delegate_through")).unwrap();
    let shown = rows(&app);
    assert!(has(&shown[2], "Revoke") && has(&shown[1], "Delegate"), "{shown:?}");
    assert_eq!(button(&Msg::PlanDelegation(1, false)).as_deref(), Some("/plan-delegate"));
}

#[test]
fn keys_for_a_withdrawn_approval_do_not_answer_the_next_card() {
    use crate::mcp_tools::Approval;
    use crate::runtime::forward::Card;

    for (tern, code, modifiers, expected) in [
        (false, KeyCode::Enter, KeyModifiers::NONE, Approval::Once),
        (false, KeyCode::Esc, KeyModifiers::NONE, Approval::Deny),
        (false, KeyCode::Char('a'), KeyModifiers::CONTROL, Approval::Always),
        (true, KeyCode::Char('y'), KeyModifiers::CONTROL, Approval::Once),
        (true, KeyCode::Char('a'), KeyModifiers::CONTROL, Approval::Always),
        (true, KeyCode::Char('n'), KeyModifiers::CONTROL, Approval::Deny),
    ] {
        let mut app = TerminalApp::new(app());
        app.tern = tern;
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        let first = decision_ask(&mut app, "first");
        let second = decision_ask(&mut app, "second");
        let now = Instant::now();
        let mut draw = |app: &TerminalApp, now| {
            if tern {
                drop(app.view_at(now));
            } else {
                term.draw(|f| app.draw_at(f, now)).unwrap();
            }
        };
        let press = |app: &mut App, now| {
            let key = KeyEvent::new(code, modifiers);
            if tern {
                app.tern_key_at(key, now);
            } else {
                app.key_at(key, now);
            }
        };
        draw(&app, now);
        press(&mut app, now + Duration::from_millis(299));
        assert_eq!(first.try_recv(), Err(mpsc::TryRecvError::Empty));
        app.handle(Ev::Forwarded("alice".into(), Card::Closed { request_id: "first".into(), expired: false }));
        assert_eq!(first.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        let next = now + Duration::from_secs(1);
        press(&mut app, next);
        assert_eq!(second.try_recv(), Err(mpsc::TryRecvError::Empty));
        draw(&app, next);
        let early = next + Duration::from_millis(299);
        draw(&app, early); // A redraw does not reset the age of the same card.
        press(&mut app, early);
        assert_eq!(second.try_recv(), Err(mpsc::TryRecvError::Empty));
        assert_eq!(app.asks.len(), 1);
        press(&mut app, next + Duration::from_millis(300));
        assert_eq!(second.try_recv(), Ok(expected));
    }
}

#[test]
fn choosing_deny_on_a_new_terminal_card_is_not_lost_before_enter() {
    let mut app = TerminalApp::new(app());
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    let answer = decision_ask(&mut app, "first");
    let now = Instant::now();
    term.draw(|f| app.draw_at(f, now)).unwrap();
    app.key_at(KeyEvent::from(KeyCode::Char('3')), now + Duration::from_millis(299));
    assert_eq!(answer.try_recv(), Err(mpsc::TryRecvError::Empty));
    app.key_at(KeyEvent::from(KeyCode::Enter), now + Duration::from_millis(300));
    assert_eq!(answer.try_recv(), Ok(crate::mcp_tools::Approval::Deny));
}

#[test]
fn tern_shortcut_waits_for_the_cards_own_frame_ack() {
    use crate::app::decision::DecisionFrame;
    use crate::mcp_tools::Approval;
    use crate::runtime::forward::Card;

    let mut app = app();
    app.tern = true;
    let first = decision_ask(&mut app, "first");
    let second = decision_ask(&mut app, "second");
    drop(app.view_for_frame(DecisionFrame::AwaitingAck(1)));
    app.handle(Ev::Forwarded("alice".into(), Card::Closed { request_id: "first".into(), expired: false }));
    assert_eq!(first.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    drop(app.view_for_frame(DecisionFrame::AwaitingAck(2)));

    let ack = Instant::now();
    let key = KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL);
    app.ack_decisions(1, ack - Duration::from_secs(1));
    app.tern_key_at(key, ack);
    assert_eq!(second.try_recv(), Err(mpsc::TryRecvError::Empty));
    // A redraw while the original frame is in flight does not change which ack we need.
    drop(app.view_for_frame(DecisionFrame::AwaitingAck(3)));
    app.ack_decisions(2, ack);
    app.tern_key_at(key, ack + Duration::from_millis(299));
    assert_eq!(second.try_recv(), Err(mpsc::TryRecvError::Empty));
    app.tern_key_at(key, ack + Duration::from_millis(300));
    assert_eq!(second.try_recv(), Ok(Approval::Deny));
}

#[test]
fn tern_without_frame_tracking_uses_the_draw_time() {
    use crate::app::decision::DecisionFrame;

    let mut app = app();
    app.tern = true;
    let answer = decision_ask(&mut app, "first");
    drop(app.view_for_frame(DecisionFrame::AwaitingAck(1)));
    let now = Instant::now();
    drop(app.view_for_tern(None, now));
    let key = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
    app.tern_key_at(key, now + Duration::from_millis(299));
    assert_eq!(answer.try_recv(), Err(mpsc::TryRecvError::Empty));
    app.tern_key_at(key, now + Duration::from_millis(300));
    assert_eq!(answer.try_recv(), Ok(crate::mcp_tools::Approval::Once));
}

pub(super) fn decision_ask(app: &mut App, id: &str) -> Receiver<crate::mcp_tools::Approval> {
    use crate::runtime::forward::Card;
    if app.asks.is_empty() {
        app.agents[0].status = Status::Working;
    }
    let (answer, got) = mpsc::channel();
    let event = AgentEvent::McpAsk {
        request_id: id.into(),
        tool: "mcp__collab__fixture__echo".into(),
        input: Value::Null,
        target: crate::mcp_tools::sent_at("fixture", "http://127.0.0.1:8000/mcp", "echo"),
        server: "fixture".into(),
        name: "echo".into(),
        warning: false,
    };
    app.handle(Ev::Forwarded("alice".into(), Card::Ask { event: Box::new(event), answer, warning: false, stop: Default::default() }));
    got
}

#[test]
fn a_stale_tern_approval_action_is_not_rebound_to_the_new_card() {
    use crate::mcp_tools::Approval;
    use crate::runtime::forward::Card;

    let mut app = app();
    app.tern = true;
    let first = decision_ask(&mut app, "first");
    let second = decision_ask(&mut app, "second");
    let ids: Vec<_> = app.asks.iter().map(|&i| app.entries[i].serial).collect();
    let action = |serial| {
        let ev = serde_json::json!({"ev":"action","sf":"s1","id":format!("dock.ask{serial}"),"act":"allow"});
        format!("\x1b_tsp;e;{ev}\x1b\\").into_bytes()
    };
    let mut s =
        Session::with_terminal(Fake(Default::default(), vec![action(ids[0]), action(ids[0]), action(ids[1])]), options().record(None)).unwrap().unwrap();
    let sf = s.open(SurfaceOptions::screen()).unwrap();
    let ask_key = |app: &App| {
        app.view().regions()[1]
            .unwrap()
            .child_nodes()
            .iter()
            .find_map(|node| node.props()["key"].as_str().filter(|key| key.starts_with("ask")))
            .unwrap()
            .to_owned()
    };
    assert_eq!(ask_key(&app), ask_key(&app));
    s.render(sf, app.view()).unwrap();
    app.handle(Ev::Forwarded("alice".into(), Card::Closed { request_id: "first".into(), expired: false }));
    assert_eq!(first.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    let Some(Input::Msg(msg, _)) = s.next(Some(Duration::from_millis(20))).unwrap() else { panic!("old action should still have its own route") };
    app.on_msg(msg);
    assert_eq!(second.try_recv(), Err(mpsc::TryRecvError::Empty));

    assert_eq!(ask_key(&app), format!("ask{}", ids[1]));
    s.render(sf, app.view()).unwrap();
    let old = s.next(Some(Duration::from_millis(20))).unwrap();
    assert!(matches!(old, Some(Input::Event(Event::Action(_)))));
    assert_eq!(second.try_recv(), Err(mpsc::TryRecvError::Empty));
    let Some(Input::Msg(msg, _)) = s.next(Some(Duration::from_millis(20))).unwrap() else { panic!("new action should route to the new card") };
    app.on_msg(msg);
    assert_eq!(second.try_recv(), Ok(Approval::Once));
}

#[test]
fn opening_a_member_card_watches_it_and_main_brings_the_group_back() {
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    app.info("collab is up".into());
    let dock = |app: &App| app.view().regions()[1].unwrap().to_json().to_string();
    let group = dock(&app);
    assert!(!group.contains("omp.composer.focus") && group.contains("@name · / menu · $ shell"), "{group}");
    // a double click or ⏎ on bob's card: his stream, the header tern
    // marks his card by and lights MAIN for
    app.peek = Some("bob".into());
    app.on_msg(Msg::Watch("bob".into()));
    assert!(app.filter == Filter::Agent(1));
    assert!(app.peek.is_none());
    let watched = dock(&app);
    assert!(watched.contains("omp.composer.focus") && watched.contains("omp.composer.exit"), "{watched}");
    assert!(watched.contains(r#""text":"bob","key":"agent","role":"omp.composer.agent""#), "{watched}");
    assert!(watched.contains("@bob · / commands · $ shell") && !watched.contains("@bob only"), "{watched}");
    // MAIN runs the exit's click: the whole stream, the group's composer
    app.on_msg(Msg::ShowAll);
    assert!(app.filter == Filter::All);
    assert_eq!(dock(&app), group);
    // the closer look's Open still opens the member's window
    app.on_msg(Msg::Open("bob".into()));
    assert!(matches!(app.panel, Some((Panel::Member(1), 0))));
    app.panel = None;
    // a background card's ref opens as before, never a watch
    app.on_msg(Msg::Watch("bob/shell1".into()));
    assert!(app.filter == Filter::All);
    // a late click on a member gone since changes nothing
    app.agents[0].removed = true;
    app.on_msg(Msg::Watch("alice".into()));
    assert!(app.filter == Filter::All);
    app.on_msg(Msg::Watch("nobody".into()));
    assert!(app.filter == Filter::All);
}

#[test]
fn escape_clears_the_stream_filter_only_after_the_panel_and_draft() {
    for browser in [false, true] {
        for filter in [Filter::Group, Filter::Agent(1)] {
            let mut app = App::offline(&["alice", "bob"]);
            app.tern = true;
            app.surface.browser = browser;
            app.filter = filter;
            app.panel = Some((Panel::Member(0), 0));
            let esc = KeyEvent::from(KeyCode::Esc);

            app.tern_key(esc);
            assert!(app.panel.is_none());
            assert!(app.filter == filter);

            app.input.set("Keep the stream narrowed while clearing this draft".into());
            app.tern_key(esc);
            assert!(app.input.is_empty());
            assert!(app.filter == filter);

            app.tern_key(esc);
            assert!(app.filter == Filter::All);
        }
    }
}

#[test]
fn a_removed_watched_member_takes_the_header_and_its_address_with_it() {
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    app.on_msg(Msg::Watch("bob".into()));
    app.input.set("run the tests".into());
    assert_eq!(app.recipients().as_deref(), Some("→ @bob"));
    app.submit("/kill @bob");
    assert!(app.filter == Filter::All);
    assert_eq!(app.recipients().as_deref(), Some("→ everyone"));
    assert!(!app.view().regions()[1].unwrap().to_json().to_string().contains("omp.composer.focus"));
}

#[test]
fn watching_one_member_keeps_another_members_ask_and_a_mention_of_the_person() {
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    app.on_msg(Msg::Watch("bob".into()));
    app.agent_event(
        0,
        AgentEvent::Ask {
            request_id: "r".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command": "ls"}),
            suggestions: Value::Null,
            why: String::new(),
        },
    );
    let asks: Vec<_> = app.view().regions()[1]
        .unwrap()
        .child_nodes()
        .iter()
        .filter(|n| n.props().get("key").and_then(|k| k.as_str()).is_some_and(|k| k.starts_with("ask")))
        .map(|_| ())
        .collect();
    assert_eq!(asks.len(), 1, "alice's ask shows while bob is watched");
    let human = app.opts.human.clone();
    app.posted(crate::runtime::hub::Posted {
        id: 9,
        author: "alice".into(),
        kind: "say".into(),
        body: format!("@{human} which branch?"),
        mentions: vec![human],
        about: Default::default(),
    });
    let post = app.entries.iter().rposition(|e| e.post == 9).unwrap();
    assert!(app.unread.contains(&post), "alice's mention waits in My messages");
}

/// Tern's send comes after the frame it was made in: the view may have
/// moved to another member, or a panel's editor opened, before collab
/// reads it. It goes to the member its frame watched.
#[test]
fn a_send_from_a_watched_frame_keeps_its_member_after_the_view_moves() {
    // the editor's send carries its text; the Send button's click sends the draft
    for (button, watch, then, sent) in [
        (false, Some("bob"), "watch alice", "@bob check this"),
        (false, Some("bob"), "panel editor", "@bob check this"),
        (false, Some("bob"), "group", "@bob check this"),
        (false, None, "watch alice", "check this"),
        (true, Some("bob"), "watch alice", "@bob check this"),
        (true, Some("bob"), "group", "@bob check this"),
        (true, None, "watch alice", "check this"),
    ] {
        let mut app = App::offline(&["alice", "bob"]);
        app.tern = true;
        if let Some(name) = watch {
            app.on_msg(Msg::Watch(name.into()));
        }
        let (tx, rx) = mpsc::channel();
        app.hub.set_listener(tx);
        let event = if button {
            app.input.set("check this".into());
            serde_json::json!({"ev":"action", "sf":"s1", "id":"dock.line.bar.send", "act":"click"})
        } else {
            serde_json::json!({"ev":"send", "sf":"s1", "id":EDITOR, "text":"check this"})
        };
        let fake = Fake(Default::default(), vec![format!("\x1b_tsp;e;{event}\x1b\\").into_bytes()]);
        let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
        let sf = session.open(SurfaceOptions::inline()).unwrap();
        session.render(sf, app.view()).unwrap();
        match then {
            "watch alice" => {
                app.on_msg(Msg::Watch("alice".into()));
            }
            "panel editor" => {
                app.panel = Some((Panel::Plan, 0));
                app.noting = Some((3, "Saved note".into()));
            }
            _ => {
                app.on_msg(Msg::ShowAll);
            }
        }
        let Some(Input::Msg(msg, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("no composer send") };
        app.on_msg(msg);
        assert_eq!(rx.try_iter().map(|p| p.body).collect::<Vec<_>>(), [sent], "button {button}: {watch:?} then {then}");
    }
}

/// A finished call that writes a new file shows its lines as added lines,
/// numbered from 1, whichever harness made it (2361).
#[test]
fn a_new_files_lines_are_added_lines_in_every_harness() {
    use serde_json::json;
    let mut app = App::offline(&["c", "o", "a"]);
    app.agents[1].harness = crate::harness::Kind::OpenAi;
    app.agents[2].harness = crate::harness::Kind::Antigravity;
    let (n, i) = crate::harness::native::patch::shown("*** Begin Patch\n*** Add File: o.rs\n+one\n+two\n*** End Patch", std::path::Path::new(""));
    for (m, id, name, input) in [
        (0, "c", "Write".to_owned(), json!({"file_path":"c.rs","content":"one\ntwo"})),
        (1, "o", n, i),
        (2, "a", "write_file".to_owned(), json!({"Path":"a.rs","Content":"one\ntwo"})),
    ] {
        app.agent_event(m, AgentEvent::ToolUse { id: id.into(), name, input });
        app.agent_event(m, AgentEvent::ToolResult { id: id.into(), is_error: false, text: "ok".into() });
    }
    let view = app.view();
    let tools: Vec<_> = view.regions()[0].unwrap().child_nodes().iter().filter(|n| n.kind() == "tool").collect();
    assert_eq!(tools.len(), 3);
    for (tool, path) in tools.into_iter().zip(["c.rs", "o.rs", "a.rs"]) {
        assert_eq!(tool.props()["meta"], json!(["+2"]), "{path}");
        let diff = tool.child_nodes().iter().find(|n| n.kind() == "diff").unwrap_or_else(|| panic!("{path}: no diff"));
        assert_eq!(diff.props()["path"], path);
        assert_eq!(diff.props()["hunks"], json!([{ "oldStart": 1, "newStart": 1, "lines": ["+one", "+two"] }]), "{path}");
    }
}
