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

use super::*;
use crate::runtime::hub::{About, Claimed, Posted};
use crate::runtime::server::{self, Local};
use serde_json::{Value, json};
use std::sync::Mutex;
use std::sync::mpsc::Receiver;

/// A member's program that keeps what it is told, in order.
struct Told(Arc<Mutex<Vec<String>>>);

impl Told {
    fn keep(&self, line: String) -> io::Result<()> {
        self.0.lock().unwrap().push(line);
        Ok(())
    }
}

impl harness::Harness for Told {
    fn send(&mut self, _: &str, turn: &harness::Turn) -> io::Result<()> {
        self.keep(format!("turn at {}", turn.effort.unwrap_or("default")))
    }
    fn note(&mut self, text: &str) -> io::Result<bool> {
        self.keep(text.into()).map(|()| true)
    }
    fn set_effort(&mut self, effort: Option<&str>) -> io::Result<()> {
        self.keep(format!("effort {}", effort.unwrap_or("default")))
    }
    fn compact(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn interrupt(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn set_model(&mut self, _: Option<&str>) -> io::Result<()> {
        Ok(())
    }
    fn set_mode(&mut self, _: &str) -> io::Result<()> {
        Ok(())
    }
    fn answer(&mut self, _: &str, _: harness::Answer) -> io::Result<()> {
        Ok(())
    }
    fn kill(&mut self) {}
    fn wait(&mut self) -> bool {
        true
    }
}

/// ann writes, rob reviews and fay advises, each on Opus, on a real server.
struct Group {
    app: App,
    locals: Vec<Local>,
    told: Vec<Arc<Mutex<Vec<String>>>>,
    posts: Receiver<Posted>,
    claims: Receiver<Claimed>,
    server: Option<server::Server>,
    _dir: tempfile::TempDir,
}

const NAMES: [&str; 3] = ["ann", "rob", "fay"];
const FAY: usize = 2;

impl Drop for Group {
    fn drop(&mut self) {
        self.locals.clear();
        self.server.take().unwrap().close().unwrap();
    }
}

impl Group {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
        paths.make_data().unwrap();
        let (hub, server) = server::start(&paths).unwrap();
        hub.set_roles(vec![("ann".into(), Role::Writer), ("rob".into(), Role::Reviewer), ("fay".into(), Role::Advisor)]);
        let (post, posts) = mpsc::channel();
        hub.set_listener(post);
        let (claim, claims) = mpsc::channel();
        hub.set_effort_claims(claim);
        let mut app = App::offline(&NAMES);
        (app.hub, app.paths) = (hub.clone(), paths.clone());
        app.sync_roster();
        let mut told = Vec::new();
        for a in &mut app.agents {
            let kept: Arc<Mutex<Vec<String>>> = Arc::default();
            a.model = Some("opus".into());
            a.run_on(Box::new(Told(kept.clone())));
            a.status = Status::Idle;
            told.push(kept);
        }
        let locals = NAMES.iter().map(|n| Local::join(hub.clone(), &paths, n).unwrap()).collect();
        let mut group = Self { app, locals, told, posts, claims, server: Some(server), _dir: dir };
        group.post();
        group
    }

    /// The app reads what the hub posted.
    fn post(&mut self) {
        for post in self.posts.try_iter().collect::<Vec<_>>() {
            self.app.posted(post);
        }
    }

    /// Member `i` calls `tool` while the app runs.
    fn call(&mut self, i: usize, tool: &str, args: Value) -> String {
        let Self { app, locals, claims, .. } = self;
        let local = &mut locals[i];
        let (text, failed) = thread::scope(|s| {
            let call = s.spawn(move || local.call(tool, Some(&serde_json::value::to_raw_value(&args).unwrap()), "1", &AtomicBool::new(false)));
            while !call.is_finished() {
                if let Ok(claimed) = claims.recv_timeout(Duration::from_millis(1)) {
                    app.effort_claimed(claimed);
                }
            }
            call.join().unwrap()
        });
        self.locals[i].kept(true);
        assert!(!failed, "{tool}: {text}");
        self.post();
        text
    }

    /// Adds a task with `effort`; its id.
    fn task(&mut self, effort: Option<&str>) -> i64 {
        let accept: Vec<String> = effort.map(|e| format!("effort: {e}")).into_iter().collect();
        let text = self.call(FAY, "task", json!({"title": "@ann work", "accept": accept}));
        text.strip_prefix("added task ").unwrap().split([';', '\n']).next().unwrap().parse().unwrap()
    }

    fn say(&mut self, line: &str) -> String {
        self.app.submit(line);
        self.app.entries.last().unwrap().text.clone()
    }

    fn effort(&self, i: usize) -> &str {
        self.app.agents[i].effort.as_deref().unwrap_or("default")
    }

    fn told(&self, i: usize) -> Vec<String> {
        std::mem::take(&mut *self.told[i].lock().unwrap())
    }

    /// Member `i` is in a turn.
    fn works(&mut self, i: usize) {
        self.app.agents[i].works();
        self.app.agents[i].begin_turn();
    }

    fn rests(&mut self, i: usize) {
        self.app.agents[i].status = Status::Idle;
        self.app.agents[i].since = None;
    }

    fn done(&mut self, id: i64) {
        self.call(0, "done", json!({"id": id, "note": "measured", "no_commit": true}));
    }
}

#[test]
fn an_auto_effort_is_that_of_the_task_the_member_works_on() {
    let mut g = Group::new();
    let (high, low, none) = (g.task(Some("high")), g.task(Some("low")), g.task(None));
    g.call(0, "claim", json!({"id": high}));
    assert_eq!(g.effort(0), "default", "a member not on auto");
    assert_eq!(
        g.say("/effort @ann auto"),
        "@ann: effort auto is on. It works at the effort of the task it holds, and at the model's default when that task has none. Now: high."
    );
    g.say("/effort @rob auto");
    g.call(0, "claim", json!({"id": low}));
    assert_eq!(g.effort(0), "low", "the task claimed last");
    // a later task with no effort: its default, not an older task's effort
    g.call(0, "claim", json!({"id": none}));
    assert_eq!(g.effort(0), "default");
    g.call(0, "drop", json!({"id": none, "note": "not needed"}));
    assert_eq!(g.effort(0), "low", "a drop goes back to the other task");
    // in review: the other task in work
    g.done(low);
    assert_eq!(g.effort(0), "high");
    g.done(high);
    assert_eq!(g.effort(0), "default", "no task in work");
    // sent back: its owner, not its reviewer
    g.told(0);
    g.call(1, "review", json!({"id": low, "approve": false, "note": "fix it", "findings": ["a:1 wrong"]}));
    assert_eq!((g.effort(0), g.effort(1)), ("low", "default"));
    assert_eq!(g.told(0), ["effort low", "turn at low"], "before the turn's first request, with no line");
    g.rests(0);
    // a check's return names no owner in `whom`
    g.call(1, "review", json!({"id": high, "approve": true, "note": "good"}));
    assert!(g.app.hub.write(|s| s.undone(high)).unwrap());
    g.app.hub.notice_to("check", "@ann the check failed", Some("ann"), About::of("ann", Some(high), Some("check.back"))).unwrap();
    g.post();
    assert_eq!(g.effort(0), "high");
    // the person's /assign, and a new effort of the task in work
    let given = g.task(Some("xhigh"));
    g.app.submit(&format!("/assign {given} @ann"));
    g.post();
    assert_eq!(g.effort(0), "xhigh");
    g.call(FAY, "task_accept", json!({"id": given, "accept": ["effort: medium"]}));
    assert_eq!((g.effort(0), g.effort(1), g.effort(FAY)), ("medium", "default", "default"));

    // a restart finds the same, by the store and the picks alone
    let (mut ann, _) = kept_agent(&g.app.paths, &g.app.hub, &g.app.opts, harness::provider::Route::Plan, "ann");
    assert!(ann.auto_effort && ann.effort.is_none());
    ann.model = Some("opus".into());
    g.app.agents[0] = ann;
    g.app.sync_roster();
    assert_eq!(g.effort(0), "medium");

    // the person's pick ends it at once; the task keeps its own
    assert_eq!(g.say("/effort @ann high"), "@ann now thinks at high");
    assert_eq!((g.effort(0), g.app.agents[0].auto_effort), ("high", false));
    g.done(given);
    assert_eq!(g.effort(0), "high");
    assert!(g.app.hub.read(|s| s.accept(given)).unwrap().contains("effort: medium"));
}

#[test]
fn an_effort_claimed_in_a_turn_comes_with_one_line_only_when_the_turn_changes() {
    let mut g = Group::new();
    let ids = [Some("high"), Some("high"), None, Some("high")].map(|e| g.task(e));
    g.say("/effort @ann auto");
    g.works(0);
    g.told(0);
    g.call(0, "claim", json!({"id": ids[0]}));
    assert_eq!(g.told(0), ["effort high".to_owned(), format!("[collab] Task {} runs at high effort. Go on.", ids[0])]);
    g.call(0, "claim", json!({"id": ids[1]}));
    assert!(g.told(0).is_empty(), "the turn runs at it");
    g.call(0, "claim", json!({"id": ids[2]}));
    assert_eq!(g.told(0), ["effort default".to_owned(), format!("[collab] Task {} runs at default effort. Go on.", ids[2])]);
    // a done adds no line, and the turn goes on as it was
    g.done(ids[2]);
    assert_eq!(g.told(0), ["effort high"]);
    g.call(0, "claim", json!({"id": ids[3]}));
    assert_eq!(g.told(0), [format!("[collab] Task {} runs at high effort. Go on.", ids[3])]);
    // a new turn starts at the effort set; a stopped one gets no line
    g.rests(0);
    g.works(0);
    g.app.agents[0].stopped = true;
    let last = g.task(Some("low"));
    g.told(0);
    g.call(0, "claim", json!({"id": last}));
    assert_eq!(g.told(0), ["effort low"]);
}

/// Claude Code ends by itself in a claim that the app has not read. The
/// member's next program, at work by then, gets no line of the old turn.
#[test]
fn a_claim_of_a_program_that_ended_tells_the_next_one_nothing() {
    use std::io::{BufRead, BufReader, Write};
    let mut g = Group::new();
    let id = g.task(Some("high"));
    g.say("/effort @ann auto");
    let gone: Arc<AtomicBool> = Arc::default();
    g.app.hub.set_program("ann", gone.clone());
    g.locals.remove(0);
    let mut old = crate::platform::ipc::connect(&g.app.paths.sock).unwrap();
    crate::platform::ipc::read_timeout(&old, Some(Duration::from_secs(10))).unwrap();
    let claim = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "claim", "arguments": {"id": id}}});
    write!(old, "collab-hello ann managed\n{claim}\n").unwrap();
    let claimed = g.claims.recv_timeout(Duration::from_secs(10)).unwrap();
    let from = Instant::now();
    gone.store(true, std::sync::atomic::Ordering::Release);
    BufReader::new(old).read_line(&mut String::new()).unwrap();
    assert!(from.elapsed() < Duration::from_secs(2), "{:?}", from.elapsed());

    g.app.hub.set_program("ann", Arc::default());
    g.works(0);
    g.told(0);
    g.app.effort_claimed(claimed);
    assert_eq!(g.told(0), ["effort high"], "its effort is the store's, with no line");
}

