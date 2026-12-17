//! Record a private, in-memory group through the SDK recorder.

use super::*;
use crate::runtime::hub::Posted;
use crate::store::{About, PlanStep};
use crate::tui::agents::PartialCall;
use serde_json::{Value, json};

#[path = "web_day.rs"]
mod day;

pub(super) const HELLO: &[u8] = b"\x1b_tsp;r;{\"r\":\"hello\",\"v\":1,\"term\":\"tern\",\"apc\":65536,\"credits\":1000,\"cols\":100}\x1b\\";
pub(super) use day::record_day;

fn plan(app: &mut App, id: i64, body: &str) {
    app.posted(Posted { id, author: "fixture-writer".into(), kind: "plan".into(), body: body.into(), mentions: vec![], about: About::default() });
    app.posted(Posted {
        id: id + 1,
        author: crate::runtime::hub::SYSTEM.into(),
        kind: "review".into(),
        body: format!("@fixture-writer's plan #{id} waits for your approval"),
        mentions: vec![],
        about: About { step: Some(crate::runtime::server::PLAN_WAITS.into()), ..About::default() },
    });
}

fn rows(app: &mut App, range: std::ops::Range<usize>) {
    for i in range {
        let author = if i % 2 == 0 { "fixture-writer" } else { "fixture-reviewer" };
        let index = app.entry(author, None, Kind::Text, format!("Fixture row {i}"), String::new());
        app.entries[index].at = "12:00:00".into();
    }
}

fn record(path: &std::path::Path, long: bool) {
    let peer = Rc::new(RefCell::new(Peer { input: [HELLO.to_vec()].into(), ..Peer::default() }));
    let (tx, _rx) = mpsc::sync_channel(0);
    let mut s = Session::with_terminal(Fake(peer, tx, None), options().version("fixture").record(Some(path.into()))).unwrap().unwrap();
    let sf = s.open(SurfaceOptions::screen()).unwrap();
    let mut app = App::offline(&["fixture-writer", "fixture-reviewer"]);
    app.tern = true;
    let draw = |s: &mut Session<Msg>, app: &mut App| {
        for row in &mut app.entries {
            row.at = "12:00:00".into();
        }
        let view = app.view();
        let view = if long { view } else { View::new().main(view.regions()[0].unwrap().clone()) };
        s.render(sf, view).unwrap();
    };

    if long {
        rows(&mut app, 0..30);
    }
    plan(&mut app, 1, "First fixture plan");
    draw(&mut s, &mut app);
    if long {
        s.focus(sf, Some(EDITOR)).unwrap();
    }

    app.show_closed_plan(1, PlanStep::Replaced(3));
    plan(&mut app, 3, "Replacement fixture plan");
    draw(&mut s, &mut app);

    let mut call = PartialCall::new("Write");
    assert!(call.feed(r#"{"file_path":"fixture.txt","content":"Türkçe 😀"#));
    app.agent_event(0, call.preview("fixture-write", "Write".into(), true));
    draw(&mut s, &mut app);
    assert!(call.feed(r#"\nSecond line: ölçüm 🧪"#));
    app.agent_event(0, call.preview("fixture-write", "Write".into(), false));
    draw(&mut s, &mut app);

    if long {
        for first in (30..530).step_by(50) {
            rows(&mut app, first..first + 50);
            draw(&mut s, &mut app);
        }
        assert_eq!(app.tern_drawn(false).count(), 300);
    }
    s.close_surface(sf, false).unwrap();
    s.close().unwrap();
}

fn validate(log: &str, long: bool) {
    let messages: Vec<Value> = log.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(messages[0]["verb"], "q");
    assert_eq!(messages[0]["body"]["app"], "collab");
    let reply = messages.iter().find(|message| message["verb"] == "r").unwrap();
    assert_eq!(reply["body"], json!({"r":"hello","v":1,"term":"tern","apc":65536,"credits":1000,"cols":100}));
    assert_eq!(messages[0]["body"], json!({"q":"hello","v":[1],"app":"collab","ver":"fixture","features":["send","edit"]}));
    for private in ["/home/", "/Users/", "/tmp/"] {
        assert!(!log.contains(private), "fixture contains a local path: {private}");
    }
    let frames: Vec<&Value> = messages.iter().filter(|message| message["verb"] == "f").map(|message| &message["body"]).collect();
    assert!(frames.iter().enumerate().all(|(index, frame)| frame["s"] == index as u64 + 1));
    let frames_json = frames.iter().map(ToString::to_string).collect::<Vec<_>>();
    assert!(frames_json[0].contains("First fixture plan"));
    let ops = || frames.iter().flat_map(|frame| frame["ops"].as_array().unwrap());
    let old = if long { 30 } else { 0 };
    let new = old + 2;
    let replacement = frames[if long { 2 } else { 1 }]["ops"].as_array().unwrap();
    assert!(frames_json[0].contains(&format!("main.{old}.plan.approve{old}")));
    assert!(replacement.iter().any(|op| op[0] == "del" && op[1] == format!("main.{old}.plan")));
    assert_eq!(ops().filter(|op| op[0] == "add" && op.to_string().contains(&format!("main.{new}.plan.approve{new}"))).count(), 1);
    assert!(ops().any(|op| op[0] == "text" && op[1].as_str().unwrap().ends_with(".live-code") && op[2] == "append" && op[3] == "\nSecond line: ölçüm 🧪"));
    if long {
        for row in [0, 299, 529] {
            assert!(log.contains(&format!("Fixture row {row}\"")), "row {row} was not recorded");
        }
        let removes_first_row = |frame: &&Value| frame["ops"].as_array().unwrap().iter().any(|op| op[0] == "del" && op[1] == "main.0");
        assert_eq!(frames.iter().find(|frame| removes_first_row(frame)).unwrap()["s"], 11);
    }
    assert!(messages.iter().any(|message| message["verb"] == "x"));
}

fn freeze_clocks(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                if matches!(key.as_str(), "at" | "age" | "took") && value.is_number() {
                    *value = json!(0);
                } else {
                    freeze_clocks(value);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(freeze_clocks),
        _ => {}
    }
}

#[test]
fn sdk_web_fixture_covers_streaming_plan_and_window() {
    let temp = tempfile::tempdir().unwrap();
    for (name, long) in [("transcript.jsonl", true), ("short.jsonl", false)] {
        let path = temp.path().join(name);
        record(&path, long);
        let log = std::fs::read_to_string(path).unwrap();
        validate(&log, long);
        // A developer may keep a fresh recording outside the checkout.
        if let Some(dir) = std::env::var_os("COLLAB_WEB_FIXTURE_DIR") {
            let dir = std::path::PathBuf::from(dir).canonicalize().unwrap();
            assert!(dir.starts_with(std::env::temp_dir().canonicalize().unwrap()));
            let mut fixture = String::new();
            for (index, line) in log.lines().enumerate() {
                use std::fmt::Write as _;
                let mut message: Value = serde_json::from_str(line).unwrap();
                message["t"] = json!(index * 100);
                freeze_clocks(&mut message["body"]);
                writeln!(fixture, "{message}").unwrap();
            }
            std::fs::write(dir.join(name), fixture).unwrap();
        }
    }
}

#[test]
fn checked_in_web_fixture_has_only_fake_data() {
    validate(include_str!("../../../../web/fixtures/short.jsonl"), false);
}
