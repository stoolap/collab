// Copyright 2026 Stoolap Contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use super::super::tsp::Msg;
use super::*;
use crate::harness::claude::sessions::tests::{id, said, write};

/// A group of @alice, with a Claude Code of made-up sessions that `names`
/// find by their own environment.
fn group(names: &[&str]) -> TerminalApp {
    let app = TerminalApp::offline(&["alice"]);
    let config = app.paths.data.join("claude-fixture");
    std::fs::create_dir_all(app.paths.data.join("env")).unwrap();
    std::fs::create_dir_all(&config).unwrap();
    for name in names {
        std::fs::write(app.paths.data.join("env").join(name), format!("CLAUDE_CONFIG_DIR={}\n", config.display())).unwrap();
    }
    app
}

/// A picker of made-up sessions, one without a title.
pub(crate) fn made_up() -> Pick {
    let now = chrono::Utc::now().timestamp();
    let rows = [
        (300, "Plan the paper kite's tail"),
        (7_300, "Fix the wind table when the forecast has no gusts, then compare it with last week's flights and write down what changed"),
        (90_000, ""),
        (260_000, "Review the launch checklist"),
    ];
    let rows = (1..).zip(rows).map(|(n, (ago, title))| Saved { id: id(n), changed: now - ago, title: title.into() }).collect();
    Pick { name: "bob".into(), model: None, typed: None, rows: Some(rows), stop: Default::default() }
}

/// Three sessions: a person's two and a program's.
fn sessions(app: &App) {
    let (root, folder) = (app.paths.root.to_string_lossy().into_owned(), app.sessions_of("bob").unwrap());
    assert!(folder.starts_with(app.paths.data.join("claude-fixture")));
    write(&folder, 1, 7200, &[said(&root, "cli", "Fold a paper kite")]);
    write(&folder, 2, 30, &[said(&root, "cli", "Pick the kite's colours")]);
    write(&folder, 3, 60, &[said(&root, "sdk-cli", "Count the kites")]);
}

fn reply(app: &App) -> &str {
    &app.entries.last().unwrap().text
}

fn press(app: &mut TerminalApp, key: KeyCode) {
    app.handle(Ev::Key(KeyEvent::from(key)));
}

fn screen(app: &TerminalApp) -> String {
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    buffer_text(term.backend().buffer(), false)
}

fn restarted(app: &App, name: &str) -> Agent {
    kept_agent(&app.paths, &app.hub, &app.opts, harness::provider::Route::Plan, name).0
}

#[test]
fn spawn_resume_starts_the_member_as_the_start_option_does() {
    let mut app = group(&["bob"]);
    sessions(&app);
    app.submit(&format!("/spawn bob opus --resume {}", id(1)));
    assert_eq!(reply(&app), "@bob is a member; it goes on with a copy of session 00000001 on its first message");
    let args = |app: &App, a: &Agent, opts: &Options| {
        let (cmd, ..) = harness::claude::member(&a.launch(&app.paths, opts, "place", None)).unwrap();
        cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>()
    };
    // `collab --resume bob=SESSION`, in a group that has no such row
    let mut opts = Options { model: None, permission_mode: None, human: app.opts.human.clone(), resume: Vec::new(), name: None, hub: None };
    app.hub.write(|s| s.forget_session("bob")).unwrap();
    opts.resume = vec![("bob".into(), id(1))];
    let (by_option, _) = kept_agent(&app.paths, &app.hub, &opts, harness::provider::Route::Plan, "bob");
    opts.resume.clear();
    let bob = &app.agents[1];
    assert_eq!((&bob.dir, &bob.dir), (&by_option.dir, &app.paths.root));
    let launched = args(&app, bob, &opts);
    assert_eq!(launched, args(&app, &by_option, &opts));
    let at = launched.iter().position(|a| a == "--resume").unwrap();
    assert_eq!(launched[at + 1..at + 3], [id(1), "--fork-session".into()]);
}

#[test]
fn spawn_resume_is_kept_until_the_first_message_and_forgotten_by_kill() {
    let mut app = group(&["bob"]);
    sessions(&app);
    app.submit("/spawn bob --resume 00000001");
    let bob = restarted(&app, "bob");
    assert_eq!((bob.origin, bob.session, bob.dir), (Some(id(1)), None, app.paths.root.clone()));
    assert_eq!(app.hub.read(|s| s.saved_session("bob")).unwrap(), None);
    app.submit("/kill @bob");
    assert_eq!(restarted(&app, "bob").origin, None);
    // back in the same run, it still goes on with it
    app.submit("/spawn bob");
    assert!(!app.agents[1].removed);
    assert_eq!(restarted(&app, "bob").origin, Some(id(1)));
    // the copy has its own session from its first start
    app.hub.write(|s| s.save_session("bob", "copy", Some(&id(1)))).unwrap();
    let bob = restarted(&app, "bob");
    assert_eq!((bob.origin, bob.session), (Some(id(1)), Some("copy".into())));
    app.submit("/clear @bob");
    let bob = restarted(&app, "bob");
    assert_eq!((bob.origin, bob.session), (None, None));
}

