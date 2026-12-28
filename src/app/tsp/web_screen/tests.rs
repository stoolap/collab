use super::*;
use crate::app::{Ev, Panel, tests::core_app as app, tsp::EDITOR};
use serde_json::{Value, json};

mod command_use;
mod external;
mod idle;
mod mentions;
mod poll;
mod queued;
mod rail;
mod returns;
mod start;
mod usage;

const WAIT: Duration = Duration::from_secs(3);
const PROJECT: &str = "/home/example/projects/collab";

struct Memory {
    input: Receiver<Option<Vec<u8>>>,
    output: mpsc::Sender<Vec<u8>>,
    waker: Waker,
    blocked: Option<Receiver<()>>,
}

impl Terminal for Memory {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        let _ = self.output.send(bytes.to_vec());
        if bytes.starts_with(b"\x1b_tsp;f;")
            && let Some(wait) = self.blocked.take()
        {
            let _ = wait.recv_timeout(WAIT);
            return Err(io::Error::other("write limit"));
        }
        Ok(())
    }

    fn read(&mut self, buf: &mut [u8], timeout: Option<Duration>) -> io::Result<Option<usize>> {
        // Unlike a real terminal, this channel cannot wait on the SDK's
        // waker. Return regularly so Session::next can check it.
        let poll = Duration::from_millis(10);
        match self.input.recv_timeout(timeout.map_or(poll, |wait| wait.min(poll))) {
            Ok(Some(bytes)) => {
                buf[..bytes.len()].copy_from_slice(&bytes);
                Ok(Some(bytes.len()))
            }
            Ok(None) | Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
            Err(mpsc::RecvTimeoutError::Disconnected) => Ok(Some(0)),
        }
    }

    fn waker(&self) -> Option<Waker> {
        Some(self.waker.clone())
    }
}

struct Tab {
    input: mpsc::Sender<Option<Vec<u8>>>,
    output: Receiver<Vec<u8>>,
}

impl Tab {
    fn new(term: &str, credits: u32, cols: u32) -> (Self, Memory, Wake) {
        Self::new_with_clock(term, credits, cols, false)
    }

    fn new_with_clock(term: &str, credits: u32, cols: u32, hour12: bool) -> (Self, Memory, Wake) {
        Self::with_features(term, credits, cols, hour12, &["send", "edit"])
    }

    fn with_features(term: &str, credits: u32, cols: u32, hour12: bool, features: &[&str]) -> (Self, Memory, Wake) {
        let (input, rx) = mpsc::channel();
        let (tx, output) = mpsc::channel();
        let waker = Waker::new().unwrap();
        let wake = {
            let waker = waker.clone();
            let input = input.clone();
            Arc::new(move || {
                waker.wake();
                let _ = input.send(None);
            })
        };
        let hello = json!({"r":"hello","v":1,"term":term,"apc":65536,"credits":credits,"cols":cols,"features":features,"hour12":hour12});
        input.send(Some(format!("\x1b_tsp;r;{hello}\x1b\\").into_bytes())).unwrap();
        (Self { input, output }, Memory { input: rx, output: tx, waker, blocked: None }, wake)
    }

    fn event(&self, value: Value) {
        self.input.send(Some(format!("\x1b_tsp;e;{value}\x1b\\").into_bytes())).unwrap();
    }

    #[track_caller]
    fn until(&self, find: impl Fn(&str) -> bool) -> String {
        self.within(WAIT, find)
    }

    #[track_caller]
    fn within(&self, wait: Duration, find: impl Fn(&str) -> bool) -> String {
        let until = Instant::now() + wait;
        let mut last = String::new();
        loop {
            let bytes = match self.output.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(bytes) => bytes,
                Err(e) => panic!("{e}; last packet: {last}"),
            };
            let text = String::from_utf8_lossy(&bytes);
            if find(&text) {
                return text.into_owned();
            }
            last = text.chars().take(600).collect();
        }
    }

    #[track_caller]
    fn frame_with(&self, text: &str) -> Value {
        self.frame_within(WAIT, text)
    }

    #[track_caller]
    fn frame_within(&self, wait: Duration, text: &str) -> Value {
        let frame = self.within(wait, |s| s.starts_with("\x1b_tsp;f;") && s.contains(text));
        serde_json::from_str(frame.strip_prefix("\x1b_tsp;f;").unwrap().strip_suffix("\x1b\\").unwrap()).unwrap()
    }

    /// The last frame comes after the server stopped and the database closed,
    /// which takes seconds on a machine with a slow disk.
    #[track_caller]
    fn closed(&self) {
        self.frame_within(WAIT * 10, "Collab closed.");
    }

    fn ack(&self, frame: &Value) {
        self.event(json!({"ev":"ack","sf":frame["sf"],"s":frame["s"]}));
    }

    fn send(&self, text: &str) {
        self.event(json!({"ev":"send","sf":"s1","id":EDITOR,"text":text}));
    }
}

fn wake_loop(browser: &mut Browser, app: &mut App, events: &Receiver<()>, until: impl Fn(&Browser, &App) -> bool) {
    let deadline = Instant::now() + WAIT;
    loop {
        browser.update(app);
        if until(browser, app) {
            return;
        }
        events.recv_timeout(deadline.saturating_duration_since(Instant::now())).unwrap();
    }
}

fn browser(inbox: &WebScreenInbox) -> (Browser, Receiver<()>) {
    browser_for(inbox, Path::new(PROJECT))
}

fn browser_for(inbox: &WebScreenInbox, root: &Path) -> (Browser, Receiver<()>) {
    let (tx, rx) = mpsc::sync_channel(1);
    (
        Browser::new(
            inbox.clone(),
            Arc::new(move || {
                let _ = tx.try_send(());
            }),
            root,
            None,
        ),
        rx,
    )
}

#[test]
#[ignore = "capture a reference picker on the live web page"]
fn hash_picker_web_fixture() {
    let mut app = crate::app::tsp::tests::targets::hash_fixture();
    let inbox = WebScreenInbox::default();
    let (mut browser, events) = browser(&inbox);
    let (tab, terminal, wake) = Tab::with_features("collab-web", 128, 100, false, &["dock", "styles", "scroll", "tray"]);
    assert!(inbox.attach(inbox.reserve(), Box::new(terminal), wake));
    wake_loop(&mut browser, &mut app, &events, |b, _| b.wants_ticks());
    assert!(browser.draw(&mut app, true, Instant::now()));
    let dir = Path::new(&std::env::var_os("COLLAB_REF_CAPTURE_DIR").unwrap()).canonicalize().unwrap();
    let temp = std::env::temp_dir().canonicalize().unwrap();
    assert!(dir.starts_with(&temp) && dir != temp);
    let deadline = Instant::now() + WAIT;
    let mut stream = Vec::new();
    loop {
        let packet = tab.output.recv_timeout(deadline.saturating_duration_since(Instant::now())).unwrap();
        stream.extend_from_slice(&packet);
        if packet.starts_with(b"\x1b_tsp;f;") {
            break;
        }
    }
    assert!(String::from_utf8_lossy(&stream).contains("layer.ac.sel.list"));
    std::fs::write(dir.join("hash-picker.tsp"), stream).unwrap();
}