#[test]
fn an_auto_effort_goes_on_only_where_the_prompt_cache_stays() {
    let mut g = Group::new();
    let id = g.task(Some("high"));
    g.call(0, "claim", json!({"id": id}));
    for model in ["claude-opus-5-1", "claude-fable-5", "claude-haiku-4-5-20251001", "antigravity/gemini-x"] {
        (g.app.agents[0].model, g.app.agents[0].harness) = (Some(model.into()), harness::Kind::of(Some(model)));
        let said = g.say("/effort @ann auto");
        assert!(said.starts_with("@ann: effort auto does not go on. An effort change makes ") && said.contains("without the prompt cache"), "{model}: {said}");
        assert!(!g.app.agents[0].auto_effort);
        assert!(!g.say("/effort @ann hihg").contains("auto"), "{model}");
    }
    g.app.agents[0].harness = harness::Kind::Claude;
    g.app.agents[0].model = None;
    assert!(g.say("/effort @ann auto").ends_with(super::MODEL_UNKNOWN));
    for model in ["fable", "claude-opus-5-5", "claude-sonnet-5-6[1m]", "claude-haiku-5-5-20261001"] {
        g.app.agents[0].model = Some(model.into());
        assert!(g.say("/effort @ann hihg").ends_with(", default, auto"), "{model}");
    }
    g.say("/effort @ann auto");
    assert_eq!(g.effort(0), "high");
    // its model changes to one that does not keep it, and back
    g.say("/model @ann haiku");
    assert_eq!(g.effort(0), "high");
    g.app.agents[0].init = Some(crate::runtime::member::Init { model: "claude-haiku-4-5".into(), ..Default::default() });
    g.app.sync_efforts();
    assert_eq!((g.effort(0), g.app.agents[0].auto_effort), ("default", true), "its program runs an older version");
    g.say("/model @ann opus");
    assert_eq!(g.effort(0), "high");
}