#[test]
fn spawn_resume_follows_a_rename_before_the_first_message() {
    let app = group(&["bob"]);
    app.hub.write(|s| s.save_origin("bob", &id(1)).and_then(|()| s.rename_member("bob", "bea", false))).unwrap();
    assert_eq!((restarted(&app, "bea").origin, restarted(&app, "bob").origin), (Some(id(1)), None));
}

#[test]
fn spawn_resume_picks_a_session_in_the_terminal() {
    let mut app = group(&["bob"]);
    sessions(&app);
    app.submit("/spawn bob --resume");
    let s = screen(&app);
    for text in ["Resume as @bob", "now  00000002  Pick the kite's colours", "2h ago  00000001  Fold a paper kite", "Enter adds the member"] {
        assert!(s.contains(text), "{text}\n{s}");
    }
    assert!(!s.contains("Count the kites"), "{s}");
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Down);
    assert!(app.panel == Some((Panel::Sessions, 1)));
    press(&mut app, KeyCode::Esc);
    assert!(app.panel.is_none() && app.session_pick.is_none() && app.agents.len() == 1);
    app.submit("/spawn bob --resume");
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Enter);
    assert!(app.panel.is_none() && app.agents[1].origin == Some(id(1)));
    // a title goes to no message, reply or log line
    assert!(app.entries.iter().all(|e| !e.text.contains("kite") && !e.detail.contains("kite")));
}