#[test]
fn paper_kite_live_scene() {
    use super::super::Panel;

    rail::check_first_screen();
    for (name, stress, panel, root) in [
        ("paper-kite-live", false, None, "/projects/paper-kite"),
        ("paper-kite-rail-stress", true, None, "/projects/paper-kite"),
        ("paper-kite-inbox", true, Some((Panel::Inbox, "layer.inbox")), "/projects/paper-kite"),
        ("paper-kite-tasks", false, Some((Panel::Tasks, "layer.board")), "/projects/paper-kite"),
        ("paper-kite-rail-long", false, None, "/projects/paper-kite-export-comparison-workspace"),
        ("paper-kite-rail-unnamed", false, None, "/"),
    ] {
        let (mut app, now) = paper_kite_scene(stress);
        if let Some((panel, _)) = panel {
            if panel == Panel::Inbox {
                add_paper_kite_inbox_rows(&mut app);
                let cedar = app.inbox().iter().position(|row| app.entries[row.0].who == "cedar").unwrap();
                app.panel = Some((panel, cedar as u16));
            } else {
                app.panel = Some((panel, 0));
            }
        }
        let stream = record_paper_kite(&mut app, now, Path::new(root));
        let wire = String::from_utf8_lossy(&stream);
        assert!(wire.contains(concat!(r#""ver":""#, env!("CARGO_PKG_VERSION"), "\"")));
        if let Some((_, project)) = root.rsplit_once('/').filter(|(_, project)| !project.is_empty()) {
            assert!(wire.contains(&format!(r#""project":"{project}""#)));
        } else {
            assert!(!wire.contains("\"project\":"));
        }
        for marker in [
            r#""mode":"inline""#,
            "Keep the queue comparison",
            "@cedar",
            "@finch",
            "@pebble",
            "dock.line.bar.extras.folder",
            "layer.member-bar.pebble",
            "7 members",
        ] {
            assert!(wire.contains(marker), "Missing {marker} in {name}");
        }
        if stress && panel.is_none() {
            for marker in [
                "messages · 1 new",
                "dock.line.filters.address",
                "dock.line.bar.extras.ref.0",
                "dock.line.filters.watch",
                "dock.line.bar.extras.poll",
                "dock.line.bar.extras.paused",
                "dock.line.bar.extras.restart",
                "dock.line.bar.extras.keys",
                "compare the checked export",
            ] {
                assert!(wire.contains(marker), "Missing {marker} in {name}");
            }
        }
        if let Some((_, id)) = panel {
            assert!(wire.contains(&format!(r#""id":"{id}""#)), "Missing {id} in {name}");
        }
        if name == "paper-kite-inbox" {
            fn list(node: &Value) -> Option<&Vec<Value>> {
                let children = node["c"].as_array()?;
                if node["id"] == "layer.inbox.posts" { Some(children) } else { children.iter().find_map(list) }
            }
            let (_, frame) = wire.rsplit_once("\x1b_tsp;f;").unwrap();
            let frame: Value = serde_json::from_str(frame.strip_suffix("\x1b\\").unwrap()).unwrap();
            let rows = frame["ops"].as_array().unwrap().iter().filter_map(|op| op.get(4)).find_map(list).expect("the inbox list");
            for row in rows {
                assert!(row["p"]["inboxRow"].is_object(), "{row}");
                assert!(row["p"].get("label").is_none() && row["p"].get("value").is_none(), "{row}");
            }
        }
        save_paper_kite(name, &stream);
    }

    // My messages by keys from an empty composer: ↓ picks the second row, Enter opens it, Esc goes back to the list.
    use crate::app::key::{KeyCode, KeyEvent};
    let (mut app, now) = paper_kite_scene(true);
    app.posted(crate::runtime::hub::Posted {
        id: 901,
        author: "finch".into(),
        kind: "finding".into(),
        body: "@robin The export headers match the comparison report.".into(),
        mentions: vec!["robin".into()],
        about: Default::default(),
    });
    app.input.set(String::new());
    app.panel = Some((Panel::Inbox, 0));
    assert!(app.inbox().len() >= 2, "My messages needs two rows");
    let (mut browser, tab, events) = paper_kite_tab(&mut app, Path::new("/projects/paper-kite"));
    for (scene, code, marker) in [
        ("", None, "layer.inbox.posts"),
        ("-down", Some(KeyCode::Down), r#""selected":"layer.inbox.posts."#),
        ("-read", Some(KeyCode::Enter), "layer.inbox.thread"),
        ("-back", Some(KeyCode::Esc), "layer.inbox.posts"),
    ] {
        if let Some(code) = code {
            app.key(KeyEvent::from(code));
        }
        assert_eq!(app.reading.is_some(), scene == "-read", "{scene}: {:?}", app.reading);
        let stream = paper_kite_frame(&mut browser, &tab, &mut app, now, marker);
        let wire = String::from_utf8_lossy(&stream);
        let (_, frame) = wire.rsplit_once("\x1b_tsp;f;").unwrap();
        let frame: Value = serde_json::from_str(frame.strip_suffix("\x1b\\").unwrap()).unwrap();
        let seq = frame["s"].as_u64().unwrap();
        tab.ack(&frame);
        wake_loop(&mut browser, &mut app, &events, |b, _| b.last_ack >= seq);
        save_paper_kite(&format!("paper-kite-inbox-keys{scene}"), &stream);
    }
    assert!(app.reading.is_none(), "Esc goes back to the list");
}

fn add_paper_kite_inbox_rows(app: &mut App) {
    use crate::app::Kind;
    use crate::runtime::hub::Posted;
    use crate::store::TaskWait;

    let mut post = |id, author: &str, kind: &str, body: &str, at: &str| {
        app.posted(Posted { id, author: author.into(), kind: kind.into(), body: body.into(), mentions: vec!["robin".into()], about: Default::default() });
        app.entries.last_mut().unwrap().at = at.into();
    };
    post(
        910,
        "paper-kite-report-reviewer",
        "plan",
        "@robin Compare the saved export against the latest report before changing the column names. Keep the old report for a second check and record any missing rows separately.",
        "09:19:00",
    );
    post(911, "robin", "say", "re://910 I will read the report.", "09:20:00");
    post(912, "finch", "question", "@robin Should we check the totals before sending the report?", "09:21:00");
    post(913, "pebble", "answer", "@robin The morning and afternoon exports agree.", "09:22:00");
    app.unread.pop();
    app.review.formal_plans.insert(910, true);
    let review = app.entries.iter_mut().find(|e| e.about.task == Some(41)).unwrap();
    review.about.whom = Some("robin".into());
    app.reviews.push(crate::app::tsp::TaskReview { id: 41, commit: "cedar".into(), stat: "The export headers are unchanged.".into(), ..Default::default() });
    app.hub
        .write(|s| {
            s.add_task(42, "Compare the totals", "finch", None, None)?;
            s.set_task_wait(42, TaskWait::Reply(912))
        })
        .unwrap();
    let failed = app.entry("moss", Some(2), Kind::Info, "@moss's turn failed".into(), "The fixture service stopped.".into());
    app.entries[failed].at = "09:18:00".into();
    app.surface.unseen_failures.insert(2, (failed, "The fixture service stopped. Send the message again."));
}

#[test]
fn paper_kite_avatar_scenes() {
    use super::super::{Msg, Panel};
    use crate::{agents::Status, runtime::hub::Posted};

    let names = ["cedar", "finch", "moss", "pebble", "juniper", "reed", "wren", "lichen", "fern", "lark"];
    let text = [
        "The queue report is ready for review.",
        "The two saved batches use the same headers.",
        "I checked the export totals against the report.",
        "The sample includes the delayed entries.",
        "The filters match the original comparison.",
        "The notes are ready to share.",
    ];
    for (scene, marker) in [("conversation", text[5]), ("thread", "layer.inbox"), ("members", "layer.members"), ("mention", "layer.ac.sel.list")] {
        let mut app = App::offline(&names);
        let now = Instant::now();
        for agent in &mut app.agents {
            agent.status = Status::Idle;
        }
        app.agents[3].status = Status::Working;
        app.agents[3].since = Some(now);
        for (i, (name, body)) in names.into_iter().zip(text).enumerate() {
            app.posted(Posted {
                id: (i + 1) as i64,
                author: name.into(),
                kind: "say".into(),
                body: body.into(),
                mentions: Vec::new(),
                about: Default::default(),
            });
            app.entries.last_mut().unwrap().at = format!("09:{:02}:00", 10 + i);
        }
        match scene {
            "thread" => {
                app.posted(Posted {
                    id: 7,
                    author: "cedar".into(),
                    kind: "say".into(),
                    body: "@robin Can you check the totals before we share the report?".into(),
                    mentions: vec!["robin".into()],
                    about: Default::default(),
                });
                app.on_msg(Msg::Inbox);
                app.on_msg(Msg::Read(Some(app.inbox()[0].0)));
            }
            "members" => app.panel = Some((Panel::Members, 0)),
            "mention" => app.input.set("@".into()),
            _ => (),
        }
        let stream = record_paper_kite(&mut app, now, Path::new("/projects/paper-kite"));
        assert!(String::from_utf8_lossy(&stream).contains(marker), "Missing {marker} in {scene}");
        save_paper_kite(&format!("paper-kite-avatars-{scene}"), &stream);
    }
}

#[test]
fn paper_kite_member_bar_scenes() {
    use super::super::Panel;
    use crate::app::AgentEvent;
    use crate::runtime::hub::Role;
    use crate::{agents::Status, runtime::member::Job};

    let (mut app, now) = paper_kite_scene(false);
    app.tern = true;
    app.agents[2].status = Status::NotStarted;
    for (index, context) in [(1, 0), (4, 40_000), (5, 75_000), (6, 95_000)] {
        app.agents[index].context = context;
        app.agents[index].window = 100_000;
    }
    app.agent_event(6, AgentEvent::LaunchFailed("The local export checker could not start.".into()));
    app.agent_event(3, AgentEvent::ToolUse { id: "read-headers".into(), name: "Read".into(), input: json!({"file_path":"fixtures/headers.csv"}) });
    app.agent_event(3, AgentEvent::ToolResult { id: "read-headers".into(), is_error: false, text: "id,total".into() });
    app.hub.set_role("pebble", Some(Role::Writer));
    app.branches.insert("pebble".into(), (2, 1));
    let worker = &mut app.agents[3];
    worker.context = 70_000;
    worker.window = 100_000;
    worker.doing = Some("Compare the saved batches".into());
    worker.model = Some("fixture-model".into());
    worker.effort = Some("high".into());
    worker.plan = Some("2/3 · Compare the headers".into());
    worker.harness = crate::harness::Kind::Claude;
    worker.cache = Some((now, Duration::from_secs(3600)));
    worker.reported_usd = Some(12.40);
    worker.over.push((42, 0.25));
    worker.jobs.push(Job { since: now, ..Job::new("fixture".into(), "Watch the export check".into()) });
    app.hub.write(|store| {
        assert!(store.review(41, true, "Headers match.").unwrap());
        store.add_task(42, "Compare the saved batches", "robin", None, None).unwrap();
        assert!(store.claim(42, "pebble", &mut String::new()).unwrap().is_none());
        store.add_task(43, "Compare the headers", "robin", Some(42), None).unwrap();
        store.add_task(44, "Compare the retired format", "robin", Some(42), None).unwrap();
        assert!(store.drop_task(44, "robin", "Format retired.", &mut String::new()).unwrap().is_none());
        store.add_task(45, "Write the release notes", "robin", None, None).unwrap();
    });
    // juniper's plan waits for the person's approval
    let text = "1. Compare the archived headers";
    let plan = app.entry("juniper", None, crate::app::Kind::Post { to_me: true }, format!("[plan] {text}"), text.into());
    app.entries[plan].post = 900;
    app.review.formal_plans.insert(900, true);
    let root = Path::new("/projects/paper-kite");
    let (mut browser, tab, events) = paper_kite_tab(&mut app, root);
    for (scene, panel, peek, marker) in [
        ("closed", None, "", "layer.member-bar"),
        ("detail", None, "pebble", screen_role!(true, "tray.peek")),
        ("unpeek", None, "", "peek"),
        ("panel", Some((Panel::Tasks, 0)), "", "layer.board"),
        ("unpanel", None, "", "layer.board"),
        ("sheet", Some((Panel::Member(3), 0)), "", "\"layer.member\""),
        ("unsheet", None, "", "\"layer.member\""),
    ] {
        if matches!(scene, "sheet" | "unsheet") {
            tab.event(json!({"ev":"action","sf":"s1","id":"layer.member-bar","act":"tray.sheet","value":"pebble"}));
            wake_loop(&mut browser, &mut app, &events, |_, app| app.panel == panel);
        } else {
            app.panel = panel;
        }
        browser.state.member_bar_peek = (!peek.is_empty()).then(|| (peek.into(), false));
        let stream = paper_kite_frame(&mut browser, &tab, &mut app, now, marker);
        let wire = String::from_utf8_lossy(&stream);
        let (_, frame) = wire.rsplit_once("\x1b_tsp;f;").unwrap();
        let frame: Value = serde_json::from_str(frame.strip_suffix("\x1b\\").unwrap()).unwrap();
        let seq = frame["s"].as_u64().unwrap();
        tab.ack(&frame);
        wake_loop(&mut browser, &mut app, &events, |b, _| b.last_ack >= seq);
        save_paper_kite(&format!("paper-kite-member-bar-{scene}"), &stream);
    }
    app.agents[0].harness = crate::harness::Kind::OpenAi;
    app.agents[0].window = 200_000;
    app.agents[0].last_compact = true;
    // cedar's last request read 98% from the cache; wren has context and no warm cache
    (app.agents[0].last, app.agents[0].last_at) = ([100_000, 98_000, 0, 0], Some(crate::harness::now_ms()));
    app.agents[6].harness = crate::harness::Kind::Claude;
    for (scene, name) in [("waiting", "cedar"), ("failed", "wren"), ("idle", "finch")] {
        let (mut browser, tab, _) = paper_kite_tab(&mut app, root);
        browser.state.member_bar_peek = Some((name.into(), true));
        let stream = paper_kite_frame(&mut browser, &tab, &mut app, now, screen_role!(true, "tray.peek"));
        save_paper_kite(&format!("paper-kite-member-bar-{scene}"), &stream);
    }
    for i in 0..super::super::PEEK_CALLS {
        let id = format!("read-export-{i}");
        let path = format!("fixtures/{i}/{}headers.csv", "saved-export-comparison/".repeat(12));
        // MultiEdit sets the width of the card's tool column; the MCP name is longer than the column may grow.
        let name = match i {
            3 => "mcp__playwright__browser_take_screenshot_of_the_full_page",
            i if i % 2 == 1 => "MultiEdit",
            _ => "Read",
        };
        app.agent_event(3, AgentEvent::ToolUse { id: id.clone(), name: name.into(), input: json!({"file_path":path}) });
        app.agent_event(3, AgentEvent::ToolResult { id, is_error: false, text: "id,total".into() });
    }
    let (mut browser, tab, _) = paper_kite_tab(&mut app, root);
    browser.state.member_bar_peek = Some(("pebble".into(), true));
    let stream = paper_kite_frame(&mut browser, &tab, &mut app, now, screen_role!(true, "tray.tail"));
    save_paper_kite("paper-kite-member-bar-long", &stream);

    // Give Usage a chart so its card must scroll in the short titlebar window.
    let day = chrono::NaiveDate::from_ymd_opt(2026, 12, 19).unwrap();
    app.days = (0..7).rev().map(|offset| (day - chrono::Days::new(offset), offset as f64 + 1.0)).collect();
    for (scene, panel, marker) in [("usage", Panel::Spend, "layer.spend"), ("help", Panel::Keys, "layer.keys"), ("picker", Panel::Members, "layer.members")] {
        app.panel = Some((panel, 0));
        let stream = record_paper_kite(&mut app, now, root);
        assert!(String::from_utf8_lossy(&stream).contains(marker));
        save_paper_kite(&format!("paper-kite-titlebar-{scene}"), &stream);
    }
    app.panel = None;

    for name in ["tamarack", "longleaf", "cottonwood", "silver-maple", "ponderosa"] {
        app.agents.push(crate::agents::Agent::new(name, root.into(), None, None));
    }
    app.agents[11].status = Status::Asking;
    let (mut browser, tab, _) = paper_kite_tab(&mut app, root);
    let stream = paper_kite_frame(&mut browser, &tab, &mut app, now, "ponderosa");
    save_paper_kite("paper-kite-member-bar-overflow", &stream);

    record_stream_filter_scenes(root);
}

fn record_stream_filter_scenes(root: &Path) {
    use crate::app::Filter;

    const PILL: &str = "dock.line.filters.watch";
    const DRAFT: &str = "@finch Compare the saved batch.";
    let (mut app, now) = paper_kite_scene(false);
    app.tern = true;
    app.asks.clear();
    app.filter = Filter::Agent(3);
    let (mut browser, tab, events) = paper_kite_tab(&mut app, root);
    let watch = json!({"ev":"action","sf":"s1","id":"layer.member-bar","act":"tray.open","value":"pebble"});
    let exit = json!({"ev":"action","sf":"s1","id":"dock.line.filters.watch.exit","act":"click"});
    for (name, filter, draft, marker) in [
        ("member", Filter::Agent(3), "", PILL),
        ("draft", Filter::Agent(3), DRAFT, "dock.line.filters.address"),
        ("escaped-address", Filter::Agent(3), "Compare the saved batch.", "dock.line.filters.address"),
        ("escaped-draft", Filter::Agent(3), "", "dock.line.ed"),
        ("clicked-x", Filter::All, "", "dock.line.filters"),
        ("opened-member", Filter::Agent(3), "", PILL),
        ("closed-member", Filter::All, "", "dock.line.filters"),
        ("group", Filter::Group, "", PILL),
        ("escaped-group", Filter::All, "", "dock.line.filters"),
    ] {
        match name {
            "draft" => app.input.set(DRAFT.into()),
            "escaped-address" | "escaped-draft" | "escaped-group" => tab.input.send(Some(b"\x1b[27u".to_vec())).unwrap(),
            "clicked-x" => tab.event(exit.clone()),
            "opened-member" | "closed-member" => tab.event(watch.clone()),
            "group" => tab.input.send(Some(vec![6])).unwrap(),
            _ => {}
        }
        wake_loop(&mut browser, &mut app, &events, |_, app| app.filter == filter && app.input.text() == draft);
        let stream = paper_kite_frame(&mut browser, &tab, &mut app, now, marker);
        let wire = String::from_utf8_lossy(&stream);
        if matches!(name, "member" | "opened-member") {
            assert!(wire.contains(r#""watched":true"#));
        }
        let (_, frame) = wire.rsplit_once("\x1b_tsp;f;").unwrap();
        let frame: Value = serde_json::from_str(frame.strip_suffix("\x1b\\").unwrap()).unwrap();
        let seq = frame["s"].as_u64().unwrap();
        tab.ack(&frame);
        wake_loop(&mut browser, &mut app, &events, |b, _| b.last_ack >= seq);
        save_paper_kite(&format!("paper-kite-filter-{name}"), &stream);
    }
}

fn finish_background_job(app: &mut App, id: String, outcome: crate::runtime::member::JobOutcome, log: &str, jobs: Vec<(String, String)>) {
    use crate::runtime::member::JobResult;
    app.update_live_jobs(
        3,
        jobs.into_iter().map(|(id, label)| (id, label, None)),
        Some((id, JobResult::Finished { outcome, exit_code: None, log: log.into() })),
    );
}

#[test]
fn web_working_mark_changes_only_when_work_starts_or_stops() {
    use crate::agents::Status;
    use tern_sdk::reconcile::Doc;

    const MARK: &str = screen_role!(true, "working.mark");
    const ID: &str = "main.stream-activity.status.working.spin";
    fn mark(node: &Value) -> Option<&Value> {
        if node["id"] == ID { Some(node) } else { node["c"].as_array()?.iter().find_map(mark) }
    }
    let (mut app, now) = paper_kite_scene(false);
    for agent in &mut app.agents[..3] {
        (agent.status, agent.since) = (Status::Working, Some(now + Duration::from_secs(30)));
    }
    app.agents[0].status = Status::Idle;
    app.agents[3].status = Status::Asking;
    app.agents[3].since = app.agents[1].since;
    app.surface.spin = Some("local-spin".into());
    let bytes = |view: tern_sdk::View<Msg>| serde_json::to_vec(&view.regions().map(|node| node.map(tern_sdk::Node::to_json))).unwrap();
    let terminal = bytes(app.view_at(now));
    app.tern = true;
    let tern = bytes(app.view_for_tern(None, now));
    for local in [&terminal, &tern] {
        assert!(String::from_utf8_lossy(local).contains(r#""blob":"local-spin""#));
        assert!(!String::from_utf8_lossy(local).contains(MARK));
    }

    let web = app.view_for_web(None, now, &[]);
    super::super::web_registry::check(&web, Some(true));
    let doc = Doc::from_view(web).unwrap();
    let (mut browser, tab, events) = paper_kite_tab(&mut app, Path::new(PROJECT));
    let first = paper_kite_frame(&mut browser, &tab, &mut app, now, MARK);
    let wire = String::from_utf8_lossy(&first);
    let (_, frame) = wire.rsplit_once("\x1b_tsp;f;").unwrap();
    let frame: Value = serde_json::from_str(frame.strip_suffix("\x1b\\").unwrap()).unwrap();
    let spin = frame["ops"].as_array().unwrap().iter().filter_map(|op| op.get(4)).find_map(mark).unwrap();
    assert_eq!(spin["k"], "col");
    assert_eq!(spin["p"], json!({"role":MARK,"key":"spin","quiet":false}));
    assert!(!frame.to_string().contains("collab.spin"));
    // The only SVG packet at startup is the logo, not the old pixel spinner.
    assert_eq!(wire.matches("\x1b_tsp;b;mime=image/svg+xml;").count(), 1);
    tab.ack(&frame);
    let seq = frame["s"].as_u64().unwrap();
    wake_loop(&mut browser, &mut app, &events, |b, _| b.last_ack >= seq);
    assert_eq!(bytes(app.view_for_tern(None, now)), tern);
    app.tern = false;
    assert_eq!(bytes(app.view_at(now)), terminal);

    app.agents[0].status = Status::Working;
    let next = Doc::from_view(app.view_for_web(None, now, &[])).unwrap();
    let ops = serde_json::to_string(&doc.ops(&next, "s1")).unwrap();
    assert!(ops.contains("3 working"));
    assert!(!ops.contains(ID), "the mark is unchanged: {ops}");

    for agent in &mut app.agents[..3] {
        agent.status = Status::Idle;
    }
    let waiting = paper_kite_frame(&mut browser, &tab, &mut app, now, "@pebble waits for you");
    assert!(String::from_utf8_lossy(&waiting).contains(&format!(r#"["set","{ID}",{{"quiet":true}}]"#)));
    save_paper_kite("paper-kite-working-mark", &[first, waiting].concat());
}

#[test]
fn web_stream_activity_acknowledges_failures_without_changing_tern() {
    use crate::app::AgentEvent;
    use crate::{agents::Status, runtime::member::JobOutcome};

    let (mut app, now) = paper_kite_scene(false);
    app.agents[3].harness = crate::harness::Kind::Claude;
    for a in &mut app.agents {
        a.since = a.since.map(|_| now + Duration::from_secs(30));
    }
    app.agent_event(3, AgentEvent::Jobs(vec![("audit".into(), "Audit the headers".into()), ("watch".into(), "Watch CI".into())]));
    finish_background_job(&mut app, "audit".into(), JobOutcome::Failed, "Audit failed: missing header", vec![("watch".into(), "Watch CI".into())]);
    app.agents[3].jobs[0].since = now + Duration::from_secs(30);
    app.peek = Some("pebble/watch".into());
    let regions = |view: tern_sdk::View<Msg>| view.regions().iter().map(|node| node.map(tern_sdk::Node::to_json)).collect::<Vec<_>>();
    let tern_before = serde_json::to_vec(&regions(app.view_for_tern(None, now))).unwrap();
    assert!(String::from_utf8_lossy(&tern_before).contains("omp.tray.peek.head"), "the Tern frame contains the open job detail");
    let view = regions(app.view_for_web(None, now, &[]));
    let last = |regions: &[Option<Value>]| regions[0].as_ref().unwrap()["c"].as_array().unwrap().last().unwrap().clone();
    let footer = last(&view);
    assert_eq!(footer["p"]["role"], screen_role!(true, "stream.activity"));
    assert_eq!(footer["c"][1]["p"]["states"], "rf");
    assert!(!footer.to_string().contains("Audit the headers"), "closed frames omit job rows");
    let dock = view[1].as_ref().unwrap().to_string();
    assert!([screen_role!(true, "working"), screen_role!(true, "hud.jobs"), screen_role!(true, "tray")].iter().all(|role| !dock.contains(role)), "{dock}");

    // A new browser state has not acknowledged the failure. Only showing the row does.
    app.surface.screen = super::super::ScreenState::default();
    assert_eq!(last(&regions(app.view_for_web(None, now, &[])))["c"][1]["p"]["states"], "rf");
    app.set_background_open(true);
    let view = app.view_for_web(None, now, &[]);
    app.note_background_rows(&view);
    let footer = last(&regions(view));
    assert!(app.completed_jobs.is_empty());
    assert!(footer.to_string().contains("Audit the headers"));
    app.surface.background.peek = Some("pebble/audit".into());
    let footer = last(&regions(app.view_for_web(None, now, &[])));
    assert!(footer.to_string().contains("Audit failed: missing header"));
    assert_eq!(serde_json::to_vec(&regions(app.view_for_tern(None, now))).unwrap(), tern_before, "Web-local card state does not change any Tern region bytes");

    app.set_background_open(false);
    assert_eq!(last(&regions(app.view_for_web(None, now, &[])))["c"][1]["p"]["states"], "r");
    app.agent_event(3, AgentEvent::Jobs(Vec::new()));
    app.agents.iter_mut().for_each(|a| (a.status, a.since) = (Status::Idle, None));
    assert_ne!(last(&regions(app.view_for_web(None, now, &[])))["p"]["role"], screen_role!(true, "stream.activity"));
}

#[test]
fn web_background_detail_sends_only_selected_data_and_does_not_resend_the_log_with_age() {
    use crate::app::{AgentEvent, job_output::Readout};
    use crate::runtime::member::{JobResult, JobSource, NativeJob};
    use tern_sdk::reconcile::Doc;

    let (mut app, now) = paper_kite_scene(false);
    app.agents[3].harness = crate::harness::Kind::Claude;
    let job = || NativeJob {
        id: "check".into(),
        label: "Run export checks".into(),
        source: JobSource { command: "Run export checks\nwith distinct fixture arguments".into(), path: "/logs/check.log".into(), session: 0, lock: None },
    };
    app.agent_event(3, AgentEvent::NativeJobs(vec![job()]));
    app.agents[3].jobs[0].since = now;
    let key = "pebble/check";
    app.job_readouts.insert(key.into(), None);
    app.handle(Ev::JobOutput(key.into(), now, Some(Readout::Tail(vec!["\x1b[32mtime-only fixture output\x1b[0m".into()]))));
    let serialized = |app: &App| app.web_background_jobs().unwrap().to_json().to_string();
    let closed = serialized(&app);
    app.set_background_open(true);
    let list = serialized(&app);
    for forbidden in ["/logs/check.log", "time-only fixture output", "distinct fixture arguments"] {
        assert!(!closed.contains(forbidden) && !list.contains(forbidden), "{forbidden}");
    }
    app.surface.background.peek = Some(key.into());
    let node = app.web_background_jobs().unwrap().to_json();
    let detail = &node["c"][0];
    assert_eq!(detail["k"], "background-detail");
    assert_eq!(detail["p"]["status"], "running");
    assert_eq!(detail["p"]["command"], "Run export checks\nwith distinct fixture arguments");
    assert_eq!(detail["p"]["path"], "/logs/check.log");
    assert_eq!(detail["p"]["log"], "time-only fixture output");
    let doc = |app: &App| Doc::from_json(&json!({"main": app.web_background_jobs().unwrap().to_json()})).unwrap();
    let before = doc(&app);
    app.agents[3].jobs[0].since = now - Duration::from_secs(2);
    let ops = serde_json::to_string(&before.ops(&doc(&app), "s1")).unwrap();
    assert!(ops.contains("age") && !ops.contains("log") && !ops.contains("fixture output"), "{ops}");

    app.agent_event(3, AgentEvent::Jobs(vec![("check".into(), "Run export checks".into()), ("keep".into(), "Watch CI".into())]));
    finish_background_job(&mut app, "check".into(), crate::runtime::member::JobOutcome::Passed, "Checks complete", vec![("keep".into(), "Watch CI".into())]);
    let node = app.web_background_jobs().unwrap().to_json();
    assert_eq!(node["c"][0]["p"]["status"], "done");
    assert!(node["c"][0]["p"]["exitCode"].is_null());
    assert!(!node.to_string().contains("background.stop"));
    app.agent_event(3, AgentEvent::NativeJobs(vec![job()]));
    app.agent_event(3, AgentEvent::JobFinished { id: "check".into(), result: JobResult::Stopped, jobs: Vec::new() });
    assert_eq!(app.web_background_jobs().unwrap().to_json()["p"]["states"], "p", "the open card keeps the previous pass, not a new failure");
    app.set_background_open(false);
    assert!(app.expire_completed_jobs(Instant::now(), false).0);
    assert!(app.web_background_jobs().is_none(), "stopped jobs do not show as failures");
}

#[test]
fn web_background_clears_thirty_expired_passes_while_one_job_runs() {
    use crate::app::{AgentEvent, job_output::COMPLETED_JOB_LINGER};
    use crate::runtime::member::JobOutcome::Passed;

    let (mut app, _) = paper_kite_scene(false);
    app.agents[3].harness = crate::harness::Kind::Claude;
    let live = vec![("live".into(), "Watch CI".into())];
    for i in 0..30 {
        let id = format!("audit{i}");
        let mut jobs = live.clone();
        jobs.push((id.clone(), "Audit report".into()));
        app.agent_event(3, AgentEvent::Jobs(jobs));
        finish_background_job(&mut app, id, Passed, "Audit complete", live.clone());
    }
    let card = app.web_background_jobs().unwrap().to_json();
    let states = card["p"]["states"].as_str().unwrap();
    assert_eq!(states, "p".repeat(30) + "r");
    app.set_background_open(true);
    let card = app.web_background_jobs().unwrap().to_json();
    let rows = card["c"].as_array().unwrap();
    assert_eq!(rows.len(), 11);
    assert_eq!(rows.last().unwrap()["p"]["text"], "+21 more");
    app.set_background_open(false);
    assert_eq!(app.expire_completed_jobs(Instant::now() + COMPLETED_JOB_LINGER, false), (true, None));
    let card = app.web_background_jobs().unwrap().to_json();
    assert_eq!(card["p"]["states"], "r");
}

#[test]
fn background_rows_keep_running_jobs_first_and_acknowledge_only_shown_failures() {
    use crate::app::AgentEvent;
    use crate::runtime::member::JobOutcome::{Failed, Passed};

    let (mut app, now) = paper_kite_scene(false);
    app.agents[3].harness = crate::harness::Kind::Claude;
    let mut jobs = vec![("live".into(), "Watch CI".into())];
    jobs.extend((0..21).rev().map(|i| (format!("job{i:02}"), format!("Audit {i:02}"))));
    app.agent_event(3, AgentEvent::Jobs(jobs.clone()));
    while jobs.len() > 1 {
        let (id, _) = jobs.pop().unwrap();
        let outcome = if jobs.len() > 11 { Passed } else { Failed };
        finish_background_job(&mut app, id, outcome, "Audit report", jobs.clone());
    }
    let view_rows = |app: &App| app.web_background_jobs().unwrap().to_json();
    app.set_background_open(true);
    let node = view_rows(&app);
    let rows = node["c"].as_array().unwrap();
    assert_eq!(rows[0]["p"]["key"], "pebble/live");
    assert_eq!(rows.iter().filter(|row| row["p"]["status"] == "failed").count(), 9);
    assert_eq!(rows.last().unwrap()["p"]["text"], "+12 more");
    let view = app.view_for_web(None, now, &[]);
    app.note_background_rows(&view);
    app.set_background_open(false);
    assert_eq!(app.completed_jobs.values().filter(|job| job.0 == Failed).count(), 2);
    assert_eq!(app.completed_jobs.values().filter(|job| job.0 == Passed).count(), 10);
    app.set_background_open(true);
    let node = view_rows(&app);
    let rows = node["c"].as_array().unwrap();
    assert_eq!(rows[0]["p"]["key"], "pebble/live", "passed rows do not crowd out the active job");
    assert_eq!(rows.iter().filter(|row| row["p"]["status"] == "failed").count(), 2, "the overflow failures can now be opened");
}

/// The page says `Worked` on the last work block while these cards rest.
#[test]
fn a_rename_in_an_idle_group_ends_the_chat_with_its_notice_and_a_resting_card() {
    use crate::{agents::Status, platform::paths::Paths};

    let dir = tempfile::tempdir().unwrap();
    let (mut app, now) = paper_kite_scene(false);
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    app.paths.make_data().unwrap();
    app.asks.clear();
    for agent in &mut app.agents {
        agent.status = Status::Idle;
    }
    let (posts, received) = mpsc::channel();
    app.hub.set_listener(posts);
    for (n, (old, new)) in [("pebble", "jasper"), ("jasper", "robinia")].into_iter().enumerate() {
        app.submit(&format!("/rename @{old} {new}"));
        for post in received.try_iter() {
            app.posted(post);
        }
        let stream = record_paper_kite(&mut app, now, Path::new("/projects/paper-kite"));
        save_paper_kite(&format!("paper-kite-rename-{}", n + 1), &stream);
        let view = app.view_for_web(None, now, &[]);
        let main = view.regions()[0].unwrap().to_json();
        let [.., reply, notice] = main["c"].as_array().unwrap().as_slice() else { panic!("{main}") };
        // The reply above closes the block of the rename before it.
        assert_eq!(reply["k"], "text");
        assert_eq!((&notice["k"], &notice["p"]["status"]), (&json!("tool"), &json!("done")));
        assert!(notice["p"]["title"].as_str().unwrap().contains(&format!("is now @{new}")), "{notice}");
        let bar = view.regions()[2].unwrap().child_nodes().iter().find(|node| node.props().get("role") == Some(&json!("collab.member-bar"))).unwrap();
        for card in bar.child_nodes().iter().filter(|node| node.props().get("item") == Some(&json!("agent"))) {
            let props = card.props();
            assert_eq!(props["status"], if props["ref"] == new { "queued" } else { "done" }, "{props:?}");
        }
    }
}

#[test]
fn a_renamed_members_background_failure_keeps_its_owner_and_detail() {
    use crate::app::AgentEvent;
    use crate::runtime::member::JobOutcome::Failed;

    let (mut app, now) = paper_kite_scene(false);
    app.agents[3].harness = crate::harness::Kind::Claude;
    app.agent_event(3, AgentEvent::Jobs(vec![("audit".into(), "Audit the headers".into())]));
    finish_background_job(&mut app, "audit".into(), Failed, "Missing header", Vec::new());
    app.agents[3].name = "jasper".into();
    app.set_background_open(true);
    let node = app.web_background_jobs().unwrap().to_json();
    assert_eq!(node["c"][0]["p"]["title"], "Audit the headers · @jasper · failed");
    let view = app.view_for_web(None, now, &[]);
    app.note_background_rows(&view);
    app.surface.background.peek = Some("pebble/audit".into());
    let detail = app.web_background_jobs().unwrap().to_json().to_string();
    assert!(detail.contains("@jasper · audit") && detail.contains("Missing header"), "{detail}");
}

#[test]
fn background_rows_name_the_member_of_each_shell_and_subagent() {
    use crate::app::{AgentEvent, job_output::Readout};
    use crate::runtime::member::JobOutcome::{Failed, Passed};

    let (mut app, now) = paper_kite_scene(false);
    app.asks.clear();
    app.agents[3].name = "strawberry".into();
    for i in [2, 3] {
        app.agents[i].harness = crate::harness::Kind::Claude;
    }
    app.agent_event(2, AgentEvent::Jobs(vec![("suite".into(), "cargo nextest run --workspace --no-fail-fast --locked".into())]));
    let progress = crate::nextest::Progress { done: 12, total: 40, failed: 2 };
    app.job_readouts.insert("moss/suite".into(), Some(Readout::Tests(progress, Vec::new())));
    let input = json!({"description": "Compare the export headers", "subagent_type": "Explore", "prompt": "Compare them", "run_in_background": true});
    app.agent_event(2, AgentEvent::ToolUse { id: "compare".into(), name: "Agent".into(), input });
    let launched = "Async agent launched successfully.\nagentId: a1\nThe agent is working in the background.".into();
    app.agent_event(2, AgentEvent::ToolResult { id: "compare".into(), is_error: false, text: launched });
    for (id, what, outcome) in [("audit", "Audit the headers", Failed), ("paths", "Check export paths", Passed)] {
        app.agent_event(3, AgentEvent::Jobs(vec![(id.into(), what.into())]));
        finish_background_job(&mut app, id.into(), outcome, "Checks complete", Vec::new());
    }

    app.set_background_open(true);
    let node = app.web_background_jobs().unwrap().to_json();
    let rows: Vec<_> = node["c"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let parts = row["c"].as_array().unwrap();
            assert_eq!((&parts[0]["k"], &parts[1]["p"]["role"]), (&json!("avatar"), &json!("collab.view.background.owner")));
            [&row["p"]["key"], &parts[1]["p"]["text"], &row["p"]["title"]].map(|text| text.as_str().unwrap())
        })
        .collect();
    assert_eq!(
        rows,
        [
            ["moss/compare", "moss", "Compare the export headers · @moss · running"],
            ["moss/suite", "moss", "cargo nextest run --workspace --no-fail-fast --locked · @moss · running"],
            ["strawberry/audit", "strawberry", "Audit the headers · @strawberry · failed"],
            ["strawberry/paths", "strawberry", "Check export paths · @strawberry · passed"],
        ]
    );

    // The browser check cuts the second name by its count: its eleven letters are narrower than ten usual ones.
    for (file, name) in [("paper-kite-job-rows", "moss"), ("paper-kite-job-rows-narrow", "illiilliill")] {
        app.agents[2].name = name.into();
        let (mut browser, tab, _) = paper_kite_tab(&mut app, Path::new("/projects/paper-kite"));
        browser.state.background.open = true;
        let frame = paper_kite_frame(&mut browser, &tab, &mut app, now, "background.owner");
        save_paper_kite(file, &frame);
    }
}

#[test]
fn background_expiry_waits_for_the_open_browser_popup() {
    use crate::app::{AgentEvent, job_output::COMPLETED_JOB_LINGER};
    use crate::runtime::member::JobOutcome::{Failed, Passed};

    for disconnect in [false, true] {
        let (mut app, _) = paper_kite_scene(false);
        app.agents[3].harness = crate::harness::Kind::Claude;
        let fail = |app: &mut App, id: &str| {
            app.agent_event(3, AgentEvent::Jobs(vec![(id.into(), format!("Audit {id}"))]));
            finish_background_job(app, id.into(), Failed, "Missing header", Vec::new());
        };
        fail(&mut app, "selected");
        let (mut browser, tab, events) = paper_kite_tab(&mut app, Path::new("/projects/paper-kite"));
        let open = |value| json!({"ev":"action","sf":"s1","id":"main.stream-activity.background","act":"background.open","value":value});
        assert!(browser.draw(&mut app, true, Instant::now()));
        let frame = tab.frame_with("main.stream-activity.background");
        tab.ack(&frame);
        tab.event(open(true));
        wake_loop(&mut browser, &mut app, &events, |b, _| b.background_open() && b.wants_ticks());
        assert!(browser.draw(&mut app, true, Instant::now()));
        let frame = tab.frame_with("Audit selected");
        tab.ack(&frame);
        assert!(app.completed_jobs.is_empty(), "the rendered row is held by the popup");
        tab.event(json!({"ev":"action","sf":"s1","id":"main.stream-activity.background.pebble/selected","act":"click"}));
        wake_loop(&mut browser, &mut app, &events, |b, _| b.state.background.peek.is_some());

        fail(&mut app, "unseen");
        let watch = vec![("watch".into(), "Watch CI".into())];
        let mut jobs = watch.clone();
        jobs.push(("pass".into(), "Audit passed".into()));
        app.agent_event(3, AgentEvent::Jobs(jobs));
        finish_background_job(&mut app, "pass".into(), Passed, "Checks complete", watch);
        let due = Instant::now() + COMPLETED_JOB_LINGER;
        assert_eq!(app.expire_completed_jobs(due, browser.background_open()), (false, None));
        finish_background_job(&mut app, "watch".into(), Passed, "CI complete", Vec::new());
        let due = Instant::now() + COMPLETED_JOB_LINGER;
        assert_eq!(app.expire_completed_jobs(due, browser.background_open()), (false, None));
        std::mem::swap(&mut app.surface.screen, &mut browser.state);
        let detail = app.web_background_jobs().unwrap().to_json().to_string();
        assert!(detail.contains("Missing header"), "the selected detail stays available");
        app.surface.background.peek = None;
        let card = app.web_background_jobs().unwrap().to_json();
        assert_eq!(card["p"]["states"], "ppff");
        let rows = card.to_string();
        assert!(rows.contains("Audit passed"), "the earlier pass stays after the last job ends");
        assert!(rows.contains("Watch CI"), "the final pass stays too");
        std::mem::swap(&mut app.surface.screen, &mut browser.state);

        if disconnect {
            tab.input.send(Some(Vec::new())).unwrap(); // EOF
            wake_loop(&mut browser, &mut app, &events, |b, _| b.worker.is_none());
        } else {
            tab.event(open(false));
            wake_loop(&mut browser, &mut app, &events, |b, _| !b.background_open());
        }
        assert_eq!(app.expire_completed_jobs(due, browser.background_open()), (true, None));
        std::mem::swap(&mut app.surface.screen, &mut browser.state);
        assert!(app.web_background_jobs().is_none(), "closing or disconnecting releases the completed rows");
    }
}

#[test]
fn paper_kite_stream_activity_scenes() {
    use crate::app::{
        AgentEvent, Kind,
        job_output::{COMPLETED_JOB_LINGER, Readout},
    };
    use crate::{agents::Status, runtime::member::JobOutcome};

    let (mut app, now) = paper_kite_scene(false);
    app.asks.clear();
    app.agents[0].status = Status::Idle;
    app.agents[3].harness = crate::harness::Kind::Claude;
    for i in 0..12 {
        let who = if i % 2 == 0 { "finch" } else { "pebble" };
        app.entry(who, None, Kind::Text, format!("Compare saved batch {} with the exported list of headers.", i + 1), String::new());
    }
    // The footer sits under a `Worked for` receipt, as in a real stream.
    app.entry(
        "pebble",
        Some(3),
        Kind::Tool(crate::app::ToolState::Ok),
        "Read exports/headers.csv".into(),
        json!({"file_path":"exports/headers.csv"}).to_string(),
    );
    (app.agents[3].status, app.agents[3].since) = (Status::Idle, None);
    let root = Path::new("/projects/paper-kite");
    let (mut browser, tab, events) = paper_kite_tab(&mut app, root);
    for scene in ["rest", "working", "live", "panel", "jobs", "open", "detail", "closed", "idle"] {
        let mut marker = "main.stream-activity";
        app.panel = None;
        match scene {
            "rest" => marker = "dock.line",
            "panel" => {
                app.panel = Some((super::super::Panel::Inbox, 0));
                marker = "layer.inbox";
            }
            "working" => {
                (app.agents[3].status, app.agents[3].since) = (Status::Working, Some(now - Duration::from_secs(16)));
                app.hub.check_start(41, "fixture");
                app.hub.check_progress(41, "fixture", Some(crate::nextest::Progress { done: 23, total: 30, failed: 2 }));
            }
            "live" => app.agent_event(3, AgentEvent::Jobs(vec![("watch".into(), "Watch the export checks".into())])),
            "jobs" => {
                let running = vec![("watch".into(), "Watch the export checks".into()), ("build".into(), "Build the report".into())];
                for (id, name, result) in [
                    ("paths", "Check export paths", JobOutcome::Passed),
                    ("rows", "Count exported rows", JobOutcome::Passed),
                    ("audit", "Audit the headers", JobOutcome::Failed),
                ] {
                    let mut jobs = running.clone();
                    jobs.push((id.into(), name.into()));
                    app.agent_event(3, AgentEvent::Jobs(jobs));
                    if id == "audit" {
                        for (key, failed) in [("pebble/watch", 0), ("pebble/audit", 2)] {
                            let progress = crate::nextest::Progress { done: 12, total: 40, failed };
                            app.job_readouts.insert(key.into(), Some(Readout::Tests(progress, vec!["Checking headers…".into()])));
                        }
                    }
                    let log = if result == JobOutcome::Failed { "Audit failed: missing header" } else { "Checks complete" };
                    finish_background_job(&mut app, id.into(), result, log, running.clone());
                }
            }
            "open" | "closed" => {
                let open = scene == "open";
                tab.event(json!({"ev":"action","sf":"s1","id":"main.stream-activity.background","act":"background.open","value":open}));
                wake_loop(&mut browser, &mut app, &events, |b, _| b.state.background.open == open);
            }
            "detail" => {
                tab.event(json!({"ev":"action","sf":"s1","id":"main.stream-activity.background.pebble/audit","act":"click"}));
                wake_loop(&mut browser, &mut app, &events, |b, _| b.state.background.peek.is_some());
                marker = "Audit failed: missing header";
            }
            "idle" => {
                app.agent_event(3, AgentEvent::Jobs(Vec::new()));
                app.expire_completed_jobs(Instant::now(), browser.background_open());
                (app.agents[3].status, app.agents[3].since) = (Status::Idle, None);
                app.hub.check_end(41, "fixture");
            }
            _ => {}
        }
        let stream = paper_kite_frame(&mut browser, &tab, &mut app, now, marker);
        if scene == "idle" {
            assert!(!browser.state.background.open, "the last job can disappear without a close action");
        }
        let wire = String::from_utf8_lossy(&stream);
        let (_, frame) = wire.rsplit_once("\x1b_tsp;f;").unwrap();
        let frame: Value = serde_json::from_str(frame.strip_suffix("\x1b\\").unwrap()).unwrap();
        let seq = frame["s"].as_u64().unwrap();
        tab.ack(&frame);
        wake_loop(&mut browser, &mut app, &events, |b, _| b.last_ack >= seq);
        save_paper_kite(&format!("paper-kite-stream-{scene}"), &stream);
    }

    let (mut app, _) = paper_kite_scene(false);
    app.asks.clear();
    app.agents.iter_mut().for_each(|member| (member.status, member.since) = (Status::Idle, None));
    app.agents[3].harness = crate::harness::Kind::Claude;
    let (mut browser, tab, events) = paper_kite_tab(&mut app, root);
    app.agent_event(3, AgentEvent::Jobs(vec![("expiry".into(), "Check export expiry".into())]));
    finish_background_job(&mut app, "expiry".into(), JobOutcome::Failed, "Missing export header", Vec::new());
    let job = &app.completed_jobs["pebble/expiry"];
    let due = job.1.since + job.2 + COMPLETED_JOB_LINGER;
    let before = due - Duration::from_secs(1);
    assert_eq!(app.expire_completed_jobs(before, browser.background_open()), (false, Some(due)));
    let wire = paper_kite_frame(&mut browser, &tab, &mut app, before, "main.stream-activity.background");
    let (_, frame) = std::str::from_utf8(&wire).unwrap().rsplit_once("\x1b_tsp;f;").unwrap();
    let frame: Value = serde_json::from_str(frame.strip_suffix("\x1b\\").unwrap()).unwrap();
    let seq = frame["s"].as_u64().unwrap();
    tab.ack(&frame);
    wake_loop(&mut browser, &mut app, &events, |b, _| b.last_ack >= seq);
    save_paper_kite("paper-kite-stream-before-expiry", &wire);

    assert_eq!(app.expire_completed_jobs(due, browser.background_open()), (true, None));
    let wire = paper_kite_frame(&mut browser, &tab, &mut app, due, "main.stream-activity");
    save_paper_kite("paper-kite-stream-after-expiry", &wire);
}

#[test]
fn paper_kite_background_detail_scenes() {
    use crate::app::{AgentEvent, Kind, ci, job_output::Readout};
    use crate::runtime::member::{JobOutcome, JobResult, JobSource, NativeJob};

    for scene in ["running", "failed", "passed", "ci"] {
        let (mut app, now) = paper_kite_scene(false);
        app.asks.clear();
        app.agents[3].harness = crate::harness::Kind::Claude;
        app.entry("robin", None, Kind::Mine, "Check the exported headers.".into(), String::new());
        let job = |id: &str, command: &str| NativeJob {
            id: id.into(),
            label: "Check the export".into(),
            source: JobSource { command: command.into(), path: format!("/logs/{id}.log").into(), session: 0, lock: None },
        };
        let command = "cargo nextest run --workspace --no-fail-fast --locked --all-targets --test integration --features report,export,verify,fixture";
        app.agent_event(3, AgentEvent::NativeJobs(vec![job("check", command), job("keep", "Watch another check")]));
        let key = "pebble/check";
        let begun = now - Duration::from_secs(78);
        app.agents[3].jobs[0].since = begun;
        let lines: Vec<_> = (1..=100).map(|n| format!("Step {n}: checked the headers and compared the exported report")).collect();
        match scene {
            "failed" | "passed" => {
                let (outcome, code) = if scene == "failed" { (JobOutcome::Failed, 3) } else { (JobOutcome::Passed, 0) };
                app.agent_event(
                    3,
                    AgentEvent::JobFinished {
                        id: "check".into(),
                        result: JobResult::Finished { outcome, exit_code: Some(code), log: lines.join("\n") },
                        jobs: vec![job("keep", "Watch another check")],
                    },
                );
            }
            _ => {
                let readout = if scene == "ci" {
                    Readout::Ci(
                        (1..=40)
                            .map(|n| ci::Job {
                                name: format!("Build job {n}"),
                                state: ci::State::Pass,
                                took: "21s".into(),
                                link: String::new(),
                                why: String::new(),
                            })
                            .collect(),
                    )
                } else {
                    Readout::Tail(lines)
                };
                app.job_readouts.insert(key.into(), None);
                app.handle(Ev::JobOutput(key.into(), begun, Some(readout)));
            }
        }
        let (mut browser, tab, _) = paper_kite_tab(&mut app, Path::new("/projects/paper-kite"));
        browser.state.background.open = true;
        browser.state.background.peek = Some(key.into());
        let frame = paper_kite_frame(&mut browser, &tab, &mut app, now, "background-detail");
        save_paper_kite(&format!("paper-kite-job-{scene}"), &frame);
    }
}

fn paper_kite_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("COLLAB_WEB_TODAY_DIR").map(|dir| {
        let dir = Path::new(&dir).canonicalize().unwrap();
        let temp = std::env::temp_dir().canonicalize().unwrap();
        assert!(dir.starts_with(&temp) && dir != temp);
        dir
    })
}

#[test]
fn live_compaction_scenes() {
    use crate::app::{Filter, Kind};
    use crate::{agents::Status, runtime::member::AgentEvent};

    fn find<'a>(node: &'a Value, id: &str) -> Option<&'a Value> {
        if node["id"] == id {
            return Some(node);
        }
        node["c"].as_array()?.iter().find_map(|child| find(child, id))
    }

    let mut app = App::offline(&["alice", "bob"]);
    app.head = "main".into();
    let now = Instant::now();
    for agent in &mut app.agents {
        (agent.status, agent.since) = (Status::Working, Some(now - Duration::from_secs(75)));
    }
    app.entry("robin", None, Kind::Mine, "Check the saved export".into(), String::new());
    app.agent_event(1, AgentEvent::ToolUse { id: "bob-check".into(), name: "Bash".into(), input: json!({"command":"ls fixtures"}) });
    app.agent_event(1, AgentEvent::ToolResult { id: "bob-check".into(), is_error: false, text: "report.csv".into() });
    app.agent_event(0, AgentEvent::ToolUse { id: "alice-check".into(), name: "Bash".into(), input: json!({"command":"wc -l fixtures/report.csv"}) });

    let capture = |app: &mut App, phase: &str, compacting: bool| {
        for (filter, name) in [(Filter::All, "all"), (Filter::Group, "group"), (Filter::Agent(0), "member")] {
            app.filter = filter;
            let stream = record_paper_kite(app, Instant::now(), Path::new(PROJECT));
            let (_, frame) = std::str::from_utf8(&stream).unwrap().rsplit_once("\x1b_tsp;f;").unwrap();
            let frame: Value = serde_json::from_str(frame.strip_suffix("\x1b\\").unwrap()).unwrap();
            let cards = |id| frame["ops"].as_array().unwrap().iter().filter(|op| op[0] == "add").find_map(|op| find(&op[4], id)).unwrap();
            let alice = cards("layer.member-bar.alice");
            assert_eq!(alice["p"].get("compacting"), compacting.then_some(&Value::Bool(true)));
            assert!(cards("layer.member-bar.bob")["p"].get("compacting").is_none());
            let age = find(alice, "layer.member-bar.alice.head.time").unwrap()["p"]["age"].as_u64().unwrap();
            assert!(if compacting { (11_000..75_000).contains(&age) } else { age >= 75_000 }, "{age}");
            save_paper_kite(&format!("compact-{name}-{phase}"), &stream);
        }
    };
    app.agent_event(0, AgentEvent::Compacting(true));
    app.agents[0].doing_since = Some(now - Duration::from_secs(11));
    capture(&mut app, "mid", true);

    app.agent_event(0, AgentEvent::ToolResult { id: "alice-check".into(), is_error: false, text: "26".into() });
    app.agent_event(0, AgentEvent::Resending(true));
    capture(&mut app, "after-step", true);
    let tern = app.view_for_tern(None, now);
    assert!(!tern.regions().into_iter().flatten().any(|node| node.to_json().to_string().contains(r#""compacting":true"#)));

    app.agent_event(0, AgentEvent::Compacting(false));
    app.agent_event(0, AgentEvent::ToolUse { id: "alice-next".into(), name: "Bash".into(), input: json!({"command":"head -n 1 fixtures/report.csv"}) });
    capture(&mut app, "resume", false);
}

fn save_paper_kite(name: &str, stream: &[u8]) {
    fn check_role(name: &str, props: &Value) {
        if let Some(role) = props["role"].as_str() {
            assert!(!role.starts_with(env!("COLLAB_TERN_ROLE_PREFIX")), "{name} sends the Tern role {role}");
        }
    }

    fn check_node(name: &str, node: &Value) {
        check_role(name, &node["p"]);
        if let Some(children) = node["c"].as_array() {
            for child in children {
                check_node(name, child);
            }
        }
    }

    let wire = String::from_utf8_lossy(stream);
    for packet in wire.split("\x1b_tsp;").skip(1) {
        let (verb, payload) = packet.split_once(';').unwrap();
        if !matches!(verb, "f" | "o") {
            continue;
        }
        let body: Value = serde_json::from_str(payload.split_once("\x1b\\").unwrap().0).unwrap();
        if verb == "o" {
            check_role(name, &body);
        }
        if let Some(ops) = body["ops"].as_array() {
            for op in ops {
                match op[0].as_str() {
                    Some("add") => check_node(name, &op[4]),
                    Some("set") => check_role(name, &op[2]),
                    _ => {}
                }
            }
        }
    }
    if let Some(dir) = paper_kite_dir() {
        std::fs::write(dir.join(format!("{name}.tsp")), stream).unwrap();
    }
}

fn paper_kite_scene(stress: bool) -> (App, Instant) {
    use crate::app::{AgentEvent, Filter};
    use crate::store::About;
    use crate::{agents::Status, runtime::hub::SYSTEM};

    // One short moment from the Paper Kite day. Keep the long Tern playback separate.
    let mut app = App::offline(&["cedar", "finch", "moss", "pebble", "juniper", "reed", "wren"]);
    app.head = "main".into();
    for agent in &mut app.agents {
        // Deliver the posts without trying to start a member in the fixture.
        agent.status = Status::Working;
    }
    let (posts, received) = mpsc::channel();
    app.hub.set_listener(posts);
    app.hub.post("robin", "say", "Keep the queue comparison separate from deployment.").unwrap();
    app.hub.post("cedar", "say", "I’ll compare the saved report against the export headers.").unwrap();
    app.hub.write(|store| {
        store.add_task(41, "Keep the export headers stable", "robin", None, None).unwrap();
        assert!(store.claim(41, "cedar", &mut String::new()).unwrap().is_none());
        assert!(store.done(41, "cedar", Some("The export columns are unchanged."), Some("finch"), &mut String::new()).unwrap().is_none());
    });
    app.hub
        .post_about(SYSTEM, "done", "@cedar finished task 41: The export columns are unchanged.", &About::of("cedar", Some(41), Some("done.review")))
        .unwrap();
    app.hub.post("finch", "say", "The saved report is byte-for-byte unchanged.").unwrap();
    app.hub.post("pebble", "say", "I’ll compare the two saved batches offline.").unwrap();

    let posts: Vec<_> = received.try_iter().collect();
    assert_eq!(posts.len(), 5);
    for (post, at) in posts.into_iter().zip(["09:05", "09:05", "09:08", "09:13", "09:14"]) {
        app.posted(post);
        app.entries.last_mut().unwrap().at = format!("{at}:00");
    }
    for agent in &mut app.agents {
        agent.queue.clear();
        agent.status = Status::Idle;
    }
    // The person has read the posts so far.
    app.unread.clear();
    let now = Instant::now();
    app.agents[3].status = Status::Working;
    app.agents[3].since = Some(now - Duration::from_secs(16));
    if stress {
        // Pause delivery before opening the poll and receiving one directed post.
        app.paused = true;
        app.hub.set_roster(app.agents.iter().map(|agent| agent.name.clone()).collect());
        app.hub
            .open_poll("finch", "Which saved batch should we compare first?", &["Morning export", "Afternoon export"], i64::MAX, &mut String::new())
            .unwrap()
            .unwrap();
        app.posted(received.try_recv().unwrap());
        app.entries.last_mut().unwrap().at = "09:15:00".into();
        // The person has read the broadcast but has not voted yet.
        app.unread.clear();
        app.hub.post("cedar", "say", "@robin The queue comparison is ready for a second look.").unwrap();
        app.posted(received.try_recv().unwrap());
        app.entries.last_mut().unwrap().at = "09:16:00".into();
        assert_eq!(app.unread.len(), 1);
        // The browser shares the Tern composer's addressed draft.
        app.tern = true;
        app.review.stale = Some("New build: /restart");
        app.filter = Filter::Group;
        app.input.set("@pebble compare the checked export with ☑\u{a0}41".into());
    } else {
        app.agent_event(
            0,
            AgentEvent::Ask {
                request_id: "permit".into(),
                tool: "Bash".into(),
                input: json!({"command":"fixture-check demo/fixtures/queue.json"}),
                suggestions: Value::Null,
                why: "The comparison tool needs permission to run.".into(),
            },
        );
    }
    (app, now)
}

fn record_paper_kite(app: &mut App, now: Instant, root: &Path) -> Vec<u8> {
    let (mut browser, tab, _) = paper_kite_tab(app, root);
    paper_kite_frame(&mut browser, &tab, app, now, "")
}

fn paper_kite_tab(app: &mut App, root: &Path) -> (Browser, Tab, Receiver<()>) {
    let inbox = WebScreenInbox::default();
    let (mut browser, events) = browser_for(&inbox, root);
    let (tab, terminal, wake) = Tab::with_features("collab-web", 128, 100, false, &["dock", "styles", "scroll", "tray"]);
    assert!(inbox.attach(inbox.reserve(), Box::new(terminal), wake));
    wake_loop(&mut browser, app, &events, |b, _| b.wants_ticks());
    (browser, tab, events)
}

fn paper_kite_frame(browser: &mut Browser, tab: &Tab, app: &mut App, now: Instant, marker: &str) -> Vec<u8> {
    assert!(browser.draw(app, true, now));

    let deadline = Instant::now() + WAIT;
    let mut stream = Vec::new();
    loop {
        let packet = tab.output.recv_timeout(deadline.saturating_duration_since(Instant::now())).unwrap_or_else(|e| panic!("Waiting for {marker}: {e}"));
        stream.extend_from_slice(&packet);
        if packet.starts_with(b"\x1b_tsp;f;") && String::from_utf8_lossy(&packet).contains(marker) {
            break;
        }
    }
    stream
}

#[test]
fn paper_kite_shell_result_scenes() {
    let mut app = App::offline(&["cedar", "pebble"]);
    app.head = "main".into();
    app.entry("cedar", Some(0), crate::app::Kind::Text, "The export comparison is ready.".into(), String::new());
    app.shell("cargo nextest run export");
    let latest = app.latest_shell.unwrap();
    let now = Instant::now() + Duration::from_secs(12);
    let root = Path::new("/projects/paper-kite");
    save_paper_kite("shell-running", &record_paper_kite(&mut app, now, root));

    app.tool_ended(latest, false, "The saved header is unchanged.\nThe two row counts match.\nThe sample is ready to send.");
    app.shell_seen = Some("Advisor sees this result");
    app.input.set("The tests pass here.".into());
    save_paper_kite("shell-finished", &record_paper_kite(&mut app, now, root));

    app.shell("npm run check");
    let latest = app.latest_shell.unwrap();
    let output = (1..=14).map(|i| format!("Report check {i:02}: missing header")).collect::<Vec<_>>().join("\n");
    app.tool_ended(latest, true, &format!("Exit code 1\n{output}"));
    app.shell_seen = Some("Advisor sees this result");
    save_paper_kite("shell-failed", &record_paper_kite(&mut app, now, root));

    app.input.set((1..=12).map(|i| format!("Draft line {i}")).collect::<Vec<_>>().join("\n"));
    save_paper_kite("shell-tall", &record_paper_kite(&mut app, now, root));

    // The browser surface without the /web folder bar keeps its tray in the dock.
    if let Some(dir) = paper_kite_dir() {
        app.surface.browser = true;
        for (name, result) in [("tray-with", Some(latest)), ("tray-without", None)] {
            app.latest_shell = result;
            let (tab, terminal, _) = Tab::new("collab-web", 128, 100);
            let mut session = Session::with_terminal(terminal, super::super::options().record(None)).unwrap().unwrap();
            let surface = session.open(SurfaceOptions::inline()).unwrap();
            session.render(surface, app.view_for_tern(None, now)).unwrap();
            let stream: Vec<u8> = tab.output.try_iter().flatten().collect();
            std::fs::write(dir.join(format!("shell-{name}.tsp")), stream).unwrap();
        }
    }
}

#[test]
fn personal_shell_dock_sends_output_once_while_member_rows_arrive() {
    let (mut app, now) = paper_kite_scene(false);
    let (mut browser, tab, events) = paper_kite_tab(&mut app, Path::new(PROJECT));
    app.shell("seq 500");
    let ix = app.latest_shell.unwrap();
    let output: String = std::iter::once("shell output\n".to_owned()).chain((2..=500).map(|n| format!("{n}\n"))).collect();
    let marker = "shell output";
    let ack = |frame: &str, browser: &mut Browser, app: &mut App| {
        let (_, frame) = frame.rsplit_once("\x1b_tsp;f;").unwrap();
        let body: Value = serde_json::from_str(frame.strip_suffix("\x1b\\").unwrap()).unwrap();
        let seq = body["s"].as_u64().unwrap();
        tab.ack(&body);
        wake_loop(browser, app, &events, |b, _| b.last_ack >= seq);
        frame.len() + "\x1b_tsp;f;".len()
    };
    let start = paper_kite_frame(&mut browser, &tab, &mut app, now, "seq 500");
    ack(&String::from_utf8_lossy(&start), &mut browser, &mut app);
    app.tool_ended(ix, false, &output);
    let finished = paper_kite_frame(&mut browser, &tab, &mut app, now, marker);
    let finished = String::from_utf8_lossy(&finished);
    assert_eq!(finished.matches(marker).count(), 1);
    let complete_bytes = ack(&finished, &mut browser, &mut app);
    let sizes: Vec<_> = (1..=10)
        .map(|n| {
            let row = format!("Member row {n}");
            app.entry("finch", Some(0), crate::app::Kind::Text, row.clone(), String::new());
            let frame = paper_kite_frame(&mut browser, &tab, &mut app, now, &row);
            let frame = String::from_utf8_lossy(&frame);
            assert!(!frame.contains(marker), "member row resent shell output: {frame}");
            ack(&frame, &mut browser, &mut app)
        })
        .collect();
    eprintln!("Shell completion: {complete_bytes} bytes; ten member frames: {sizes:?}");
}

#[test]
fn the_project_folder_is_first_only_on_the_browser_bar_and_copies_the_full_path() {
    const EXTRAS: &str = "dock.line.bar.extras";
    const FOLDER: &str = "dock.line.bar.extras.folder";
    fn find<'a>(v: &'a Value, id: &str) -> Option<&'a Value> {
        if v["id"] == id {
            return Some(v);
        }
        v.as_array().or_else(|| v["c"].as_array())?.iter().find_map(|v| find(v, id))
    }

    let mut app = app();
    app.paths.root = PROJECT.into();
    app.tern = true;
    app.head = "main".into();
    app.entry("alice", None, crate::app::Kind::Text, "Ready".into(), String::new());
    for region in app.local_tern_view(None, Instant::now()).regions().into_iter().flatten() {
        assert!(!region.to_json().to_string().contains(PROJECT));
    }
    let inbox = WebScreenInbox::default();
    let (mut browser, events) = browser(&inbox);
    let (tab, terminal, wake) = Tab::new("collab-web", 8, 100);
    assert!(inbox.attach(inbox.reserve(), Box::new(terminal), wake));
    wake_loop(&mut browser, &mut app, &events, |b, _| b.wants_ticks());
    assert!(browser.draw(&mut app, true, Instant::now()));
    let frame = tab.frame_with(FOLDER);
    let segments = find(&frame["ops"], EXTRAS).unwrap()["c"].as_array().unwrap();
    let folder = &segments[0];
    assert_eq!(folder["id"], FOLDER);
    assert!(segments.iter().take(4).map(|seg| seg["id"].as_str().unwrap().rsplit('.').next().unwrap()).eq(["folder", "unread", "head", "crew"]));
    assert!(!frame.to_string().contains("collab.notify"));
    assert_eq!(folder["p"]["text"], PROJECT);
    assert_eq!(folder["p"]["project"], "collab");
    assert_eq!(folder["p"]["icon"], "folder");
    assert_eq!(folder["p"]["title"], format!("Copy path: {PROJECT}"));
    assert_eq!(segments.iter().filter(|v| v["id"] == FOLDER).count(), 1);
    assert!(folder["p"].get("name").is_none(), "no /rename name");

    // The next frame has a changed name; the row's text stays the path.
    for (given, sent) in [(Some("Kite \"</script>\u{202e}\n2"), json!("Kite \"</script>2")), (None, Value::Null)] {
        app.opts.name = given.map(str::to_owned);
        wake_loop(&mut browser, &mut app, &events, |b, _| b.wants_ticks());
        assert!(browser.draw(&mut app, true, Instant::now()));
        let frame = tab.frame_with(FOLDER);
        let set = frame["ops"].as_array().unwrap().iter().find(|op| op[0] == "set" && op[1] == FOLDER).unwrap();
        assert_eq!(set[2], json!({ "name": sent }));
    }

    tab.event(json!({"ev":"action","sf":"s1","id":FOLDER,"act":"click"}));
    wake_loop(&mut browser, &mut app, &events, |b, _| b.state.copied.is_some());
    let osc = super::super::osc52(PROJECT);
    tab.until(|s| s == osc);
    assert_eq!(browser.state.copied.as_ref().unwrap().1, PROJECT);
    assert!(app.surface.copied.is_none());
}

#[test]
fn branch_commit_copy_goes_only_to_the_requesting_screen() {
    const FULL: &str = "ab12cd34aabbccddeeff00112233445566778899";
    const SHORT: &str = "ab12cd34";
    const CHIP: &str = "layer.branch-screen.branch-split.change:c:ab12cd34.content.commit.meta.sha";
    let mut app = app();
    app.tern = true;
    app.panel = Some((Panel::Branch, 0));
    app.branch_pick = format!("c:{SHORT}");
    app.log = Some((
        vec![
            crate::app::Commit {
                full: FULL.into(),
                short: SHORT.into(),
                who: "@alice".into(),
                when: chrono::Utc::now().timestamp().to_string(),
                subject: "Branch history (alice #12, task 2677): show a commit identifier and retain the entire subject in the opened preview".into(),
            },
            crate::app::Commit {
                full: "bc13de45aabbccddeeff00112233445566778899".into(),
                short: "bc13de45".into(),
                who: "@bob".into(),
                when: chrono::Utc::now().timestamp().to_string(),
                subject: "Keep the search field in the history list".into(),
            },
        ],
        Default::default(),
        "main".into(),
    ));
    app.diff = Some((None, app.branch_pick.clone(), vec![("src/history.rs".into(), "@@ -1 +1 @@\n-old\n+new\n".into(), "+1 −1".into())], 0));

    let now = Instant::now();
    let inbox = WebScreenInbox::default();
    let (mut source, events) = browser(&inbox);
    let (tab, terminal, wake) = Tab::with_features("collab-web", 16, 144, false, &["dock", "styles", "scroll", "tray"]);
    assert!(inbox.attach(inbox.reserve(), Box::new(terminal), wake));
    wake_loop(&mut source, &mut app, &events, |b, _| b.wants_ticks());
    let (mut other, other_tab, _) = paper_kite_tab(&mut app, Path::new(PROJECT));
    let initial = paper_kite_frame(&mut source, &tab, &mut app, now, CHIP);
    let scene = String::from_utf8_lossy(&initial);
    assert!(scene.contains(r#""sha":"ab12cd34""#) && scene.contains("Copy commit id"), "{scene}");
    paper_kite_frame(&mut other, &other_tab, &mut app, now, CHIP);
    tab.event(json!({"ev":"action","sf":"s1","id":CHIP,"act":"click"}));
    wake_loop(&mut source, &mut app, &events, |b, _| b.state.copied.is_some());
    let copied = paper_kite_frame(&mut source, &tab, &mut app, now, "copied1");
    assert!(String::from_utf8_lossy(&copied).contains(&super::super::osc52(FULL)));
    assert_eq!(source.state.copied.as_ref().unwrap().1, FULL);
    assert!(app.surface.copied.is_none() && other.state.copied.is_none());
    assert!(matches!(app.panel, Some((Panel::Branch, 0))));
    app.log.as_mut().unwrap().2 = "other-screen-frame".into();
    let other_frame = paper_kite_frame(&mut other, &other_tab, &mut app, now, "other-screen-frame");
    assert!(!String::from_utf8_lossy(&other_frame).contains("\x1b]52;"));
    save_paper_kite("branch-commits", &initial);
    save_paper_kite("branch-commit-copied", &copied);

    tab.input.send(Some(b"BC13".to_vec())).unwrap();
    wake_loop(&mut source, &mut app, &events, |_, app| app.review.branch_query == "bc13");
    assert_eq!(app.branch_pick, "c:bc13de45");
    assert!(app.on_msg(Msg::CopyCommit(FULL.into())).copy.is_none(), "an obsolete chip cannot copy the previous commit");
    let filtered = paper_kite_frame(&mut source, &tab, &mut app, now, "change:c:bc13de45.content.commit.meta.sha");
    assert!(!String::from_utf8_lossy(&filtered).contains(r#""sha":"ab12cd34""#));
    save_paper_kite("branch-commit-search", &filtered);

    tab.input.send(Some(b"\x1b[200~FFFF\x1b[201~".to_vec())).unwrap();
    wake_loop(&mut source, &mut app, &events, |_, app| app.review.branch_query == "bc13ffff");
    assert!(app.branch_pick.is_empty() && app.diff.is_none());
    let no_match = paper_kite_frame(&mut source, &tab, &mut app, now, "No matching commits");
    save_paper_kite("branch-commit-no-match", &no_match);
}

#[test]
fn the_web_rail_tasks_segment_counts_live_tasks_and_toggles_the_panel() {
    const TASKS: &str = "dock.line.bar.extras.tasks";
    fn find(v: &Value) -> Option<&Value> {
        if v["id"] == TASKS {
            return Some(v);
        }
        v.as_array().or_else(|| v["c"].as_array())?.iter().find_map(find)
    }

    for count in [None, Some(1)] {
        let mut app = app();
        app.tern = true;
        if count.is_some() {
            app.hub.write(|store| {
                store.add_task(1, "Compare the exports", "alice", None, None).unwrap();
                store.add_task(2, "Check the rows", "alice", Some(1), None).unwrap();
                store.add_task(3, "Ignore the retired format", "alice", Some(1), None).unwrap();
                assert!(store.claim(1, "alice", &mut String::new()).unwrap().is_none());
                assert!(store.drop_task(3, "alice", "Format retired.", &mut String::new()).unwrap().is_none());
            });
        }
        let now = Instant::now();
        let tern_dock = |app: &App| app.view_for_tern(None, now).regions()[1].unwrap().to_json().to_string();
        let before = tern_dock(&app);
        assert_eq!(before.contains("Tasks · 1"), count.is_some());

        let (mut browser, tab, events) = paper_kite_tab(&mut app, Path::new(PROJECT));
        assert!(browser.draw(&mut app, true, now));
        let frame = tab.frame_with(TASKS);
        let segment = &find(&frame["ops"]).unwrap()["p"];
        assert_eq!(segment["title"], "Tasks  Ctrl+T");
        assert_eq!(segment["icon"], "list-checks");
        assert_eq!(segment.get("count").and_then(Value::as_u64), count);
        assert_eq!(tern_dock(&app), before);

        let mut page = SlowPage { app, browser, events, tab };
        page.ack(&frame);
        for open in [true, false] {
            page.click(TASKS);
            assert!(page.app.panel == open.then_some((Panel::Tasks, 0)));
            page.show();
        }
    }
}

#[test]
fn help_clicks_reach_the_app_and_render_the_same_section_in_web_and_tern() {
    use super::super::Panel;
    let now = Instant::now();
    let mut app = app();
    app.tern = true;
    app.panel = Some((Panel::Keys, 0));
    let (mut browser, tab, events) = paper_kite_tab(&mut app, Path::new(PROJECT));
    assert!(browser.draw(&mut app, true, now));
    const MEMBERS: &str = "layer.keys.layout.sections.4";
    let opening = tab.frame_with(MEMBERS);
    tab.ack(&opening);
    tab.event(json!({"ev":"action","sf":opening["sf"],"id":MEMBERS,"act":"click"}));
    wake_loop(&mut browser, &mut app, &events, |_, app| app.panel == Some((Panel::Keys, 4)));
    assert!(browser.draw(&mut app, true, now));
    tab.frame_with("Manage members");
    let tern = app.view_for_tern(None, now);
    let help = tern.regions()[2].unwrap().to_json();
    let web = app.view_for_web(None, now, &browser.bar);
    let mut web_help = web.regions()[2].unwrap().to_json();
    web_help["c"].as_array_mut().unwrap().retain(|node| node["p"]["key"] != "member-bar");
    let expected = help
        .to_string()
        .replace(concat!("\"role\":\"", env!("COLLAB_TERN_ROLE_PREFIX")), concat!("\"role\":\"", env!("COLLAB_WEB_ROLE_PREFIX")))
        .replace("\"key\":\"4-selected\"", "\"key\":4");
    assert_eq!(web_help.to_string(), expected);
    assert_eq!(app.local_tern_view(None, now).regions()[2].unwrap().to_json().to_string(), help.to_string());
}

#[test]
#[ignore = "measure on a quiet core"]
fn help_frame_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = app();
    app.panel = Some((super::super::Panel::Keys, 0));
    let now = Instant::now();
    let frame = || tern_sdk::reconcile::Doc::from_view(app.view_for_web(None, now, &[])).unwrap();
    std::hint::black_box(frame());
    let loops: usize = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..loops {
        std::hint::black_box(frame());
    }
    let elapsed = start.elapsed().as_nanos();
    println!("COLLAB_BENCH {} {} {elapsed}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
}

#[test]
fn browser_renders_only_on_credit_and_recovers_on_an_ack_without_input() {
    let mut app = app();
    let inbox = WebScreenInbox::default();
    let (mut browser, events) = browser(&inbox);
    let (tab, terminal, wake) = Tab::new("collab-web", 1, 77);
    assert!(inbox.attach(inbox.reserve(), Box::new(terminal), wake));
    wake_loop(&mut browser, &mut app, &events, |b, _| b.wants_ticks());
    assert_eq!(browser.state.cols, 77);
    assert_eq!(app.surface.cols, 0);
    assert!(browser.draw(&mut app, true, Instant::now()));
    let first = tab.frame_with(EDITOR);
    // Initial focus may spend the next credit, but the scene must remain
    // dirty until both operations have room.
    for _ in 0..20 {
        assert!(!browser.draw(&mut app, true, Instant::now()));
    }
    tab.ack(&first);
    let focus = tab.frame_with("\"focus\"");
    tab.ack(&focus);
    // The credit can come after an update that has read only the first ack.
    let seq = focus["s"].as_u64().unwrap();
    wake_loop(&mut browser, &mut app, &events, |b, _| b.wants_ticks() && b.last_ack == seq);
    assert!(browser.draw(&mut app, false, Instant::now()));
    assert_eq!(app.surface.wire.seen("s1"), None);
}

/// On a slow link many frames are on their way at once. A key answers a card
/// only after the ack of the frame that has it, not of an earlier one.
#[test]
fn browser_key_answers_a_card_only_after_its_own_frame_among_many() {
    use crate::mcp_tools::Approval;

    let mut app = app();
    let inbox = WebScreenInbox::default();
    let (mut browser, events) = browser(&inbox);
    let (tab, terminal, wake) = Tab::new("collab-web", 16, 77);
    assert!(inbox.attach(inbox.reserve(), Box::new(terminal), wake));
    let mut draw = |app: &mut App, draft: &str| {
        app.input.set(draft.into());
        wake_loop(&mut browser, app, &events, |b, _| b.wants_ticks());
        assert!(browser.draw(app, true, Instant::now()));
        tab.frame_with(draft)
    };
    let before = draw(&mut app, "before the card");
    let answer = crate::app::tsp::tests::decision_ask(&mut app, "card");
    let card = draw(&mut app, "with the card");
    let last = (0..5).map(|n| draw(&mut app, &format!("after the card {n}"))).last().unwrap();
    assert!(last["s"].as_u64() >= card["s"].as_u64().map(|s| s + 5));
    app.input.set(String::new());

    let mut allow = |frame: &Value| {
        tab.ack(frame);
        let seq = frame["s"].as_u64().unwrap();
        wake_loop(&mut browser, &mut app, &events, |b, _| b.last_ack == seq);
        std::thread::sleep(Duration::from_millis(320));
        tab.input.send(Some(vec![0x19])).unwrap(); // Ctrl+Y
        // A wake can be left from the ack: the number after the key says that
        // the program took the key.
        tab.event(json!({"ev":"typed","n":seq}));
        wake_loop(&mut browser, &mut app, &events, |b, _| b.state.typed.last == seq);
        answer.try_recv()
    };
    assert_eq!(allow(&before), Err(mpsc::TryRecvError::Empty));
    assert_eq!(allow(&card), Ok(Approval::Once));
}

/// A page on a slow link: its acks come only when a test sends them.
struct SlowPage {
    app: App,
    browser: Browser,
    events: Receiver<()>,
    tab: Tab,
}

impl SlowPage {
    /// The page shows the conversation with `draft` in the composer.
    fn new(draft: &str) -> Self {
        let mut app = app();
        app.tern = true;
        app.input.set(draft.into());
        let inbox = WebScreenInbox::default();
        let (browser, events) = browser(&inbox);
        let (tab, terminal, wake) = Tab::new("collab-web", 16, 77);
        assert!(inbox.attach(inbox.reserve(), Box::new(terminal), wake));
        let mut page = Self { app, browser, events, tab };
        page.show();
        page
    }

    /// Draws a frame, which the page does not ack yet. A frame that only
    /// moves the focus can come after the one before it.
    fn draw(&mut self) -> Value {
        wake_loop(&mut self.browser, &mut self.app, &self.events, |b, _| b.wants_ticks());
        let next = self.browser.state.wire.seen("s1").map_or(1, |seen| seen.written + 1);
        assert!(self.browser.draw(&mut self.app, true, Instant::now()));
        self.tab.frame_with(&format!("\"s\":{next},"))
    }

    fn ack(&mut self, frame: &Value) {
        self.tab.ack(frame);
        let seq = frame["s"].as_u64().unwrap();
        wake_loop(&mut self.browser, &mut self.app, &self.events, |b, _| b.last_ack == seq);
    }

    fn show(&mut self) {
        let frame = self.draw();
        self.ack(&frame);
    }

    /// Waits until the program has taken every input sent before: a numbered
    /// event after them says when.
    fn taken(&mut self) {
        let n = self.browser.state.typed.last + 1;
        self.tab.event(json!({"ev":"typed","n":n}));
        wake_loop(&mut self.browser, &mut self.app, &self.events, |b, _| b.state.typed.last == n);
    }

    fn escape(&mut self) {
        self.tab.input.send(Some(b"\x1b[27u".to_vec())).unwrap();
        self.taken();
    }

    fn click(&mut self, id: &str) {
        self.tab.event(json!({"ev":"action","sf":"s1","id":id,"act":"click"}));
        self.taken();
    }

    fn panel(&self) -> Option<Panel> {
        self.app.panel.map(|(panel, _)| panel)
    }
}

#[test]
fn a_second_escape_before_the_page_shows_the_closed_window_keeps_the_draft() {
    let mut page = SlowPage::new("a long draft");
    page.app.panel = Some((Panel::Inbox, 0));
    page.show();

    page.escape();
    assert!(page.panel().is_none());
    // before the program draws, and while the frame is on its way
    page.escape();
    let closed = page.draw();
    page.escape();
    assert!(page.panel().is_none());
    assert_eq!(page.app.input.text(), "a long draft");

    // the page shows the conversation: Esc clears the draft, as ever
    page.ack(&closed);
    page.escape();
    assert_eq!(page.app.input.text(), "");
}

#[test]
fn a_second_escape_before_the_page_shows_the_draft_without_its_address_keeps_the_draft() {
    let mut page = SlowPage::new("@all a long draft");
    page.escape();
    let without = page.draw();
    page.escape();
    assert_eq!(page.app.input.text(), "a long draft");
    page.ack(&without);
    page.escape();
    assert_eq!(page.app.input.text(), "");
}

#[test]
fn a_second_door_click_before_the_page_shows_the_window_leaves_it_open() {
    const INBOX_DOOR: &str = "dock.line.bar.extras.unread";
    let mut page = SlowPage::new("a long draft");

    page.click(INBOX_DOOR);
    assert!(page.panel() == Some(Panel::Inbox));
    page.click(INBOX_DOOR);
    let open = page.draw();
    page.click(INBOX_DOOR);
    assert!(page.panel() == Some(Panel::Inbox));

    // the page shows the window: its door closes it
    page.ack(&open);
    page.click(INBOX_DOOR);
    assert!(page.panel().is_none());

    // another window's door is a new request, shown or not
    page.click("dock.line.bar.extras.tasks");
    assert!(page.panel() == Some(Panel::Tasks));
}

#[test]
fn each_escape_acts_once_the_page_shows_the_one_before_it() {
    let mut page = SlowPage::new("a long draft");
    let i = page.app.entry("alice", None, crate::app::Kind::Post { to_me: true }, "[answer] Done.".into(), "Done.".into());
    page.app.entries[i].post = 1;
    page.app.panel = Some((Panel::Inbox, 0));
    page.app.on_msg(Msg::Read(Some(i)));
    page.show();

    // back to the list, then out of the window
    page.escape();
    assert!(page.app.reply_index().is_none() && page.panel() == Some(Panel::Inbox));
    page.escape();
    assert!(page.panel() == Some(Panel::Inbox));
    page.show();
    page.escape();
    assert!(page.panel().is_none());
    assert_eq!(page.app.input.text(), "a long draft");
}

#[test]
fn an_unshown_window_change_does_not_outlive_its_page_nor_hold_another_screen() {
    let mut page = SlowPage::new("a long draft");
    page.app.panel = Some((Panel::Inbox, 0));
    page.show();
    page.escape();
    page.draw();

    // the page reconnects: its first Esc works
    let (tab, terminal, wake) = Tab::new("collab-web", 16, 77);
    assert!(page.browser.inbox.attach(page.browser.inbox.reserve(), Box::new(terminal), wake));
    page.tab = tab;
    page.show();
    page.escape();
    assert_eq!(page.app.input.text(), "");

    // Tern closes a window and has not shown it yet: the page's Esc works
    page.app.input.set("another draft".into());
    page.app.panel = Some((Panel::Keys, 0));
    page.app.surface.input_acked = Some(1);
    let escape = || Input::Key(tern_sdk::keys::Key::named("escape"));
    page.app.tsp_input(escape(), "s1", &mut true);
    page.app.tsp_input(escape(), "s1", &mut true);
    assert!(page.panel().is_none());
    assert_eq!(page.app.input.text(), "another draft");
    page.escape();
    assert_eq!(page.app.input.text(), "");
}

#[test]
fn browser_never_dispatches_input_from_a_connection_that_lost_its_slot() {
    let mut app = app();
    let inbox = WebScreenInbox::default();
    let (mut browser, events) = browser(&inbox);
    let (old, terminal, wake) = Tab::new("collab-web", 8, 80);
    let previous = inbox.reserve();
    assert!(inbox.attach(previous, Box::new(terminal), wake));
    wake_loop(&mut browser, &mut app, &events, |b, _| b.wants_ticks());
    assert!(browser.draw(&mut app, true, Instant::now()));
    old.frame_with(EDITOR);
    while events.try_recv().is_ok() {}
    old.send("/quit");
    events.recv_timeout(WAIT).unwrap(); // input in worker's queue

    let new = inbox.reserve();
    assert!(!browser.visible());
    let (_, terminal, wake) = Tab::new("collab-web", 8, 80);
    assert!(!inbox.attach(previous, Box::new(terminal), wake));
    assert!(!browser.update(&mut app));
    assert!(!app.quit);
    let (tab, terminal, wake) = Tab::new("collab-web", 8, 50);
    assert!(inbox.attach(new, Box::new(terminal), wake));
    wake_loop(&mut browser, &mut app, &events, |b, _| b.wants_ticks());
    assert!(browser.draw(&mut app, true, Instant::now()));
    tab.frame_with(EDITOR);
    tab.send("/quit");
    wake_loop(&mut browser, &mut app, &events, |_, app| app.quit);
}

/// One long insert from the browser is a key per character, more than the
/// worker's queue to the loop holds. The worker waits for room: it does not
/// drop the connection.
#[test]
fn a_long_typed_insert_waits_for_the_loop_and_keeps_the_connection() {
    let mut app = app();
    let inbox = WebScreenInbox::default();
    let (mut browser, events) = browser(&inbox);
    let (tab, terminal, wake) = Tab::new("collab-web", 8, 80);
    assert!(inbox.attach(inbox.reserve(), Box::new(terminal), wake));
    wake_loop(&mut browser, &mut app, &events, |b, _| b.wants_ticks());
    assert!(browser.draw(&mut app, true, Instant::now()));
    tab.frame_with(EDITOR);
    let long = "with a long draft that wraps over several lines on a narrow screen, longer than the queue";
    tab.input.send(Some(long.as_bytes().to_vec())).unwrap();
    // the loop is busy while the worker reads every key
    thread::sleep(Duration::from_millis(300));
    wake_loop(&mut browser, &mut app, &events, |_, app| app.input.text() == long);
    assert!(browser.visible(), "the browser is still connected");
    assert!(browser.wants_ticks());
}

/// The page draws a key before its frame. A frame with the key and without
/// its number would show the key twice.
#[test]
fn no_frame_goes_out_between_an_input_and_its_number() {
    let mut app = app();
    let inbox = WebScreenInbox::default();
    let (mut browser, events) = browser(&inbox);
    let (tab, terminal, wake) = Tab::new("collab-web", 8, 80);
    assert!(inbox.attach(inbox.reserve(), Box::new(terminal), wake));
    wake_loop(&mut browser, &mut app, &events, |b, _| b.wants_ticks());
    assert!(browser.draw(&mut app, true, Instant::now()));
    tab.frame_with(r#""typed":0"#);
    wake_loop(&mut browser, &mut app, &events, |b, _| b.wants_ticks());
    // the read ends after the key
    tab.event(json!({"ev":"typing"}));
    tab.input.send(Some(b"q".to_vec())).unwrap();
    wake_loop(&mut browser, &mut app, &events, |_, app| app.input.text() == "q");
    assert!(!browser.draw(&mut app, true, Instant::now()));
    tab.event(json!({"ev":"typed","n":1}));
    wake_loop(&mut browser, &mut app, &events, |b, _| b.state.typed.last == 1);
    assert!(browser.draw(&mut app, false, Instant::now()), "the number alone needs a frame");
    let frame = tab.frame_with(r#""typed":1"#).to_string();
    assert!(frame.contains(r#""text":"q""#) || frame.contains(r#""q""#), "{frame}");
}

/// The page draws an input until its number comes back, also when the
/// program does nothing with it.
#[test]
fn an_input_that_changes_nothing_still_gets_its_number() {
    let mut app = app();
    app.input.set("draft".into());
    let inbox = WebScreenInbox::default();
    let (mut browser, events) = browser(&inbox);
    let (tab, terminal, wake) = Tab::new("collab-web", 8, 80);
    assert!(inbox.attach(inbox.reserve(), Box::new(terminal), wake));
    wake_loop(&mut browser, &mut app, &events, |b, _| b.wants_ticks());
    assert!(browser.draw(&mut app, true, Instant::now()));
    tab.ack(&tab.frame_with(EDITOR));
    let edit = |id: &str, text: &str, len: usize| json!({"ev":"edit","sf":"s1","id":id,"from":0,"to":0,"text":text,"cursor":0,"len":len});
    let address = "http://localhost:1455/auth/callback?code=fake&state=fake";
    let dropped = [
        ("an edit measured on another text", edit(EDITOR, "x", 2)),
        ("an edit of a field that is not there", edit("dock.gone", "x", 5)),
        ("a sign-in's return address", edit(EDITOR, address, 5)),
        ("an event with no field", json!({"ev":"edit"})),
        ("a key with no use", json!("\u{1b}[57358u")),
    ];
    for (n, (name, event)) in (1u64..).zip(dropped) {
        tab.event(json!({"ev":"typing"}));
        match event {
            Value::String(raw) => tab.input.send(Some(raw.into_bytes())).unwrap(),
            event => tab.event(event),
        }
        tab.event(json!({"ev":"typed","n":n}));
        wake_loop(&mut browser, &mut app, &events, |b, _| b.state.typed.last == n && !b.state.typed.open && b.wants_ticks());
        assert!(browser.draw(&mut app, false, Instant::now()), "{name}");
        tab.ack(&tab.frame_with(&format!(r#""typed":{n}"#)));
        assert_eq!(app.input.text(), "draft", "{name}");
    }
}

/// Every browser view that has a field has a dock, and the number is there.
#[test]
fn a_view_with_a_field_has_the_number_and_tern_gets_none() {
    fn field(node: &Value) -> bool {
        matches!(node["k"].as_str(), Some("editor" | "input")) || node["c"].as_array().is_some_and(|c| c.iter().any(field))
    }
    let mut app = app();
    let now = Instant::now();
    assert!(!app.view_for_tern(None, now).regions().into_iter().flatten().any(|region| region.to_json().to_string().contains(r#""typed""#)));
    let web = |app: &App| app.view_for_web(None, now, &[]).regions().map(|region| region.map(Node::to_json));
    for panel in [None, Some(Panel::Inbox), Some(Panel::Keys), Some(Panel::Tasks), Some(Panel::Spend)] {
        app.panel = panel.map(|panel| (panel, 0));
        assert_eq!(web(&app)[1].as_ref().unwrap()["p"]["typed"], 0);
    }
    app.panel = None;
    let both = |app: &App, name: &str| {
        let [_, dock, layer] = web(app);
        assert!(field(layer.as_ref().unwrap()), "{name} has a field");
        assert_eq!(dock.unwrap()["p"]["typed"], 0, "{name}");
    };
    app.open_sign_in(crate::runtime::member::sign_in::Provider::Codex);
    app.on_msg(Msg::SignInAction(crate::app::signin::Action::ApiKey));
    both(&app, "the sign-in form");
    app.sign_in = None;
    let home = tempfile::tempdir().unwrap();
    let mut endpoints = crate::app::other_endpoints::Window::new(home.path().into(), false);
    endpoints.act(crate::app::other_endpoints::Action::Add);
    app.other_endpoints = Some(endpoints);
    both(&app, "the endpoint form");
    app.other_endpoints = None;
    ask_password(&mut app);
    both(&app, "the password question");
    app.close_screen.confirming = true;
    assert!(web(&app).iter().flatten().all(|region| !field(region)), "the closing question has no field, also not in the dock under it");
}

fn ask_password(app: &mut App) {
    let shell = 7;
    app.shells.push(shell);
    let question = crate::runtime::askpass::Question { shell, caller: None, prompt: "Password:".into(), confirm: false, answer: mpsc::channel().0 };
    app.handle(Ev::Askpass(question, "sudo true".into()));
    assert!(app.askpass_shown());
}

/// A key typed into the password question is confirmed as any other, and no
/// frame holds its letter.
#[test]
fn a_password_key_gets_its_number_and_stays_hidden() {
    let mut app = app();
    ask_password(&mut app);
    let inbox = WebScreenInbox::default();
    let (mut browser, events) = browser(&inbox);
    let (tab, terminal, wake) = Tab::new("collab-web", 8, 80);
    assert!(inbox.attach(inbox.reserve(), Box::new(terminal), wake));
    wake_loop(&mut browser, &mut app, &events, |b, _| b.wants_ticks());
    assert!(browser.draw(&mut app, true, Instant::now()));
    tab.ack(&tab.frame_with("layer.askpass"));
    tab.event(json!({"ev":"typing"}));
    tab.input.send(Some("ş".into())).unwrap();
    tab.event(json!({"ev":"typed","n":1}));
    wake_loop(&mut browser, &mut app, &events, |b, _| b.state.typed.last == 1 && !b.state.typed.open && b.wants_ticks());
    assert!(browser.draw(&mut app, false, Instant::now()));
    let frame = tab.frame_with(r#""typed":1"#).to_string();
    assert!(frame.contains("1 characters") && !frame.contains('ş'), "{frame}");
    assert!(app.input.is_empty());
}

/// The first scene comes with no image. Then the images that fit come one at
/// a time, the newest first, each after the ack of the one before it.
#[test]
fn a_new_tab_gets_the_scene_first_and_then_one_image_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    let large = SHOT_BYTES as usize;
    let rest = SHOTS_BYTES as usize - large;
    for (name, size) in [("no-room", 64), ("older", rest), ("too-large", large + 1), ("newest", large)] {
        let path = dir.path().join(format!("{name}.png"));
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x08\0\0\0\x08".to_vec();
        png.extend_from_slice(name.as_bytes());
        png.resize(size, 0);
        std::fs::write(&path, png).unwrap();
        let text = format!("@bob finished task 90 ({name}); @claude reviews it\nshot: {}", path.display());
        let i = app.entry("collab", None, crate::app::Kind::Notice, text, String::new());
        app.entries[i].topic = "done".into();
    }
    let inbox = WebScreenInbox::default();
    let (mut browser, events) = browser(&inbox);
    let (tab, terminal, wake) = Tab::new("collab-web", 8, 80);
    assert!(inbox.attach(inbox.reserve(), Box::new(terminal), wake));
    wake_loop(&mut browser, &mut app, &events, |b, _| b.wants_ticks());
    assert!(browser.draw(&mut app, true, Instant::now()));
    // The images sent before the next frame with `text`, and that frame.
    let next = |text: &str| {
        let mut images = 0;
        loop {
            // A debug build on a loaded machine takes half a minute to hash and encode the largest image.
            let bytes = tab.output.recv_timeout(WAIT * 25).unwrap();
            images += usize::from(bytes.len() > rest);
            let packet = String::from_utf8_lossy(&bytes);
            if let Some(frame) = packet.strip_prefix("\x1b_tsp;f;").filter(|frame| frame.contains(text)) {
                break (images, serde_json::from_str::<Value>(frame.strip_suffix("\x1b\\").unwrap()).unwrap());
            }
        }
    };
    let (images, mut frame) = next(EDITOR);
    assert_eq!(images, 0, "the first scene waits for no image");
    assert!(!frame.to_string().contains("collab.shot"));
    for name in ["newest", "older"] {
        // With no ack of the frame before it, a draw sends no image.
        wake_loop(&mut browser, &mut app, &events, |b, _| b.wants_ticks());
        assert!(!browser.dirty && !browser.shot_due());
        tab.ack(&frame);
        wake_loop(&mut browser, &mut app, &events, |b, _| b.dirty);
        assert!(browser.draw(&mut app, false, Instant::now()));
        let images;
        (images, frame) = next(&format!("{name}.png"));
        assert_eq!(images, 1, "{name}");
    }
    assert!(browser.shots.is_empty(), "the large image and the one with no room left keep their cards without an image");
}

/// A worker waiting for room in a full queue stops when the screen does.
#[test]
fn a_worker_waiting_for_the_loop_stops_with_the_screen() {
    let mut app = app();
    let inbox = WebScreenInbox::default();
    let (mut browser, events) = browser(&inbox);
    let (tab, terminal, wake) = Tab::new("collab-web", 8, 80);
    assert!(inbox.attach(inbox.reserve(), Box::new(terminal), wake));
    wake_loop(&mut browser, &mut app, &events, |b, _| b.wants_ticks());
    tab.input.send(Some(vec![b'x'; 100])).unwrap();
    thread::sleep(Duration::from_millis(100));
    // a new tab takes the slot while the old worker waits
    inbox.reserve();
    let until = Instant::now() + WAIT;
    loop {
        match tab.output.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(_) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(e) => panic!("the waiting worker did not stop: {e}"),
        }
    }
}

#[test]
fn the_browser_does_not_edit_the_draft_after_quit_in_the_same_batch() {
    let mut app = app();
    let inbox = WebScreenInbox::default();
    let (tab, terminal, wake) = Tab::new("collab-web", 8, 80);
    assert!(inbox.attach(inbox.reserve(), Box::new(terminal), wake));
    let (notify, events) = mpsc::channel();
    let mut browser = Browser::new(
        inbox,
        Arc::new(move || {
            let _ = notify.send(());
        }),
        Path::new(PROJECT),
        None,
    );
    browser.update(&mut app);
    events.recv_timeout(WAIT).unwrap(); // opened
    events.recv_timeout(WAIT).unwrap(); // first scene credit
    browser.update(&mut app);
    assert!(browser.draw(&mut app, true, Instant::now()));
    tab.frame_with(EDITOR);
    events.recv_timeout(WAIT).unwrap(); // next scene credit

    tab.send("/quit");
    tab.event(json!({"ev":"edit","sf":"s1","id":EDITOR,"from":0,"to":0,"text":"too late","cursor":8,"len":0}));
    events.recv_timeout(WAIT).unwrap(); // quit is queued
    events.recv_timeout(WAIT).unwrap(); // edit is queued
    assert!(browser.update(&mut app));
    assert!(app.quit);
    assert!(app.input.is_empty());
}

#[test]
fn a_blocked_browser_write_does_not_block_the_app_or_the_replacement() {
    let mut app = app();
    let inbox = WebScreenInbox::default();
    let (mut browser, events) = browser(&inbox);
    let (old, mut terminal, wake) = Tab::new("collab-web", 8, 80);
    let (release, stall) = mpsc::channel();
    terminal.blocked = Some(stall);
    assert!(inbox.attach(inbox.reserve(), Box::new(terminal), wake));
    wake_loop(&mut browser, &mut app, &events, |b, _| b.wants_ticks());
    assert!(browser.draw(&mut app, true, Instant::now()));
    old.frame_with(EDITOR);
    assert!(!browser.draw(&mut app, true, Instant::now()));

    let (tab, terminal, wake) = Tab::new("collab-web", 8, 50);
    assert!(inbox.attach(inbox.reserve(), Box::new(terminal), wake));
    wake_loop(&mut browser, &mut app, &events, |b, _| b.wants_ticks());
    assert!(browser.draw(&mut app, true, Instant::now()));
    tab.frame_with(EDITOR);
    // nor does the old tab's write hold up the end
    drop(browser);
    release.send(()).unwrap();
}

#[test]
fn web_only_loop_draws_a_late_tab_and_keeps_the_group_after_it_disconnects() {
    let mut app = app();
    let (hub, server) = crate::runtime::server::start(&app.paths).unwrap();
    app.hub = hub;
    let inbox = WebScreenInbox::default();
    let (tx, rx) = mpsc::channel();
    let attach = inbox.clone();
    let driver = thread::spawn(move || {
        std::panic::catch_unwind(|| {
            tx.send(Ev::Paste("draft before any tab".into())).unwrap();
            let (tab, terminal, wake) = Tab::new("collab-web", 8, 70);
            assert!(attach.attach(attach.reserve(), Box::new(terminal), wake));
            tab.frame_with("draft before any tab");
            tab.event(json!({"ev":"gone","sf":"s1","ids":["s1"]}));
            // A second tab takes a completely new SDK scene from the same App.
            let (tab, terminal, wake) = Tab::new("collab-web", 8, 70);
            assert!(attach.attach(attach.reserve(), Box::new(terminal), wake));
            tab.frame_with("draft before any tab");
            tab.send("/quit");
            tab.closed();
        })
        .inspect_err(|_| {
            let _ = tx.send(Ev::KeyReadFailed(io::Error::other("browser test timed out")));
        })
    });
    app.run_tsp_screens(None, Some(inbox), rx, &mut Some(server), &mut false, None).unwrap();
    driver.join().unwrap().unwrap();
    assert!(app.quit);
}

#[test]
fn the_web_clock_uses_terns_preference_even_after_tern_closes_and_the_tab_reloads() {
    for tern_hour12 in [None, Some(false), Some(true)] {
        let browser_hour12 = !tern_hour12.unwrap_or(false);
        let expected = if tern_hour12.unwrap_or(browser_hour12) { "3:05 PM" } else { "15:05" };
        let mut app = app();
        let (hub, server) = crate::runtime::server::start(&app.paths).unwrap();
        app.hub = hub;
        let row = app.entry("alice", None, crate::app::Kind::Text, "Clock example".into(), String::new());
        app.entries[row].at = "15:05".into();
        let tern = tern_hour12.map(|hour12| {
            let (tab, terminal, _) = Tab::new_with_clock("tern", 128, 100, hour12);
            let session =
                Session::with_terminal(frames::Counted::new(terminal, app.surface.wire.clone()), super::super::options().record(None)).unwrap().unwrap();
            (tab, session)
        });
        let (tern, session) = tern.unzip();
        let inbox = WebScreenInbox::default();
        let attach = inbox.clone();
        let (tx, rx) = mpsc::channel();
        let driver = thread::spawn(move || {
            std::panic::catch_unwind(|| {
                let connect = || {
                    let (tab, terminal, wake) = Tab::new_with_clock("collab-web", 128, 62, browser_hour12);
                    assert!(attach.attach(attach.reserve(), Box::new(terminal), wake));
                    let frame = tab.frame_with("Clock example");
                    assert!(frame.to_string().contains(&format!(r#""time":"{expected}""#)), "{frame}");
                    tab
                };
                let web = connect();
                if let Some(tern) = tern {
                    assert!(tern.frame_with("Clock example").to_string().contains(&format!(r#""time":"{expected}""#)));
                    tern.event(json!({"ev":"gone","sf":"s1","ids":["s1"]}));
                    let until = Instant::now() + WAIT;
                    loop {
                        match tern.output.recv_timeout(until.saturating_duration_since(Instant::now())) {
                            Ok(_) => {}
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                            Err(e) => panic!("Tern did not close: {e}"),
                        }
                    }
                }
                drop(web);
                let web = connect();
                web.send("/quit");
                web.closed();
            })
            .inspect_err(|_| {
                let _ = tx.send(Ev::KeyReadFailed(io::Error::other("clock test failed")));
            })
        });
        app.run_tsp_screens(session, Some(inbox), rx, &mut Some(server), &mut false, None).unwrap();
        driver.join().unwrap().unwrap();
    }
}

#[test]
fn tern_and_the_browser_share_a_draft_post_and_permission() {
    use crate::app::tsp::tests::decision_ask;
    use crate::mcp_tools::Approval;

    let mut app = app();
    let (hub, server) = crate::runtime::server::start(&app.paths).unwrap();
    app.hub = hub.clone();
    app.tern = true;
    let answer = decision_ask(&mut app, "once");
    let ask = format!("dock.ask{}", app.entries[app.asks[0]].serial);
    let inbox = WebScreenInbox::default();
    let (tern, terminal, _) = Tab::new("tern", 128, 100);
    let session = Session::with_terminal(frames::Counted::new(terminal, app.surface.wire.clone()), super::super::options().record(None)).unwrap().unwrap();
    let (web, terminal, wake) = Tab::new("collab-web", 128, 62);
    assert!(inbox.attach(inbox.reserve(), Box::new(terminal), wake));
    let (tx, rx) = mpsc::channel();
    let (post, posts) = mpsc::channel();
    hub.set_listener(post);
    let driver = thread::spawn(move || {
        std::panic::catch_unwind(|| {
            tern.frame_with(&ask);
            web.frame_with(&ask);
            let message = "shared draft from Tern";
            tern.event(json!({"ev":"edit","sf":"s1","id":EDITOR,"from":0,"to":0,"text":message,"cursor":message.len(),"len":0}));
            web.frame_with(message);
            web.event(json!({"ev":"action","sf":"s1","id":ask,"act":"allow"}));
            assert_eq!(answer.recv_timeout(WAIT), Ok(Approval::Once));
            web.event(json!({"ev":"action","sf":"s1","id":ask,"act":"allow"}));
            web.send(message);
            let post = std::iter::from_fn(|| posts.recv_timeout(WAIT).ok()).take(16).find(|post| post.body == message).expect("the browser's post");
            tx.send(Ev::Post(post)).unwrap();
            tern.until(|bytes| bytes.starts_with("\x1b_tsp;f;") && bytes.contains(message) && bytes.contains("main."));
            web.event(json!({"ev":"gone","sf":"s1","ids":["s1"]}));
            tern.send("/quit");
        })
        .inspect_err(|_| {
            let _ = tx.send(Ev::KeyReadFailed(io::Error::other("two-screen test timed out")));
        })
    });
    app.run_tsp_screens(Some(session), Some(inbox), rx, &mut Some(server), &mut false, None).unwrap();
    driver.join().unwrap().unwrap();
    assert_eq!(app.entries.iter().filter(|entry| entry.text == "shared draft from Tern").count(), 1);
    assert_eq!(app.surface.cols, 100);
}

#[test]
fn a_reply_completed_while_tern_is_hidden_does_not_stream_on_return() {
    use crate::runtime::member::AgentEvent;

    let mut app = app();
    let (hub, server) = crate::runtime::server::start(&app.paths).unwrap();
    app.hub = hub;
    app.tern = true;
    let (tern, terminal, _) = Tab::new("tern", 128, 100);
    let session = Session::with_terminal(frames::Counted::new(terminal, app.surface.wire.clone()), super::super::options().record(None)).unwrap().unwrap();
    let inbox = WebScreenInbox::default();
    let (web, terminal, wake) = Tab::new("collab-web", 128, 62);
    assert!(inbox.attach(inbox.reserve(), Box::new(terminal), wake));
    let (tx, rx) = mpsc::channel();
    let driver = thread::spawn(move || {
        std::panic::catch_unwind(|| {
            tern.frame_with(EDITOR);
            web.frame_with(EDITOR);
            tern.event(json!({"ev":"features","features":["pace","tray"]}));
            tern.event(json!({"ev":"visible","sf":"s1","visible":false}));
            // An editor update does not imply visibility. Wait for a web
            // frame to make sure the group loop handled the hide first.
            tern.event(json!({"ev":"edit","sf":"s1","id":EDITOR,"from":0,"to":0,"text":"hidden draft","cursor":12,"len":0}));
            web.frame_with("hidden draft");
            let text = "This reply finished while only the web screen was visible.";
            tx.send(Ev::Agent(0, AgentEvent::Text(text.into()))).unwrap();
            web.frame_with(text);
            tern.event(json!({"ev":"visible","sf":"s1","visible":true}));
            assert!(!tern.frame_with(text).to_string().contains(r#""stream":true"#));
            tern.send("/quit");
        })
        .inspect_err(|_| {
            let _ = tx.send(Ev::KeyReadFailed(io::Error::other("hidden-screen test failed")));
        })
    });
    app.run_tsp_screens(Some(session), Some(inbox), rx, &mut Some(server), &mut false, None).unwrap();
    driver.join().unwrap().unwrap();
    assert!(app.surface.pace);
}

fn post_to_person(id: i64, body: &str) -> Ev {
    Ev::Post(crate::runtime::hub::Posted {
        id,
        author: "alice".into(),
        kind: "question".into(),
        body: format!("@robin {body}"),
        mentions: vec!["robin".into()],
        about: Default::default(),
    })
}

const QUESTION: &str = "\x1b]7501;state=blocked:kind=question";

/// A hidden tab gets collab's status with no frame; a new tab the current
/// status, not the old one-time records.
#[test]
fn a_web_only_tab_gets_the_status_at_once_and_a_new_tab_the_current_one() {
    let mut app = app();
    let (hub, server) = crate::runtime::server::start(&app.paths).unwrap();
    app.hub = hub;
    let inbox = WebScreenInbox::default();
    let (tx, rx) = mpsc::channel();
    let attach = inbox.clone();
    let driver = thread::spawn(move || {
        std::panic::catch_unwind(|| {
            let (tab, terminal, wake) = Tab::new("collab-web", 8, 70);
            assert!(attach.attach(attach.reserve(), Box::new(terminal), wake));
            tab.until(|s| s.starts_with("\x1b]7501;state=idle"));
            // hidden, the tab gets no frame, but the status at once
            tab.event(json!({"ev":"visible","sf":"s1","visible":false}));
            tx.send(post_to_person(7, "Can you look at the report?")).unwrap();
            let status = tab.until(|s| s.starts_with(QUESTION));
            assert!(!status.contains("quiet") && status.ends_with("\x1b\\"));
            let (second, terminal, wake) = Tab::new("collab-web", 8, 70);
            assert!(attach.attach(attach.reserve(), Box::new(terminal), wake));
            assert_eq!(second.until(|s| s.starts_with("\x1b]7501;")), status);
            second.frame_with(EDITOR);
            second.send("/quit");
            second.closed();
        })
        .inspect_err(|_| {
            let _ = tx.send(Ev::KeyReadFailed(io::Error::other("web status test failed")));
        })
    });
    app.run_tsp_screens(None, Some(inbox), rx, &mut Some(server), &mut false, None).unwrap();
    driver.join().unwrap().unwrap();
}

/// With Tern showing the surface and the person's last input there, the
/// tab's copy says `quiet=1`; once they use the tab, it does not. Tern's
/// record never has it.
#[test]
fn the_tab_keeps_quiet_only_while_the_person_works_in_tern() {
    let mut app = app();
    let (hub, server) = crate::runtime::server::start(&app.paths).unwrap();
    app.hub = hub;
    app.tern = true;
    let (tern, terminal, _) = Tab::new("tern", 128, 100);
    let session = Session::with_terminal(frames::Counted::new(terminal, app.surface.wire.clone()), super::super::options().record(None)).unwrap().unwrap();
    let inbox = WebScreenInbox::default();
    let (web, terminal, wake) = Tab::new("collab-web", 128, 62);
    assert!(inbox.attach(inbox.reserve(), Box::new(terminal), wake));
    let (tx, rx) = mpsc::channel();
    let driver = thread::spawn(move || {
        std::panic::catch_unwind(|| {
            tern.frame_with(EDITOR);
            web.frame_with(EDITOR);
            tx.send(post_to_person(8, "Is the plan ready?")).unwrap();
            let quiet = web.until(|s| s.starts_with(QUESTION));
            assert!(quiet.ends_with(":working=0:waiting=0:quiet=1\x1b\\"), "{quiet:?}");
            // the event's number is the page's only
            let (shared, event) = quiet.strip_suffix(":working=0:waiting=0:quiet=1\x1b\\").unwrap().rsplit_once(":event=").unwrap();
            assert!(event.parse::<u64>().unwrap() > 0);
            assert_eq!(tern.until(|s| s.starts_with(QUESTION)), format!("{shared}\x1b\\"));
            web.event(json!({"ev":"action","sf":"s1","id":"dock.line.bar.extras.spend","act":"click"}));
            assert_eq!(web.until(|s| s.starts_with(QUESTION)), quiet.replace(":quiet=1", ""));
            tern.send("/quit");
        })
        .inspect_err(|_| {
            let _ = tx.send(Ev::KeyReadFailed(io::Error::other("quiet status test failed")));
        })
    });
    app.run_tsp_screens(Some(session), Some(inbox), rx, &mut Some(server), &mut false, None).unwrap();
    driver.join().unwrap().unwrap();
}

/// A one-time record (all work finished) goes to the tab connected then,
/// quiet as the status is while the person works in Tern.
#[test]
fn a_finished_record_goes_once_to_the_connected_tab() {
    let mut app = app();
    let inbox = WebScreenInbox::default();
    let (mut browser, events) = browser(&inbox);
    let done = "\x1b]7501;state=done:app=collab:msg=QWxs\x1b\\";
    browser.once(done, false);
    let (tab, terminal, wake) = Tab::new("collab-web", 8, 70);
    assert!(inbox.attach(inbox.reserve(), Box::new(terminal), wake));
    wake_loop(&mut browser, &mut app, &events, |b, _| b.wants_ticks());
    let (mut status, mut scratch) = (String::new(), crate::app::startup::StatusMsg::default());
    app.program_status(&mut status, &mut scratch);
    browser.status(&mut app, &status, false);
    assert_eq!(tab.until(|s| s.starts_with("\x1b]7501;")), "\x1b]7501;state=idle:app=collab:working=0:waiting=0\x1b\\");
    app.agents[0].compacting = true;
    app.program_status(&mut status, &mut scratch);
    browser.status(&mut app, &status, false);
    assert_eq!(tab.until(|s| s.starts_with("\x1b]7501;")), "\x1b]7501;state=idle:app=collab:working=1:waiting=0\x1b\\");
    app.agents[0].removed = true;
    browser.status(&mut app, &status, false);
    assert_eq!(tab.until(|s| s.starts_with("\x1b]7501;")), "\x1b]7501;state=idle:app=collab:working=0:waiting=0\x1b\\");
    browser.once(done, false);
    assert_eq!(tab.until(|s| s.starts_with("\x1b]7501;")), done);
    // nothing pressed in the tab: Tern shown, the person is there
    assert!(browser.quiet(true, None) && !browser.quiet(false, None));
    browser.once(done, browser.quiet(true, None));
    assert_eq!(tab.until(|s| s.starts_with("\x1b]7501;")), "\x1b]7501;state=done:app=collab:msg=QWxs:quiet=1\x1b\\");
}

#[test]
fn web_status_sends_a_count_only_change_and_fits_with_a_long_title() {
    use crate::app::{AskState, Kind, startup::StatusMsg};

    let mut app = app();
    let inbox = WebScreenInbox::default();
    let (mut browser, events) = browser(&inbox);
    let (tab, terminal, wake) = Tab::new("collab-web", 8, 70);
    assert!(inbox.attach(inbox.reserve(), Box::new(terminal), wake));
    wake_loop(&mut browser, &mut app, &events, |b, _| b.wants_ticks());
    app.opts.name = Some("name".repeat(1024));
    let first = app.entry("lark", None, Kind::Ask(AskState::Pending), "run? ".repeat(1024), String::new());
    app.asks.extend(std::iter::repeat_n(first, 100));
    let (mut record, mut scratch) = (String::new(), StatusMsg::default());
    app.program_status(&mut record, &mut scratch);
    assert!(record.len() > 2048);
    browser.status(&mut app, &record, true);
    let max = tab.until(|s| s.starts_with("\x1b]7501;"));
    assert!(max.len() <= 2048 && max.contains(":msg=") && !max.contains(":title="));
    assert!(max.ends_with(":waiting=99:quiet=1\x1b\\"));
    app.asks.truncate(2);
    browser.status(&mut app, &record, true);
    assert_eq!(tab.until(|s| s.starts_with("\x1b]7501;")), max.replace(":waiting=99", ":waiting=2"));
    app.asks.pop_back();
    browser.status(&mut app, &record, true);
    assert_eq!(tab.until(|s| s.starts_with("\x1b]7501;")), max.replace(":waiting=99", ":waiting=1"));
}

#[test]
fn the_loop_processes_group_events_even_with_neither_screen() {
    let mut app = app();
    let (hub, server) = crate::runtime::server::start(&app.paths).unwrap();
    app.hub = hub;
    let (tx, rx) = mpsc::channel();
    tx.send(Ev::Paste("headless input".into())).unwrap();
    tx.send(Ev::KeyReadFailed(io::Error::other("stop the fixture"))).unwrap();
    app.run_tsp_screens(None, None, rx, &mut Some(server), &mut false, None).unwrap();
    assert_eq!(app.input.text(), "headless input");
    assert!(app.quit);
}

#[test]
#[ignore = "measure on a quiet core"]
fn tern_browser_frame_cost() {
    use std::sync::atomic::Ordering::Relaxed;

    let mut app = app();
    app.tern = true;
    app.entry("alice", None, crate::app::Kind::Text, "Before hiding the pane".into(), String::new());
    let (tern, terminal, _) = Tab::new("tern", 100_000, 100);
    let mut session = Session::with_terminal(terminal, super::super::options().record(None)).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::inline().title("collab")).unwrap();
    let mut second = std::env::var_os("COLLAB_MEASURE_WEB").map(|_| {
        let (tab, terminal, wake) = Tab::new("collab-web", 100_000, 100);
        let inbox = WebScreenInbox::default();
        let (mut browser, events) = browser(&inbox);
        assert!(inbox.attach(inbox.reserve(), Box::new(terminal), wake));
        wake_loop(&mut browser, &mut app, &events, |b, _| b.wants_ticks());
        (tab, browser, events)
    });
    let count: usize = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for i in 0..count {
        app.input.edit(0, usize::from(i > 0), if i % 2 == 0 { "a" } else { "b" }, 1);
        let now = Instant::now();
        session.render(sf, app.local_tern_view(None, now)).unwrap();
        tern.frame_with(EDITOR);
        if let Some((tab, browser, events)) = &mut second {
            assert!(browser.draw(&mut app, true, now));
            tab.frame_with(EDITOR);
            wake_loop(browser, &mut app, events, |b, _| b.wants_ticks());
        }
    }
    let elapsed = start.elapsed();
    println!("COLLAB_BENCH {} {} {}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes, elapsed.as_nanos());
}

/// One key of the page from its bytes to the frame that shows it. A program
/// that numbers inputs gets the key as the page sends it then; with
/// `COLLAB_MEASURE_PLAIN` it gets the key alone, as from an older page.
#[test]
#[ignore = "measure on a quiet core"]
fn browser_typed_key_cost() {
    use std::sync::atomic::Ordering::Relaxed;

    let mut app = app();
    let inbox = WebScreenInbox::default();
    let (mut browser, events) = browser(&inbox);
    let (tab, terminal, wake) = Tab::new("collab-web", 100_000, 100);
    assert!(inbox.attach(inbox.reserve(), Box::new(terminal), wake));
    wake_loop(&mut browser, &mut app, &events, |b, _| b.wants_ticks());
    assert!(browser.draw(&mut app, true, Instant::now()));
    let numbered = tab.frame_with(EDITOR).to_string().contains(r#""typed":0"#) && std::env::var_os("COLLAB_MEASURE_PLAIN").is_none();
    let (mut sent, mut answered) = (0, 0);
    let count: usize = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for i in 1..=count {
        // two letters in turn, each after a deletion, so the text does not grow
        let key = if i % 2 == 0 { "\u{7f}" } else { "a" };
        let (packet, shown) = if numbered {
            (format!("\x1b_tsp;e;{{\"ev\":\"typing\"}}\x1b\\{key}\x1b_tsp;e;{{\"ev\":\"typed\",\"n\":{i}}}\x1b\\"), format!(r#""typed":{i}"#))
        } else {
            (key.to_owned(), r#""ed""#.to_owned())
        };
        sent += packet.len();
        tab.input.send(Some(packet.into_bytes())).unwrap();
        wake_loop(&mut browser, &mut app, &events, |b, app| b.wants_ticks() && app.input.is_empty() == (i % 2 == 0) && (!numbered || b.dirty));
        assert!(browser.draw(&mut app, true, Instant::now()));
        answered += tab.until(|s| s.starts_with("\x1b_tsp;f;") && (s.contains(&shown) || !numbered)).len();
    }
    let elapsed = start.elapsed();
    println!("wire bytes: {sent} to the program, {answered} back, {count} keys");
    println!("COLLAB_BENCH {} {} {}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes, elapsed.as_nanos());
}

/// Build the Web frame for one working member and one shell, with the job card closed.
#[test]
#[ignore = "measure on a quiet core"]
fn web_background_frame_cost() {
    use crate::app::AgentEvent;
    use std::sync::atomic::Ordering::Relaxed;
    use tern_sdk::reconcile::Doc;

    let mut app = App::offline(&["alice"]);
    let now = Instant::now();
    app.agents[0].harness = crate::harness::Kind::Claude;
    app.agents[0].status = crate::agents::Status::Working;
    app.agents[0].since = Some(now);
    app.entry("alice", None, crate::app::Kind::Text, "Check the export".into(), String::new());
    app.agent_event(0, AgentEvent::Jobs(vec![("job".into(), "Run the export checks".into())]));
    app.agents[0].jobs[0].show_progress = true;
    let frame = || Doc::from_view(app.view_for_web(None, now, &[])).unwrap();
    std::hint::black_box(frame());
    let count: usize = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..count {
        std::hint::black_box(frame());
    }
    let elapsed = start.elapsed().as_nanos();
    println!("COLLAB_BENCH {} {} {elapsed}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
}

/// What a loop pays for the tab's status when it did not change: the
/// compare in `Browser::status`; with `COLLAB_MEASURE_PROGRAM` also
/// `program_status`, which a loop with no Tern now runs for the tab.
#[test]
#[ignore = "measure on a quiet core"]
fn web_status_cost() {
    use std::sync::atomic::Ordering::Relaxed;

    let mut app = app();
    for (id, body) in [(7, "@robin the **lexer** is done"), (8, "@robin re #7 (\"the lexer\"): and `parse` too")] {
        let i = app.entry("lark", None, crate::app::Kind::Post { to_me: true }, format!("[answer] {body}"), body.into());
        app.entries[i].post = id;
        app.unread.push(i);
    }
    let inbox = WebScreenInbox::default();
    let (mut browser, events) = browser(&inbox);
    let (tab, terminal, wake) = Tab::new("collab-web", 8, 100);
    assert!(inbox.attach(inbox.reserve(), Box::new(terminal), wake));
    wake_loop(&mut browser, &mut app, &events, |b, _| b.wants_ticks());
    let program = std::env::var_os("COLLAB_MEASURE_PROGRAM").is_some();
    let (mut status, mut scratch) = (String::new(), crate::app::startup::StatusMsg::default());
    app.program_status(&mut status, &mut scratch);
    browser.status(&mut app, &status, false);
    tab.until(|s| s.starts_with(QUESTION));
    let count: usize = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..count {
        if program {
            app.program_status(&mut status, &mut scratch);
        }
        browser.status(&mut app, std::hint::black_box(&status), false);
    }
    let elapsed = start.elapsed();
    println!("COLLAB_BENCH {} {} {}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes, elapsed.as_nanos());
}

/// One browser key handed to the loop through a queue with room: the cost
/// every typed character pays in `Drive::notice`.
#[test]
#[ignore = "measure on a quiet core"]
fn browser_key_notice_cost() {
    use std::sync::atomic::Ordering::Relaxed;

    let inbox = WebScreenInbox::default();
    let generation = inbox.reserve();
    let (send, notices) = mpsc::sync_channel(32);
    let (_commands, receive) = mpsc::sync_channel(16);
    let notify: Wake = Arc::new(|| {});
    let drive = Drive { inbox, generation, control: Arc::default(), notify, send, receive };
    let count: usize = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
    let key = tern_sdk::keys::Key { name: "a".into(), text: Some("a".into()), ..Default::default() };
    let mut keys: Vec<_> = (0..count).map(|_| Notice::Input { input: Box::new(Input::Key(key.clone())), cols: 0, cell_width: None, acked: None }).collect();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for notice in keys.drain(..) {
        assert!(drive.notice(notice));
        drop(notices.try_recv().unwrap());
    }
    let elapsed = start.elapsed();
    println!("COLLAB_BENCH {} {} {}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes, elapsed.as_nanos());
}

#[test]
#[ignore = "measure a 60-conversation inbox frame on a quiet core"]
fn web_inbox_rows_frame_cost() {
    use crate::app::{Kind, tsp::Panel};
    use std::sync::atomic::Ordering::Relaxed;
    use tern_sdk::{reconcile::Doc, wire};

    let mut app = App::offline(&["cedar", "finch"]);
    app.tern = true;
    for post in 1..=60 {
        let author = if post % 2 == 0 { "cedar" } else { "finch" };
        let body = format!("@robin Compare report {post} with the morning export and note the differences.");
        let i = app.entry(author, None, Kind::Post { to_me: true }, format!("[answer] {body}"), body);
        app.entries[i].post = post;
        app.entries[i].at = "09:16:00".into();
        if post % 2 == 0 {
            app.unread.push(i);
        }
        if post % 5 == 0 {
            let body = format!("@{author} re://{post} I have the report.");
            let reply = app.entry("robin", None, Kind::Mine, body.clone(), body);
            app.entries[reply].post = post + 100;
            app.entries[reply].at = "09:17:00".into();
        }
    }
    assert_eq!(app.inbox().len(), 60);
    let now = Instant::now();
    let encode = |before: Doc, after: Doc| {
        let frame = wire::Frame { sf: "s1".into(), s: 2, ops: before.ops(&after, "s1") };
        wire::encode("f", &[], &serde_json::to_vec(&frame).unwrap(), 65536, "1")
    };
    let tern_before = Doc::from_view(app.view_for_tern(None, now)).unwrap();
    app.panel = Some((Panel::Inbox, 0));
    let tern = encode(tern_before, Doc::from_view(app.view_for_tern(None, now)).unwrap());
    app.surface.browser = true;
    app.panel = None;
    let web_before = Doc::from_view(app.view_for_web(None, now, &[])).unwrap();
    app.panel = Some((Panel::Inbox, 0));
    let frame = || Doc::from_view(app.view_for_web(None, now, &[])).unwrap();
    let web = encode(web_before, frame());
    if let Some(dir) = paper_kite_dir() {
        std::fs::write(dir.join(format!("inbox-web-{}.tsp", web.len())), &web).unwrap();
        std::fs::write(dir.join(format!("inbox-tern-{}.tsp", web.len())), tern).unwrap();
    }
    let count: usize = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..count {
        std::hint::black_box(frame());
    }
    println!("COLLAB_BENCH {} {} {}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes, start.elapsed().as_nanos());
}
