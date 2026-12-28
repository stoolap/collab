use super::*;
use crate::app::{AgentEvent, COMMANDS};

const STOP_REPLY: &str = "/stop @name or /stop @all";
const AMBIENT: &str = "Automatic notice on the tool step";

fn scene() -> App {
    let mut app = App::offline(&["finch"]);
    app.tern = true;
    app.agent_event(0, AgentEvent::ToolUse { id: "one".into(), name: "Read".into(), input: json!({"file_path":"report.txt"}) });
    app.agent_event(0, AgentEvent::ToolResult { id: "one".into(), is_error: false, text: "Report ready".into() });
    app.info(AMBIENT.into());
    app.recap(false);
    app.submit("/stop");
    app.submit("/recap");
    app.entry("finch", Some(0), Kind::Text, "The review is ready.".into(), String::new());
    app
}

#[test]
fn commands_that_answer_in_the_stream_mark_their_reply() {
    for &(usage, _) in COMMANDS {
        let cmd = usage.split_whitespace().next().unwrap();
        let (input, topic) = match cmd {
            // Panel, exit, or asynchronous setup; no immediate stream reply.
            "/help" | "/status" | "/copy" | "/check" | "/quit" | "/usage" | "/tape" => continue,
            // The structured usage card has its own test.
            "/uses" => continue,
            "/recap" => (cmd, "command-recap"),
            "/clear" => ("/clear @missing", "command-reply"),
            "/task" => ("/task at 99:99 Never scheduled", "command-reply"),
            "/vote" => ("/vote not-a-vote", "command-reply"),
            "/context" => ("/context @missing", "command-reply"),
            "/model" => ("/model @missing", "command-reply"),
            "/effort" => ("/effort @missing", "command-reply"),
            "/fast" => ("/fast @missing", "command-reply"),
            "/ultrafast" => ("/ultrafast @missing", "command-reply"),
            "/role" => ("/role @missing", "command-reply"),
            "/rewind" => ("/rewind @missing", "command-reply"),
            "/kill" => ("/kill @missing", "command-reply"),
            "/export" => ("/export not-a-task", "command-reply"),
            "/spawn" => ("/spawn finch", "command-reply"),
            "/browser-sites" => (cmd, "command-reply"),
            "/login" | "/stop" | "/assign" | "/poll" | "/review" | "/plan-delegate" | "/keep" | "/merge" | "/compact" | "/btw" | "/logout" | "/rename"
            | "/restart" | "/pause" | "/resume" | "/web" | "/task-edit" | "/task-drop" | "/task-reopen" | "/task-wait" | "/quick" => (cmd, "command-reply"),
            _ => panic!("classify the stream response for {cmd}"),
        };
        let mut app = App::offline(&["finch"]);
        app.tern = true;
        app.building = true;
        let before = app.entries.len();
        app.submit(input);
        assert_eq!(app.entries.len(), before + 1, "{input}");
        assert_eq!(app.entries[before].topic, topic, "{input}");
    }
}

#[test]
fn command_replies_stay_separate_from_notices_after_replay() {
    let dir = tempfile::tempdir().unwrap();
    let mut before = scene();
    before.paths.data = dir.path().into();
    before.keep().unwrap();

    let mut app = App::offline(&["finch"]);
    app.tern = true;
    app.paths.data = dir.path().into();
    assert!(app.replay());
    let now = Instant::now();
    for browser in [false, true] {
        app.surface.browser = browser;
        let view = if browser { app.view_for_web(None, now, &[]) } else { app.view_for_tern(None, now) };
        let main = view.regions()[0].unwrap();
        for (topic, text, standalone) in [("command-reply", STOP_REPLY, true), ("command-recap", "", true), ("", AMBIENT, false), ("recap", "", false)] {
            let entry = app.entries.iter().find(|e| e.topic == topic && (text.is_empty() || e.text == text)).unwrap();
            let key = json!(entry.serial);
            let node = main.child_nodes().iter().find(|node| node.props().get("key") == Some(&key)).unwrap();
            assert!(node.to_json().to_string().contains(&entry.text));
            if standalone {
                assert!(node.props().get("chatPart").is_none());
            } else {
                assert_eq!(node.props().get("chatPart"), Some(&json!("notice")));
            }
        }
    }
}

#[test]
#[ignore = "export the same closed tool scene for Tern and Chromium screenshots"]
fn command_reply_capture() {
    let out = Path::new(&std::env::var_os("COLLAB_COMMAND_REPLY_SHOTS").unwrap()).canonicalize().unwrap();
    let temp = std::env::temp_dir().canonicalize().unwrap();
    assert!(out.starts_with(&temp) && out != temp);
    let mut app = scene();
    record(&out.join("tern-command-reply.jsonl"), &mut app);
    app.surface.browser = true;
    record_view(&out.join("web-command-reply.jsonl"), SurfaceOptions::inline(), app.view_for_web(None, Instant::now(), &[]));
}

#[test]
#[ignore = "capture task command replies outside the worktree"]
fn task_command_reply_capture() {
    let out = Path::new(&std::env::var_os("COLLAB_COMMAND_REPLY_SHOTS").unwrap()).canonicalize().unwrap();
    let temp = std::env::temp_dir().canonicalize().unwrap();
    assert!(out.starts_with(&temp) && out != temp);
    let mut app = App::offline(&["finch"]);
    app.tern = true;
    app.submit("/task Check the parser");
    app.submit("/task-edit 1 Check the parser's error paths");
    app.submit("/task-drop 1 Covered by the parser tests");
    app.submit("/task-reopen 1 Add a case for empty input");
    record(&out.join("tern-task-reply.jsonl"), &mut app);
    app.surface.browser = true;
    record_view(&out.join("web-task-reply.jsonl"), SurfaceOptions::inline(), app.view_for_web(None, Instant::now(), &[]));
}