#[test]
fn spawn_resume_picks_a_session_in_tern_and_on_the_web() {
    for browser in [false, true] {
        let mut app = group(&["bob"]);
        (app.tern, app.surface.browser) = (true, browser);
        sessions(&app);
        app.submit("/spawn bob --resume");
        let layer = app.view().regions()[2].unwrap().to_json().to_string();
        assert!(
            layer.contains("Fold a paper kite") && layer.contains(r#""changed":"2h ago","id":"00000001""#) && !layer.contains("Count the kites"),
            "{layer}"
        );
        app.on_msg(Msg::SessionPick(id(1)));
        assert!(app.panel == Some((Panel::Sessions, 1)));
        // a row the list does not have adds nobody
        app.on_msg(Msg::Session(id(3)));
        assert_eq!(app.agents.len(), 1);
        app.on_msg(Msg::Session(id(1)));
        assert!(app.panel.is_none() && app.agents[1].origin == Some(id(1)));
        // the keys come to collab: the picked row is drawn, and Enter takes it
        std::fs::copy(app.paths.data.join("env/bob"), app.paths.data.join("env/cat")).unwrap();
        app.submit("/spawn cat --resume");
        press(&mut app, KeyCode::Down);
        let layer = app.view().regions()[2].unwrap().to_json().to_string();
        assert!(layer.contains(&format!(r#""selected":"{}""#, id(1))), "{layer}");
        press(&mut app, KeyCode::Up);
        press(&mut app, KeyCode::Enter);
        assert!(app.panel.is_none() && app.agents[2].origin == Some(id(2)));
        std::fs::copy(app.paths.data.join("env/bob"), app.paths.data.join("env/dan")).unwrap();
        app.submit("/spawn dan --resume");
        app.on_msg(Msg::ClosePanel);
        assert!(app.panel.is_none() && app.session_pick.is_none() && app.agents.len() == 3);
    }
}

#[test]
fn spawn_resume_drops_rows_that_come_after_escape() {
    let mut app = group(&["bob"]);
    sessions(&app);
    let (tx, rx) = mpsc::channel();
    app.tx = Some(tx);
    let read = |app: &mut TerminalApp| {
        app.submit("/spawn bob --resume");
        assert!(screen(app).contains("Reading this folder's Claude Code sessions…"));
        // Enter has no row to take yet
        press(app, KeyCode::Enter);
        assert!(app.panel == Some((Panel::Sessions, 0)) && app.agents.len() == 1);
        loop {
            let ev = rx.recv_timeout(Duration::from_secs(10)).unwrap();
            if matches!(ev, Ev::Sessions(..)) {
                return ev;
            }
        }
    };
    let late = read(&mut app);
    press(&mut app, KeyCode::Esc);
    app.handle(late);
    assert!(app.panel.is_none() && app.session_pick.is_none());
    // nor does a new picker take the old one's
    let old = read(&mut app);
    press(&mut app, KeyCode::Esc);
    let new = read(&mut app);
    app.handle(old);
    assert!(app.session_pick.as_ref().unwrap().rows.is_none());
    app.handle(new);
    assert_eq!(app.session_pick.as_ref().unwrap().rows.as_ref().unwrap().len(), 2);
}

#[test]
fn spawn_resume_ends_the_search_for_a_typed_session() {
    let mut app = group(&["bob", "cat"]);
    sessions(&app);
    let (tx, rx) = mpsc::channel();
    app.tx = Some(tx);
    let answer = || {
        loop {
            let ev = rx.recv_timeout(Duration::from_secs(10)).unwrap();
            if matches!(ev, Ev::Sessions(..)) {
                return ev;
            }
        }
    };
    for end in ["esc", "stop", "close"] {
        app.submit("/spawn bob --resume 00000001");
        // no picker opens, and a second search does not end the first
        assert!(app.finds_session() && app.panel.is_none(), "{end}");
        app.submit("/spawn cat --resume 00000002");
        assert!(reply(&app).starts_with("Still looking for @bob's session"), "{}", reply(&app));
        let stop = app.session_pick.as_ref().unwrap().stop.clone();
        match end {
            "esc" => press(&mut app, KeyCode::Esc),
            "stop" => app.submit("/stop @all"),
            _ => drop(app.on_msg(Msg::ClosePanel)),
        }
        assert!(stop.load(Ordering::Relaxed) && app.session_pick.is_none(), "{end}");
        // its answer may be on the way already
        app.handle(Ev::Sessions(stop, Ok(Read::Found(Some(id(1))))));
        app.handle(answer());
        assert!(app.agents.len() == 1 && restarted(&app, "bob").origin.is_none(), "{end}");
    }
    // /stop ends the picker's read too, but leaves one that has its rows
    app.submit("/spawn bob --resume");
    app.submit("/stop @all");
    assert!(app.panel.is_none() && app.session_pick.is_none());
    app.handle(answer());
    app.submit("/spawn bob --resume");
    app.handle(answer());
    app.submit("/stop @all");
    assert!(app.panel == Some((Panel::Sessions, 0)) && app.agents.len() == 1);
    press(&mut app, KeyCode::Esc);

    // the name was taken while the search ran
    app.submit("/spawn bob --resume 00000001");
    app.submit("/spawn bob");
    app.handle(answer());
    assert_eq!(reply(&app), "@bob is already a member: choose another name");
    app.submit("/spawn cat --resume 00000002");
    app.handle(answer());
    assert_eq!((app.agents.len(), app.agents[2].origin.clone()), (3, Some(id(2))));
}

#[test]
fn spawn_resume_says_what_to_type_and_adds_nobody() {
    let mut app = group(&["bob", "cat", "me"]);
    let root = app.paths.root.display().to_string();
    app.submit("/spawn bob --resume");
    assert!(reply(&app).starts_with(&format!("{root} has no Claude Code session to go on with.")), "{}", reply(&app));
    assert!(app.panel.is_none());
    sessions(&app);
    app.agents[0].session = Some(id(2));
    app.hub.write(|s| s.save_session("cat", "old", None)).unwrap();
    let human = app.opts.human.clone();
    for (typed, says) in [
        (format!("bob --resume {}", id(9)), format!("{root} has no Claude Code session {}. /spawn bob --resume lists its sessions.", id(9))),
        ("bob opus --resume nothing".into(), format!("{root} has no Claude Code session nothing. /spawn bob opus --resume lists its sessions.")),
        ("bob --resume 00000002".into(), "@alice runs on session 00000002. /spawn bob --resume lists the others.".into()),
        ("alice --resume".into(), "@alice is already a member: choose another name".into()),
        ("cat --resume".into(), "@cat was a member here and has its own conversation: choose another name".into()),
        ("Bob! --resume".into(), USAGE.into()),
        (format!("{human} --resume"), USAGE.into()),
        ("--resume".into(), USAGE.into()),
        ("bob --resume a b".into(), USAGE.into()),
        ("bob opus haiku --resume".into(), USAGE.into()),
        (
            "bob openai/gpt-6.2-sol --resume".into(),
            "A Claude Code session needs a Claude Code model, and openai/gpt-6.2-sol is not one. Type /spawn bob opus --resume, for example.".into(),
        ),
    ] {
        app.submit(&format!("/spawn {typed}"));
        assert_eq!(reply(&app), says, "{typed}");
        assert!(app.agents.len() == 1 && app.panel.is_none(), "{typed}");
    }
    // the group's own model counts when none is named
    app.opts.model = Some("openai/gpt-6.2-sol".into());
    app.submit("/spawn bob --resume 00000001");
    assert!(reply(&app).contains("openai/gpt-6.2-sol is not one") && app.agents.len() == 1);
    // a session that @alice runs on is not listed; a program's can be named
    app.opts.model = None;
    app.submit("/spawn bob --resume");
    assert_eq!(app.session_pick.as_ref().unwrap().rows.as_ref().unwrap().iter().map(|s| s.id.clone()).collect::<Vec<_>>(), [id(1)]);
    press(&mut app, KeyCode::Esc);
    app.submit("/spawn bob --resume 00000003");
    assert_eq!(app.agents[1].origin, Some(id(3)));
    // killed after it had its own conversation, the name stays its own
    app.agents[1].removed = true;
    app.submit("/spawn bob --resume 00000001");
    assert_eq!(reply(&app), "@bob was a member here and has its own conversation: choose another name");
    assert!(app.agents[1].removed);
}