/// The Members effort control in Tern (and on the Web): its steps, the one
/// it is on, and its words.
fn control(app: &App) -> (Vec<String>, String, String) {
    let group = app.members_picker().to_json()["c"][0]["c"][0].clone();
    let steps = group["c"][1]["c"].as_array().unwrap();
    let name = |b: &Value| b["p"]["text"].as_str().unwrap().to_owned();
    (steps.iter().map(name).collect(), steps.iter().filter(|b| b["p"]["on"] == true).map(name).collect(), group.to_string())
}

#[test]
fn the_members_effort_control_has_auto_and_names_the_task() {
    let mut g = Group::new();
    let id = g.task(Some("high"));
    g.app.panel = Some((Panel::Members, 0));
    g.app.tern = true;
    let (steps, on, words) = control(&g.app);
    assert_eq!(steps, ["auto", "default", "low", "medium", "high", "xhigh", "max"]);
    assert!(on == "default" && words.contains(AUTO_HINT), "{words}");
    // ← from the default
    g.app.key(KeyEvent::from(KeyCode::Left));
    let (_, on, words) = control(&g.app);
    assert!(on == "auto" && !words.contains("auto · "), "no task sets a level: {words}");
    g.call(0, "claim", json!({"id": id}));
    assert!(control(&g.app).2.contains(&format!("\"auto · high · #{id}\"")));
    let entries = g.app.entries.len();
    g.app.key(KeyEvent::from(KeyCode::Left));
    assert_eq!(g.app.entries.len(), entries, "auto is the first step");
    g.app.key(KeyEvent::from(KeyCode::Right));
    assert_eq!((g.effort(0), g.app.agents[0].auto_effort), ("default", false));

    // the terminal's window and picker: after the default
    g.app.tern = false;
    g.app.key(KeyEvent::from(KeyCode::Right));
    assert_eq!((g.effort(0), g.app.agents[0].auto_effort), ("high", true));
    let screen = |app: App| {
        let app = crate::tui::TerminalApp::new(app);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(130, 40)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        (crate::tui::buffer_text(term.backend().buffer(), false), app)
    };
    let (s, mut app) = screen(std::mem::replace(&mut g.app, App::offline(&NAMES)));
    assert!(s.contains(&format!("Effort  auto · high · #{id}")) && s.contains(AUTO_HINT), "{s}");
    assert!(s.contains("max     default auto"), "{s}");
    app.submit("/effort @ann");
    assert!(app.panel == Some((Panel::Effort(0), 6)));
    app.key(KeyEvent::from(KeyCode::Up));
    app.key(KeyEvent::from(KeyCode::Enter));
    assert!(!app.agents[0].auto_effort);
    app.submit("/effort @ann");
    app.key(KeyEvent::from(KeyCode::Down));
    app.key(KeyEvent::from(KeyCode::Enter));
    assert!(app.agents[0].auto_effort);

    // no step on a model that does not keep the cache; a kept `auto` shows
    app.agents[0].model = Some("claude-opus-5-1".into());
    app.sync_efforts();
    let (steps, on, words) = control(&app);
    assert!(steps[0] == "auto" && on == "auto" && !words.contains("auto · "), "{words}");
    app.on_msg(tsp::Msg::SetEffort(0, "low".into()));
    let (steps, _, words) = control(&app);
    assert!(steps[0] == "default" && !words.contains(AUTO_HINT), "{words}");
    app.on_msg(tsp::Msg::SetEffort(0, "auto".into()));
    assert!(!app.agents[0].auto_effort);
}

#[test]
fn the_effort_command_and_its_help_name_auto() {
    let mut g = Group::new();
    assert!(g.say("/effort @nobody").ends_with("max, default, auto"));
    assert!(g.say("/effort @ann hihg").ends_with("max, default, auto"));
    let (_, words) = help::help_commands().flat_map(|(_, commands)| commands).find(|(command, _)| *command == "/effort @name L").unwrap();
    assert!(words.detail.contains("max, default or auto"), "{}", words.detail);
}

#[test]
fn a_tasks_screens_show_its_effort_and_who_set_it() {
    use tsp::web_tasks::Action;
    let mut g = Group::new();
    let detail = |g: &Group| g.app.web_tasks_panel("").to_json()["c"][0]["p"]["detail"].clone();
    let (id, none) = (g.task(Some("low")), g.task(None));
    g.call(FAY, "task_accept", json!({"id": id, "accept": ["effort: low", "It works"]}));
    g.app.surface.browser = true;
    g.app.on_msg(tsp::Msg::WebTask(Action::Detail(none)));
    let shown = detail(&g);
    assert!(shown["row"]["effort"].is_null() && shown["effortBy"].is_null(), "{shown}");
    g.app.on_msg(tsp::Msg::WebTask(Action::Detail(id)));
    let shown = detail(&g);
    assert_eq!((&shown["row"]["effort"], &shown["effortBy"]), (&json!("low"), &json!("fay")), "{shown}");
    assert_eq!(shown["accept"].as_array().unwrap().iter().map(|c| c["line"].as_str().unwrap()).collect::<Vec<_>>(), ["It works"]);
    assert_eq!(shown["editAccept"], "effort: low\nIt works");

    // the open details follow a change, and name the person who made it
    g.call(FAY, "task_accept", json!({"id": id, "accept": ["effort: high"]}));
    let shown = detail(&g);
    assert_eq!(shown["row"]["effort"], "high");
    assert_eq!((&shown["history"][0]["sentence"], &shown["history"][0]["detail"]), (&json!("fay changed the effort"), &json!("low → high")));
    let person = g.app.opts.human.clone();
    g.app.submit(&format!("/task-edit {id}\n--\neffort: xhigh"));
    g.post();
    let shown = detail(&g);
    assert_eq!((&shown["row"]["effort"], &shown["effortBy"]), (&json!("xhigh"), &json!(person)));
    assert_eq!(shown["history"][0]["detail"], "high → xhigh");
    // a first level and a removed one stand alone; beside new criteria the
    // change is a line of its own
    let last = |g: &Group| {
        let row = detail(g)["history"][0].clone();
        (row["sentence"].as_str().unwrap().to_owned(), row["detail"].as_str().unwrap_or_default().to_owned())
    };
    g.app.on_msg(tsp::Msg::WebTask(Action::Detail(none)));
    g.call(FAY, "task_accept", json!({"id": none, "accept": ["effort: low"]}));
    assert_eq!(last(&g), ("fay set the effort".into(), "low".into()));
    g.call(FAY, "task_accept", json!({"id": none, "accept": ["effort: high", "It works"]}));
    assert_eq!(last(&g), ("fay edited the acceptance criteria".into(), "Effort changed: low → high".into()));
    g.call(FAY, "task_accept", json!({"id": none, "accept": ["effort: default", "It works"]}));
    assert_eq!(last(&g), ("fay removed the effort".into(), "high".into()));
    g.app.submit(&format!("/task-edit {none}\n--\nIt runs"));
    g.post();
    assert_eq!(last(&g).1, "Criteria before:\nIt works\nCriteria after:\nIt runs");
    g.app.on_msg(tsp::Msg::WebTask(Action::Detail(id)));
    // the setter is found past the history shown; a restart reads the same
    for n in 0..60 {
        g.app.hub.post_about(SYSTEM, "metric", &format!("measured {n}"), &About::of("ann", Some(id), None)).unwrap();
    }
    g.app.surface.web_tasks = Default::default();
    let shown = detail(&g);
    assert!(shown["effortBy"] == person && !shown["history"].to_string().contains("effort"), "{shown}");

    // the list: on the Web, in Tern and in the terminal
    g.app.on_msg(tsp::Msg::WebTask(Action::Back));
    let mut board = String::new();
    g.app.hub.board(&mut board).unwrap();
    let rows = g.app.web_tasks_panel(&board).to_json()["c"][0]["p"]["rows"].clone();
    let efforts: Vec<_> = rows.as_array().unwrap().iter().map(|r| r["effort"].as_str()).collect();
    assert_eq!(efforts, [Some("xhigh"), None]);
    let list = |g: &Group| g.app.checklist(&board, "full").unwrap().to_json().to_string();
    assert!(list(&g).contains(r#""note":"effort xhigh""#), "{}", list(&g));
    // a task with parts: before its title, which can be cut
    let mut parts = String::new();
    g.call(FAY, "read", json!({}));
    g.call(FAY, "task", json!({"title": "A part", "parent": id}));
    g.app.hub.board(&mut parts).unwrap();
    let shown = g.app.checklist(&parts, "full").unwrap().to_json().to_string();
    assert!(shown.contains(&format!(r#""title":"task {id} · open · effort xhigh · "#)), "{shown}");
    g.call(FAY, "task_accept", json!({"id": id, "accept": ["effort: default"]}));
    assert!(!list(&g).contains("effort"), "the board's lines did not change: {}", list(&g));
}

/// A member on the ChatGPT plan works at its task's effort whatever the
/// plan's models list says; on the billed API the model decides.
#[test]
fn auto_effort_is_on_offer_to_each_member_on_the_plan() {
    use harness::openai::models;
    let home = tempfile::tempdir().unwrap();
    let lists = [
        ("none", None),
        ("other", Some(r#"[{"slug":"gpt-other","display_name":"Other","effort_updates":true}]"#)),
        ("old", Some(r#"[{"slug":"gpt-test","display_name":"Test"}]"#)),
        ("no", Some(r#"[{"slug":"gpt-test","display_name":"Test","effort_updates":false}]"#)),
        ("yes", Some(r#"[{"slug":"gpt-test","display_name":"Test","effort_updates":true}]"#)),
    ];
    for (dir, list) in lists {
        let path = home.path().join(dir);
        std::fs::create_dir(&path).unwrap();
        if let Some(list) = list {
            std::fs::write(path.join(models::FILE), list).unwrap();
        }
        models::HOME.set(Some(path));
        let mut g = Group::new();
        let id = g.task(Some("high"));
        g.call(0, "claim", json!({"id": id}));
        (g.app.agents[0].harness, g.app.agents[0].model) = (harness::Kind::OpenAi, Some("openai/gpt-test".into()));
        assert!(g.app.effort_steps(0).contains(&"auto"), "{dir}: Members has it");
        assert!(g.say("/effort @ann auto").starts_with("@ann: effort auto is on."), "{dir}");
        assert_eq!((g.effort(0), super::effort_said(&g.app.agents[0])), ("high", format!("auto · high · #{id}")), "{dir}");
        // the task lists, on the Web and in Tern
        g.app.surface.browser = true;
        g.app.on_msg(tsp::Msg::WebTask(tsp::web_tasks::Action::Back));
        let mut board = String::new();
        g.app.hub.board(&mut board).unwrap();
        let web = g.app.web_tasks_panel(&board).to_json()["c"][0]["p"]["rows"][0]["effort"].clone();
        let list = g.app.checklist(&board, "full").unwrap().to_json().to_string();
        assert!(web == "high" && list.contains("effort high"), "{dir}: {web} {list}");

        g.say("/effort @ann low");
        g.app.hub.api_spend.select_api(true);
        let said = g.say("/effort @ann auto");
        assert!(said.contains("does not go on") && said.contains("without the prompt cache"), "{dir}: {said}");
        assert!(!g.app.effort_steps(0).contains(&"auto"), "{dir}");
        g.app.agents[0].model = Some("openai/gpt-6.2-sol".into());
        assert!(g.say("/effort @ann auto").starts_with("@ann: effort auto is on."), "{dir}");
    }
    models::HOME.set(None);
}

/// The /effort picker promises that the prompt cache stays only where the
/// member's model is known to keep it.
#[test]
fn the_effort_picker_promises_the_cache_only_where_it_stays() {
    use harness::Kind;
    const THINKS: &str = "How hard it thinks: more is slower and costs more";
    let cases = [
        (Kind::Claude, Some("opus"), false, true),
        (Kind::Claude, Some("claude-opus-5-1"), false, false),
        (Kind::Claude, None, false, false),
        (Kind::OpenAi, Some("openai/gpt-6.2-sol"), false, false),
        (Kind::OpenAi, Some("openai/gpt-6.2-sol"), true, true),
        (Kind::OpenAi, Some("openai/gpt-test"), true, false),
    ];
    for (kind, model, api, stays) in cases {
        let mut app = App::offline(&NAMES);
        (app.agents[0].harness, app.agents[0].model) = (kind, model.map(str::to_owned));
        app.hub.api_spend.select_api(api);
        app.panel = Some((Panel::Effort(0), 0));
        app.tern = true;
        let tern = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
        app.tern = false;
        let app = crate::tui::TerminalApp::new(app);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(130, 40)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let terminal = crate::tui::buffer_text(term.backend().buffer(), false);
        for screen in [tern, terminal] {
            assert!(screen.contains(THINKS), "{model:?} api {api}: {screen}");
            assert_eq!(screen.contains("; its prompt cache stays"), stays, "{model:?} api {api}: {screen}");
        }
    }
}

/// A switch from the plan to an API key takes `auto` away while the /effort
/// picker is on it: Enter takes the last choice left, the one the picker marks.
#[test]
fn enter_in_the_effort_picker_after_auto_is_gone_takes_the_last_choice() {
    let mut g = Group::new();
    g.app.agents[0].harness = harness::Kind::OpenAi;
    g.app.agents[0].model = Some("openai/gpt-test".into());
    g.app.submit("/effort @ann high");
    let at = g.app.efforts_of(0).iter().position(|&e| e == "auto").unwrap() as u16;
    g.app.panel = Some((Panel::Effort(0), at));
    g.app.hub.api_spend.select_api(true);
    assert_eq!(g.app.efforts_of(0).last(), Some(&"default"));
    g.app.key(KeyEvent::from(KeyCode::Enter));
    assert!(!g.app.agents[0].auto_effort);
    assert_eq!(g.effort(0), "default");
}

#[test]
fn an_advisor_reads_who_is_on_auto_effort_and_how_to_set_one() {
    const LINE: &str =
        "Members on `auto`: @ann, @rob. Set a task's effort with the accept line `effort: LEVEL` (`low`, `medium`, `high`, `xhigh`; `default` removes it).\n";
    let mut g = Group::new();
    let (high, none) = (g.task(Some("high")), g.task(None));
    let before = g.call(FAY, "read", json!({}));
    assert!(!before.contains("auto") && !before.contains("· effort"), "{before}");
    let entries = g.app.entries.len();
    g.say("/effort @ann auto");
    g.say("/effort @rob auto");
    g.post();
    assert_eq!(g.app.entries.len(), entries + 2, "the two replies alone");
    assert!(g.told(FAY).is_empty(), "it wakes nobody");
    let read = g.call(FAY, "read", json!({}));
    assert_eq!(read.matches(" now on `auto`").count(), 1, "{read}");
    assert!(read.contains("@ann and @rob are now on `auto`: each works at the effort of the task it holds."), "{read}");
    assert!(read.contains(LINE), "{read}");
    assert!(read.contains(&format!("task {high} (open) @ann work · effort high\n")), "{read}");
    assert!(read.contains(&format!("task {none} (open) @ann work\n")), "{read}");
    // the line comes once; who is on auto stays
    let read = g.call(FAY, "read", json!({}));
    assert!(!read.contains("now on `auto`") && read.contains(LINE), "{read}");
    // no other member reads of it
    let read = g.call(1, "read", json!({}));
    assert!(!read.contains("auto") && !read.contains("· effort"), "{read}");
    // on and off again between two reads: only who is on it now
    g.say("/effort @ann high");
    g.say("/effort @ann auto");
    g.say("/effort @rob high");
    g.say("/effort @rob auto");
    g.say("/effort @ann high");
    let read = g.call(FAY, "read", json!({}));
    assert!(read.contains("@rob is now on `auto`: it works") && read.contains("Members on `auto`: @rob."), "{read}");
    assert!(!read.contains("@ann is") && !read.contains("@ann and"), "{read}");
    g.say("/effort @ann auto");
    g.say("/effort @ann high");
    g.say("/effort @rob high");
    let read = g.call(FAY, "read", json!({}));
    assert!(!read.contains("on `auto`") && !read.contains("· effort"), "nobody is on it: {read}");

    // with no advisor nothing is kept
    let kept = |g: &Group| g.app.hub.read(|s| s.message_count()).unwrap();
    g.app.hub.set_role("fay", None);
    g.say("/effort @ann default");
    let n = kept(&g);
    g.say("/effort @ann auto");
    assert_eq!(kept(&g), n);
}
