use super::*;
use crate::runtime::hub::Pays;

#[cfg(target_os = "linux")]
mod browser_shots;
mod foreign;
mod outside;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod say_origin;

#[test]
fn a_database_lock_retry_stops_and_retention_keeps_its_diagnostic() {
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::new(temp.path().to_owned(), temp.path().join("sock"));
    // The engine can reuse a database opened in this process. A separate
    // file handle models the OS lock that a legacy process still holds.
    let db = paths.data.join("db");
    std::fs::create_dir_all(&db).unwrap();
    let legacy = OpenOptions::new().write(true).create_new(true).open(db.join("db.lock")).unwrap();
    legacy.try_lock().unwrap();
    let polls = std::cell::Cell::new(0);
    let Err(error) = open_stoppable(&paths, || {
        polls.set(polls.get() + 1);
        polls.get() == 2
    }) else {
        panic!("opened a locked database")
    };
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    let retention = OpenOptions::new().write(true).create_new(true).open(paths.data.join(RETENTION_LOCK)).unwrap();
    retention.try_lock().unwrap();
    let Err(error) = start(&paths) else { panic!("started during retention") };
    assert_eq!(error.to_string(), retention_in_progress(&paths).to_string());
    assert!(!paths.data.join("root").exists());
    drop((legacy, retention));
    start(&paths).unwrap().1.close().unwrap();
}

/// A stop before a new project's database is made, and one while it is
/// made, end the start with no database; the next start makes it.
#[test]
fn a_stopped_start_makes_no_new_database() {
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::new(temp.path().to_owned(), temp.path().join("sock"));
    let (db, new) = (paths.data.join("db"), paths.data.join("db.new"));
    let stop = AtomicBool::new(true);
    let door = Door::new(&paths, ProjectOwner::acquire(&paths).unwrap()).unwrap();
    let Err(error) = start_behind(&paths, door, Some(&stop)) else { panic!("a stopped start goes on") };
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    assert!(!db.exists() && !new.exists());

    let error = store::create(&paths.data, || new.exists()).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    assert!(!db.exists() && !new.exists());
    assert!(!std::fs::read_to_string(paths.data.join("collab.log")).unwrap().contains("slow way"));

    start(&paths).unwrap().1.close().unwrap();
    assert!(db.exists());
}

#[test]
fn browser_sessions_keep_their_calls_and_do_not_repeat_an_interrupted_step() {
    use serde_json::json;
    if !crate::browser::available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::new(temp.path().to_owned(), temp.path().join("sock"));
    std::fs::write(temp.path().join("fixture.html"), "<title>Browser fixture</title>").unwrap();
    let stop = AtomicBool::new(false);
    let invoke = |member: &mut Local, id: &str, input: serde_json::Value| {
        let input = serde_json::value::to_raw_value(&input).unwrap();
        member.call("browser", Some(&input), id, &stop)
    };
    let open = json!({"steps":[{"op":"open","file":"fixture.html"}]});
    let eval = json!({"steps":[{"op":"eval","js":"document.title"}]});
    let (hub, server) = start(&paths).unwrap();
    let mut member = Local::join(hub.clone(), &paths, "alice").unwrap();
    let plan = crate::platform::paths::planning_file(&paths.data, "alice");
    std::fs::create_dir_all(plan.parent().unwrap()).unwrap();
    std::fs::write(&plan, "").unwrap();
    let rejected = invoke(&mut member, "plan-eval", json!({"steps":[open["steps"][0],eval["steps"][0]]}));
    assert!(rejected.1 && rejected.0.contains("No browser step ran"), "{rejected:?}");
    for action in
        [json!({"op":"click","target":1}), json!({"op":"type","target":1,"text":"no"}), json!({"op":"key","key":"Enter"}), json!({"op":"hover","target":1})]
    {
        let rejected = invoke(&mut member, "plan-action", json!({"steps":[open["steps"][0],action]}));
        assert!(rejected.1 && rejected.0.contains("No browser step ran"), "{rejected:?}");
    }
    let journal = crate::store::mcp_calls("alice");
    assert!(!hub.read(|s| s.browser_called(&journal)).unwrap());
    let opened = invoke(&mut member, "plan-open", open.clone());
    assert!(!opened.1 && opened.0.contains("Browser fixture"), "{opened:?}");
    let read = invoke(&mut member, "plan-read", json!({"steps":[{"op":"read"}]}));
    assert!(!read.1 && read.0.contains("Browser fixture"), "{read:?}");
    std::fs::remove_file(plan).unwrap();
    assert_eq!(invoke(&mut member, "plan-open", open), opened);
    hub.write(|s| s.call_started(&journal, "browser:cut", "browser")).unwrap();
    drop(member);
    server.close().unwrap();

    let (hub, server) = start(&paths).unwrap();
    let mut member = Local::join(hub, &paths, "alice").unwrap();
    let cut = invoke(&mut member, "cut", eval.clone());
    assert!(cut.1 && cut.0.contains("did not repeat"), "{cut:?}");
    let next = invoke(&mut member, "next", eval);
    assert!(!next.1 && next.0.contains("previous pages are gone") && !next.0.contains("Browser fixture"), "{next:?}");
    drop(member);
    server.close().unwrap();
}

#[test]
fn browser_long_output_keeps_the_interrupted_step_and_boundary_denials() {
    use serde_json::{json, value::to_raw_value};
    use std::net::{Ipv4Addr, TcpListener};
    use std::thread;
    use std::time::Instant;
    if !crate::browser::available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::new(temp.path().to_owned(), temp.path().join("sock"));
    std::fs::write(temp.path().join("fixture.html"), "<title>Browser fixture</title>").unwrap();
    std::fs::write(temp.path().join("hidden.txt"), "Hidden fixture").unwrap();
    let (hub, server) = start(&paths).unwrap();
    std::fs::write(paths.data.join(crate::rules::FILE), "Read | hidden.txt | Fixture read denied.\n").unwrap();
    let mut member = Local::join(hub, &paths, "alice").unwrap();
    let stop = AtomicBool::new(false);
    let open = to_raw_value(&json!({"steps":[{"op":"open","file":"fixture.html"}]})).unwrap();
    let opened = member.call("browser", Some(&open), "open", &stop);
    assert!(!opened.1 && opened.0.contains("Browser fixture"), "{opened:?}");

    let effect = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    effect.set_nonblocking(true).unwrap();
    let js = format!(
        "(async () => {{ await fetch('hidden.txt'); await fetch('http://report-block.invalid/', {{mode:'no-cors'}}).catch(() => {{}}); await fetch('http://{}/effect', {{mode:'no-cors'}}); }})()",
        effect.local_addr().unwrap(),
    );
    let call = to_raw_value(&json!({"steps":[{"op":"eval","js":"'🙂'.repeat(3500)"},{"op":"eval","js":js}]})).unwrap();
    let (text, failed) = thread::scope(|scope| {
        let observed = scope.spawn(|| {
            let until = Instant::now() + Duration::from_secs(5);
            loop {
                if let Ok((socket, _)) = effect.accept() {
                    stop.store(true, Ordering::Release);
                    return Some(socket);
                }
                if Instant::now() >= until {
                    stop.store(true, Ordering::Release);
                    return None;
                }
                thread::sleep(Duration::from_millis(5));
            }
        });
        let answer = member.call("browser", Some(&call), "long", &stop);
        assert!(observed.join().unwrap().is_some(), "The effect did not reach the local listener.");
        answer
    });
    assert!(failed && text.len() <= 12_000 && text.starts_with("1. eval: 🙂") && text.contains("[Output cut"));
    assert!(text.contains("2. eval: The step may have taken effect. Collab did not repeat it.\nThe person stopped the call."));
    assert!(text.contains("Blocked: report-block.invalid:80"));
    assert!(text.lines().any(|line| line.starts_with("File rule: ") && line.contains("hidden.txt: Fixture read denied.")));
    stop.store(false, Ordering::Release);
    assert_eq!(member.call("browser", Some(&call), "long", &stop), (text, failed));
    drop(member);
    server.close().unwrap();
}

/// Longer than a whole `browser` call may take. On a busy computer each browser
/// start takes seconds, and a process's first call starts two: one for the
/// WebRTC check.
const BROWSER_REPLY: Duration = Duration::from_secs(65);

#[test]
fn browser_dispatches_on_the_new_claude_and_acp_tool_lists_only() {
    use serde_json::{Value, json};
    if !crate::browser::available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::new(temp.path().to_owned(), temp.path().join("sock"));
    let (hub, server) = start(&paths).unwrap();
    for member in ["bob", "bea", "bo"] {
        hub.write(|s| s.save_session(member, "fixture-session", None)).unwrap();
    }
    let claude = json!({"claudecode/toolUseId":"toolu_fixture"});
    let acp = json!({"antigravity.google/conversation_id":"fixture-session","antigravity.google/root_conversation_id":"fixture-session"});
    for (member, mode, meta, offered, allowed) in [
        ("ann", "managed browser", &claude, true, true),
        ("amy", "managed interact", &claude, true, true),
        ("ava", "managed visual", &claude, true, true),
        ("sia", "managed site", &claude, true, true),
        ("bob", "acp browser", &acp, true, true),
        ("bea", "acp interact", &acp, true, true),
        ("bo", "acp interact-site", &acp, true, true),
        ("old", "managed quick", &claude, false, false),
        ("aside", "btw browser", &claude, true, false),
        ("apart", "btw interact", &claude, true, false),
        ("alone", "btw visual", &claude, true, false),
    ] {
        let socket = ipc::connect(&paths.sock).unwrap();
        ipc::read_timeout(&socket, Some(BROWSER_REPLY)).unwrap();
        let mut tx = ipc::clone(&socket).unwrap();
        writeln!(tx, "collab-hello {member} {mode}").unwrap();
        let mut rx = BufReader::new(socket);
        let mut request = |id, method, params| {
            writeln!(tx, "{}", json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})).unwrap();
            let mut line = String::new();
            rx.read_line(&mut line).unwrap();
            let reply: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(reply["id"], id);
            reply
        };
        let list = request(1, "tools/list", json!({}));
        let tools = list["result"]["tools"].as_array().unwrap();
        let browser = tools.iter().find(|tool| tool["name"] == "browser");
        assert_eq!(browser.is_some(), offered, "{mode}");
        let visual = mode.ends_with(" visual") || mode.ends_with(" site");
        let sites = mode.ends_with(" site") || mode.ends_with(" interact-site");
        let properties = browser.map(|tool| &tool["inputSchema"]["properties"]["steps"]["items"]["properties"]);
        assert_eq!(properties.is_some_and(|p| p["target"].is_object()), mode.ends_with(" interact") || visual || sites, "{mode}");
        assert_eq!(properties.is_some_and(|p| p["full"].is_object()), visual, "{mode}");
        assert_eq!(browser.is_some_and(|spec| spec["description"].as_str().unwrap().contains("site by approval")), sites, "{mode}");
        if allowed {
            let mut steps = vec![json!({"op":"eval","js":"document.title = 'Must not run'"}), json!({"op":"shot"})];
            let reason = if visual {
                steps.push(json!({"op":"shot"}));
                "Give at most one shot"
            } else if mode.starts_with("acp ") {
                "no verified image path"
            } else {
                "no shot step"
            };
            let response = request(2, "tools/call", json!({"name":"browser","arguments":{"steps":steps},"_meta":meta}));
            assert_eq!(response["result"]["isError"], true, "{mode}: {response}");
            let text = response["result"]["content"][0]["text"].as_str().unwrap();
            assert!(text.contains(reason) && text.contains("No step ran."), "{mode}: {text}");
            assert!(hub.personal_mcp.browser.process(member).is_none(), "{mode}");
        }
        let response = request(3, "tools/call", json!({"name":"browser","arguments":{"steps":[{"op":"eval","js":"4 + 5"}]},"_meta":meta}));
        let answered = response["result"]["content"][0]["text"].as_str().is_some_and(|text| text.lines().next() == Some("1. eval: 9"));
        assert_eq!(answered, allowed, "{mode}: {response}");
        assert_eq!(hub.personal_mcp.browser.process(member).is_some(), allowed, "{mode}: {response}");
    }
    server.close().unwrap();
}

#[cfg(unix)]
#[test]
fn browser_site_managed_plan_asks_only_for_an_explicit_open_and_replays_denial() {
    use crate::mcp_tools::Approval;
    use crate::runtime::{forward::Card, member::AgentEvent};
    use serde_json::{Value, json};
    if !crate::browser::available() || !crate::platform::browser::SITE_SUPPORTED {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::new(temp.path().to_owned(), temp.path().join("sock"));
    let (hub, server) = start(&paths).unwrap();
    let (cards, rx) = std::sync::mpsc::channel();
    hub.set_forwarded(cards, false);
    let plan = crate::platform::paths::planning_file(&paths.data, "ann");
    std::fs::create_dir_all(plan.parent().unwrap()).unwrap();
    std::fs::write(plan, "").unwrap();
    let socket = ipc::connect(&paths.sock).unwrap();
    ipc::read_timeout(&socket, Some(Duration::from_secs(6))).unwrap();
    let mut tx = ipc::clone(&socket).unwrap();
    writeln!(tx, "collab-hello ann managed site").unwrap();
    let mut reader = BufReader::new(socket);
    let mut send = |id, key, steps| {
        writeln!(
            tx,
            "{}",
            json!({
                "jsonrpc":"2.0", "id":id, "method":"tools/call", "params":{
                    "name":"browser", "arguments":{"steps":steps}, "_meta":{"claudecode/toolUseId":key}
                }
            })
        )
        .unwrap()
    };
    let mut result = || {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        reply["result"]["content"][0]["text"].as_str().unwrap().to_owned()
    };
    let site = json!({"op":"open","url":"http://SITE.test/private?value=secret"});
    send(1, "guarded", json!([site,{"op":"eval","js":"fetch('/')"}]));
    let guarded = result();
    assert!(guarded.starts_with("Plan mode does not allow browser eval"), "{guarded}");
    assert!(rx.try_recv().is_err());
    send(2, "denial", json!([site,{"op":"read"}]));
    let (_, card) = rx.recv_timeout(Duration::from_secs(3)).unwrap();
    let Card::Ask { event, answer, .. } = card else { panic!("Expected one site approval") };
    assert!(matches!(*event, AgentEvent::BrowserAsk { origin, .. } if origin == "http://site.test:80"));
    answer.send(Approval::Deny).unwrap();
    let denied = result();
    assert!(denied.contains("denied for http://site.test:80") && !denied.contains("secret"), "{denied}");
    send(3, "denial", json!([site,{"op":"read"}]));
    assert_eq!(result(), denied);
    assert!(rx.try_recv().is_err());
    assert!(hub.personal_mcp.browser.process("ann").is_none());
    server.close().unwrap();
}

#[test]
fn compare_shots_keeps_permissions_and_returns_images_or_paths() {
    use serde_json::{Value, json};
    fn png(path: &Path, sample: u8) {
        let mut encoder = png::Encoder::new(std::fs::File::create(path).unwrap(), 1, 1);
        encoder.set_color(png::ColorType::Grayscale);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[sample]).unwrap();
        writer.finish().unwrap();
    }
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::new(temp.path().to_owned(), temp.path().join("sock"));
    let (hub, server) = start(&paths).unwrap();
    let shots = paths.data.join("shots");
    std::fs::create_dir_all(&shots).unwrap();
    let a = shots.join("a.png");
    let b = shots.join("b.png");
    let outside = tempfile::tempdir().unwrap();
    let outside_path = outside.path().join("outside.png");
    png(&a, 0);
    png(&b, 255);
    png(&outside_path, 255);
    for (name, mode, images) in [("ann", "managed compare-shots", true), ("bob", "acp compare-shots", false), ("old", "managed task-edits", false)] {
        let socket = ipc::connect(&paths.sock).unwrap();
        ipc::read_timeout(&socket, Some(Duration::from_secs(5))).unwrap();
        let mut tx = ipc::clone(&socket).unwrap();
        writeln!(tx, "collab-hello {name} {mode}").unwrap();
        let mut rx = BufReader::new(socket);
        let mut call = |id: u32, method: &str, params| {
            writeln!(tx, "{}", json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params})).unwrap();
            let mut line = String::new();
            rx.read_line(&mut line).unwrap();
            let reply: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(reply["id"], id);
            reply["result"].clone()
        };
        let list = call(1, "tools/list", json!({}));
        let offered = list["tools"].as_array().unwrap().iter().any(|tool| tool["name"] == "compare_shots");
        assert_eq!(offered, mode.ends_with("compare-shots"));
        let result = call(2, "tools/call", json!({"name":"compare_shots", "arguments":{"before":a,"after":b}}));
        let content = result["content"].as_array().unwrap();
        if !offered {
            assert_eq!(result["isError"], true);
            continue;
        }
        assert_eq!(content.len(), if images { 3 } else { 1 });
        let text = content[0]["text"].as_str().unwrap();
        assert!(text.contains("Changed pixels: 1"), "{text}");
        for line in text.lines().skip(1) {
            assert!(Path::new(line.split_once(": ").unwrap().1).is_file());
        }
        for image in &content[1..] {
            assert_eq!(image["type"], "image");
            assert_eq!(image["mimeType"], "image/png");
            assert!(image["data"].as_str().unwrap().starts_with("iVBORw0KGgo"));
        }
        let same = call(3, "tools/call", json!({"name":"compare_shots", "arguments":{"before":a,"after":a}}));
        assert_eq!(same["content"], json!([{"type":"text","text":"Same pixels (1x1)."}]));
        let denied = call(4, "tools/call", json!({"name":"compare_shots", "arguments":{"before":a,"after":outside_path}}));
        assert_eq!(denied["isError"], true);
        assert!(denied["content"][0]["text"].as_str().unwrap().contains("outside Collab's readable screenshot locations"));
    }
    let native = Local::join(hub.clone(), &paths, "native").unwrap();
    let scratch = crate::platform::scratch::root(&paths.data).unwrap();
    let attachment = crate::platform::scratch::member_dir(&scratch, "native").unwrap().join("input.png");
    png(&attachment, 255);
    let args = json!({"before":a,"after":attachment});
    let stop = AtomicBool::new(false);
    for mode in ["default", "acceptEdits"] {
        let why = native.compare_shots(&args, temp.path(), mode, "openai", &stop).unwrap_err();
        assert!(why.contains("needs approval"), "{mode}: {why}");
    }
    let result = native.compare_shots(&args, temp.path(), "auto", "openai", &stop).unwrap();
    assert!(result.previews.is_some());
    drop(native);
    server.close().unwrap();
    drop(hub);
}

#[test]
fn native_question_mcp_returns_before_the_user_and_recovers_across_restart() {
    use crate::store::questions::Answer;
    use serde_json::{Value, json};

    fn read(socket: &mut BufReader<Stream>) -> Value {
        let mut line = String::new();
        socket.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("socket"));
    let connect = |name, mode| {
        let sock = ipc::connect(&paths.sock).unwrap();
        ipc::read_timeout(&sock, Some(Duration::from_secs(5))).unwrap();
        let mut sender = ipc::clone(&sock).unwrap();
        writeln!(sender, "collab-hello {name} {mode}").unwrap();
        writeln!(sender, "{}", json!({"jsonrpc":"2.0", "id":0, "method":"ping"})).unwrap();
        let mut receiver = BufReader::new(sock);
        assert_eq!(read(&mut receiver)["id"], 0);
        (sender, receiver)
    };
    let questions: Value = serde_json::from_str(include_str!("../../app/question-example.json")).unwrap();
    let ask = |id| json!({"jsonrpc":"2.0", "id":id, "method":"tools/call", "params":{"name":"ask", "arguments":{"questions":questions}}});
    let (hub, server) = start(&paths).unwrap();
    hub.set_person("robin");
    let (tx, posts) = mpsc::channel();
    hub.set_listener(tx);
    for (name, mode) in [("alice", "managed ask"), ("bob", "acp"), ("legacy", "managed")] {
        let (mut send, mut recv) = connect(name, mode);
        writeln!(send, "{}", json!({"jsonrpc":"2.0", "id":1, "method":"tools/list"})).unwrap();
        let list = read(&mut recv);
        let visible = list["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "ask");
        assert_eq!(visible, mode != "managed");
        // only a conversation that began with the asks table reads of it
        let query = list["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == "query").unwrap()["description"].clone();
        assert_eq!(query.as_str().unwrap().contains("; asks (id"), mode == "acp", "{mode}");
        writeln!(send, "{}", ask(2)).unwrap();
        let reply = read(&mut recv);
        let result = &reply["result"];
        if !visible {
            assert_eq!(result["content"][0]["text"], crate::mcp::ASK_FALLBACK);
            assert_eq!(result["isError"], true);
            continue;
        }
        let post = (0..8).map(|_| posts.recv_timeout(Duration::from_secs(5)).unwrap()).find(|p| p.kind == "ask").expect("the question must be posted");
        assert_eq!(post.author, name);
        assert_eq!(post.mentions, ["robin"]);
        assert_eq!(result["content"][0]["text"], format!("Question #{} sent. The answer comes as a message. End your turn.", post.id));
        writeln!(send, "{}", ask(3)).unwrap();
        let reply = read(&mut recv);
        assert_eq!(reply["result"]["content"][0]["text"], format!("Question #{} is still open. End your turn. Its answer wakes you.", post.id));
    }
    // a Claude conversation from before the refusals table, and a new one:
    // the ask tool, the asks table, and the refusals table only in the new
    for (name, mode, query) in
        [("carol", "managed asks", mcp::Query::Asks), ("dave", "managed refusals", mcp::Query::Refusals), ("ed", "managed task-edits", mcp::Query::TaskEdits)]
    {
        let (mut send, mut recv) = connect(name, mode);
        writeln!(send, "{}", json!({"jsonrpc":"2.0", "id":1, "method":"tools/list"})).unwrap();
        let list = read(&mut recv)["result"]["tools"].clone();
        assert_eq!(list, serde_json::from_str::<Value>(&mcp::tools(true, false, true, true, query)).unwrap()["tools"]);
        let described = |table| list.as_array().unwrap().iter().any(|t| t["name"] == "query" && t["description"].as_str().unwrap().contains(table));
        assert!(described("; asks (id"));
        assert_eq!(described("; refusals (id"), query != mcp::Query::Asks, "{mode}");
        let retry = list.as_array().unwrap().iter().find(|t| t["name"] == "post").unwrap()["inputSchema"]["properties"]["retry"].is_object();
        assert_eq!(retry, query == mcp::Query::TaskEdits, "{mode}");
        drop((send, recv));
    }
    let (mut send, mut recv) = connect("stop", "acp");
    hub.read(|_| {
        // The ping marks that the server took the call while blocked on
        // the write lock. /stop must not need this lock to cancel it.
        writeln!(send, "{}", ask(2)).unwrap();
        writeln!(send, "{}", json!({"jsonrpc":"2.0", "id":3, "method":"ping"})).unwrap();
        assert_eq!(read(&mut recv)["id"], 3);
        hub.stop_question_calls(&["stop".into()]);
    });
    assert_eq!(read(&mut recv)["result"]["content"][0]["text"], "Stopped. No question was sent.");
    hub.read(|_| {
        writeln!(send, "{}", ask(4)).unwrap();
        writeln!(send, "{}", json!({"jsonrpc":"2.0", "method":"notifications/cancelled", "params":{"requestId":4}})).unwrap();
        writeln!(send, "{}", json!({"jsonrpc":"2.0", "id":5, "method":"ping"})).unwrap();
        assert_eq!(read(&mut recv)["id"], 5);
    });
    drop((send, recv));
    server.close().unwrap();
    drop(hub);

    let (hub, server) = start(&paths).unwrap();
    let pending = hub.read(Session::pending_questions).unwrap();
    assert_eq!(pending.iter().map(|q| q.member.as_str()).collect::<Vec<_>>(), ["alice", "bob"]);
    let (tx, posts) = mpsc::channel();
    hub.set_listener(tx);
    let answers = [Answer { selected: vec![0], other: String::new() }, Answer { selected: vec![0, 1], other: " Keep my exact @all text. ".into() }];
    assert!(hub.answer_question(pending[0].id, "robin", Some(&answers), true).unwrap());
    assert!(!hub.answer_question(pending[0].id, "robin", Some(&answers), true).unwrap());
    let answer = posts.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(answer.mentions, ["alice"]);
    assert!(answer.body.ends_with(" Keep my exact @all text. "));
    assert!(hub.answer_question(pending[1].id, "robin", None, true).unwrap());
    assert_eq!(posts.recv_timeout(Duration::from_secs(5)).unwrap().mentions, ["bob"]);
    server.close().unwrap();
    drop(hub);

    // Restart between the human's commit and the member's read.
    let (hub, server) = start(&paths).unwrap();
    assert!(hub.read(Session::pending_questions).unwrap().is_empty());
    let saved = hub.read(Session::question_deliveries).unwrap();
    assert_eq!(saved.iter().filter(|d| d.member == "alice" && d.id == answer.id && d.body == answer.body && !d.writing).count(), 1);
    let _client = connect("alice", "managed ask");
    hub.post("robin", "say", "An unrelated update.").unwrap();
    let (read, mark) = read_for(&hub, "alice", false).unwrap();
    assert!(!read.contains(&answer.body));
    mark.written(true);
    assert!(hub.seen("alice") > answer.id);
    assert_eq!(hub.read(Session::question_deliveries).unwrap(), saved);
    server.close().unwrap();
}

#[test]
fn plan_review_can_delegate_escalate_or_send_back() {
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::new(temp.path().to_owned(), temp.path().join("socket"));
    paths.make_data().unwrap();
    let db = Database::open(&paths.dsn).unwrap();
    store::init_schema(&db).unwrap();
    let s = Session::new(db).unwrap();
    s.add_task(9, "Parser", "robin", None, None).unwrap();
    s.add_task(10, "Lexer", "robin", Some(9), None).unwrap();
    s.add_task(11, "Other work", "robin", None, None).unwrap();
    for task in [10, 11] {
        assert!(s.claim(task, "alice", &mut String::new()).unwrap().is_none());
    }
    let hub = Arc::new(Hub::new(s).unwrap());
    hub.set_roster(vec!["alice".into(), "bob".into()]);
    hub.set_person("robin");
    let mut bob = Local::join(hub.clone(), &paths, "bob").unwrap();
    let posted = hub.post("alice", "plan", "An ordinary plan post.").unwrap();
    let mut refusal = String::new();
    assert!(!review_plan(&hub, "bob", posted, true, false, "Looks good.", &[], &[], None, &mut refusal).unwrap());
    assert_eq!(refusal, format!("#{posted} is not a submitted plan. Ask its author to submit it in plan mode. Then review the new plan message."));
    assert!(hub.read(|s| s.plan(posted)).unwrap().is_none());
    let submit = |body| {
        let id = hub.next_msg();
        let answer = plan(&hub, "alice", body).unwrap();
        (id, answer)
    };
    let mut send = |id, approve, user, findings: &[&str], expected| {
        let args = RawValue::from_string(
            serde_json::json!({
                "id": id, "approve": approve, "user": user, "plan": true, "note": "Consider both paths.", "findings": findings
            })
            .to_string(),
        )
        .unwrap();
        let (answer, err) = bob.call("review", Some(&args), &format!("p{id}"), &AtomicBool::new(false));
        assert!(!err, "{answer}");
        assert_eq!(hub.read(|s| s.plan(id)).unwrap().unwrap().1, expected);
    };

    let (id, answer) = submit("Task: 10\nPlan.");
    assert_eq!(
        answer,
        format!(
            "collab posted your plan as #{id}: @bob reviews it, then the user approves it. Stay in plan mode and end your turn; you are woken with each verdict. If the plan comes back, submit the revised plan."
        )
    );
    send(id, true, true, &[], "plan.user");
    assert!(hub.change_plan_delegation(9, false).unwrap());
    assert!(!hub.change_plan_delegation(9, false).unwrap());
    for body in ["Plan.\nTask: 10", "Task: 11\nPlan.", "Task: 98\nPlan."] {
        let (id, answer) = submit(body);
        assert!(answer.ends_with("The user must approve this plan."), "{answer}");
        send(id, true, false, &[], "plan.user");
    }
    let (id, answer) = submit("Task: 10\nPlan.");
    assert!(answer.contains("reviews it under task 9"), "{answer}");
    send(id, true, true, &[], "plan.user");
    send(submit("Task: 10\nPlan.").0, false, true, &["Add a test."], "plan.back");
    let (id, _) = submit("Task: 10\nPlan.");
    assert!(hub.change_plan_delegation(9, true).unwrap());
    assert!(!hub.change_plan_delegation(9, true).unwrap());
    send(id, true, false, &[], "plan.user");
    assert!(hub.change_plan_delegation(9, false).unwrap());
    let (id, _) = submit("Task: 10\nPlan.");
    hub.write(|s| assert!(s.hand_off(10, "alice", "A different member takes this part.", &mut String::new()).unwrap().is_none()));
    send(id, true, false, &[], "plan.user");
    hub.write(|s| assert!(s.claim(10, "alice", &mut String::new()).unwrap().is_none()));
    send(submit("Task: 10\nPlan.").0, true, false, &[], crate::store::PLAN_MEMBER);
}

#[cfg(unix)]
#[test]
fn members_get_a_limit_error_without_finishing_an_oversize_frame() {
    use std::io::Read;
    const LIMIT: usize = 4 << 20;
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
    let (_hub, _server) = start(&paths).unwrap();
    for hello in ["alice managed", "alice btw"] {
        let mut stream = ipc::connect(&paths.sock).unwrap();
        ipc::read_timeout(&stream, Some(Duration::from_secs(2))).unwrap();
        writeln!(stream, "collab-hello {hello}").unwrap();
        let mut frame = br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#.to_vec();
        frame.resize(LIMIT - 1, b' ');
        frame.push(b'\n');
        stream.write_all(&frame).unwrap();
        let mut reader = BufReader::new(ipc::clone(&stream).unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert!(serde_json::from_str::<serde_json::Value>(&line).unwrap().get("result").is_some(), "{line}");

        // The connection stays open on our side. The server must not wait
        // for a newline, another byte, or EOF once this prefix fills its limit.
        frame[LIMIT - 1] = b' ';
        stream.write_all(&frame).unwrap();
        let mut answer = String::new();
        reader.read_to_string(&mut answer).unwrap();
        assert!(answer.contains("Send a shorter request"), "{answer}");
    }
}

#[test]
fn the_first_frame_reader_stops_at_the_limit() {
    let mut bytes = vec![b'a'; FRAME_MAX + 1];
    bytes[FRAME_MAX] = b'\n';
    let mut reader = io::Cursor::new(&bytes);
    let mut line = Vec::with_capacity(64 << 10);
    assert_eq!(read_frame(&mut reader, &mut line).unwrap_err().to_string(), FRAME_TOO_LONG);
    assert_eq!(reader.position(), FRAME_MAX as u64);
    assert_eq!(line.len(), FRAME_MAX);
}

#[test]
#[ignore = "measure on a quiet core"]
fn ipc_frame_read_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let n: u64 = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
    let before = std::env::var_os("COLLAB_IPC_UNBOUNDED").is_some();
    let frame = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"post\",\"arguments\":{\"body\":\"A small tool call.\"}}}\n";
    let mut reader = io::Cursor::new(&frame[..]);
    let mut line = Vec::with_capacity(64 << 10);
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = std::time::Instant::now();
    for _ in 0..n {
        reader.set_position(0);
        if before {
            line.clear();
            reader.read_until(b'\n', &mut line).unwrap();
        } else {
            read_frame(&mut reader, &mut line).unwrap();
        }
        std::hint::black_box(&line);
    }
    let took = start.elapsed().as_nanos();
    println!("COLLAB_BENCH {} {} {took}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
}

/// An earlier collab opened My messages beside it through a helper that
/// an invitation file let in. Its file, and a helper still knocking, are
/// nothing to this collab: it starts, refuses the helper and serves on.
#[cfg(unix)]
#[test]
fn a_side_inbox_left_by_an_earlier_collab_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
    std::fs::create_dir_all(&paths.data).unwrap();
    let token = "0123456789abcdef0123456789abcdef";
    std::fs::write(paths.data.join(format!("inbox-{token}.invite")), format!("{}\n{token}\n", paths.sock.display())).unwrap();
    let (_hub, _server) = start(&paths).unwrap();
    let mut helper = ipc::connect(&paths.sock).unwrap();
    ipc::read_timeout(&helper, Some(Duration::from_secs(2))).unwrap();
    writeln!(helper, "collab-inbox 3 {token}").unwrap();
    let mut answer = String::new();
    helper.read_to_string(&mut answer).unwrap();
    assert!(!answer.starts_with("ok"), "{answer}");
    // and the next caller is served
    let mut stream = ipc::connect(&paths.sock).unwrap();
    ipc::read_timeout(&stream, Some(Duration::from_secs(2))).unwrap();
    writeln!(stream, "collab-cli alice say {}", FRAME_MAX + 1).unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    assert_eq!(answer, format!("error: {FRAME_TOO_LONG}"));
}

#[cfg(unix)]
#[test]
fn cli_say_bounds_the_body_with_or_without_a_byte_count() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
    let (_hub, _server) = start(&paths).unwrap();
    let ascii = vec![b'x'; FRAME_MAX + 1];
    let mut split = vec![b'x'; FRAME_MAX - 1];
    split.extend_from_slice("ş".as_bytes());
    for (count, body) in [(String::new(), ascii.as_slice()), (String::new(), split.as_slice()), ((FRAME_MAX + 1).to_string(), &[])] {
        let mut stream = ipc::connect(&paths.sock).unwrap();
        ipc::read_timeout(&stream, Some(Duration::from_secs(2))).unwrap();
        writeln!(stream, "collab-cli alice say {count}").unwrap();
        stream.write_all(body).unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        assert_eq!(answer, format!("error: {FRAME_TOO_LONG}"));
    }
}

/// `collab read --json` gives the messages that `collab read` gives, with
/// their text as it is there and in a member's `read`, and marks none read.
#[test]
fn read_json_has_the_messages_of_read_with_their_task() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
    let (hub, server) = start(&paths).unwrap();
    hub.set_person("robin");
    hub.post("ann", "join", "joined").unwrap();
    hub.post("ann", "finding", "a \"quoted\" line\nand a second: token=ghp_0123456789abcdefghij0123456789abcdef").unwrap();
    hub.add_task("Split the parser", "ann", None, &[], i64::MAX, &mut String::new()).unwrap();
    let ask = |cmd: &str| {
        let mut stream = ipc::connect(&paths.sock).unwrap();
        ipc::read_timeout(&stream, Some(Duration::from_secs(5))).unwrap();
        writeln!(stream, "collab-cli robin {cmd}").unwrap();
        pairing_answer(stream)
    };
    let unread = hub.unread();
    let plain = ask("read ");
    assert!(plain.starts_with("#1 ann [join] joined\n#2 ann [finding] a \"quoted\" line\nand a second: token="), "{plain}");
    let json = ask("read-json ");
    let rows: Vec<serde_json::Value> = json.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let mut same = String::new();
    for r in &rows {
        writeln!(same, "#{} {} [{}] {}", r["id"], r["author"].as_str().unwrap(), r["kind"].as_str().unwrap(), r["body"].as_str().unwrap()).unwrap();
        let at = r["at"].as_str().unwrap();
        assert!(at.ends_with('Z') && chrono::DateTime::parse_from_rfc3339(at).is_ok(), "{at}");
    }
    assert_eq!(same, plain);
    assert!(json.starts_with(r#"{"id":1,"author":"ann","kind":"join","at":""#), "{json}");
    assert_eq!(rows.iter().map(|r| r["task"].as_i64()).collect::<Vec<_>>(), [None, None, Some(1)]);
    assert!(rows[0].as_object().unwrap().contains_key("task"));
    let args = RawValue::from_string(r#"{"before":3}"#.into()).unwrap();
    let (page, failed) = Local::join(hub.clone(), &paths, "bob").unwrap().call("read", Some(&args), "c", &AtomicBool::new(false));
    assert!(!failed && page.contains(rows[1]["body"].as_str().unwrap()), "{page}");
    assert_eq!(hub.unread(), unread);
    // the count is as in read
    let last = ask("read-json 1");
    assert!(last.lines().count() == 1 && !last.contains(r#""id":2,"#), "{last}");
    assert_eq!(ask("read-json 0"), ask("read 0"));
    server.close().unwrap();
}

fn pairing_send(sock: &Path, cmd: &str) -> Stream {
    let mut stream = ipc::connect(sock).unwrap();
    ipc::read_timeout(&stream, Some(Duration::from_secs(5))).unwrap();
    writeln!(stream, "collab-cli alice {cmd} ").unwrap();
    stream
}

fn pairing_answer(mut stream: Stream) -> String {
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    answer
}

/// Not a test: the member's program of the next one.
#[test]
#[ignore = "started by a_program_that_collab_started_gets_no_code"]
fn pairing_member_program() {
    let sock = std::env::var_os("COLLAB_PAIRING_TEST_SOCKET").unwrap();
    println!("{}", pairing_answer(pairing_send(Path::new(&sock), "pair")));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_program_that_collab_started_gets_no_code() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
    let mut door = Door::new(&paths, ProjectOwner::acquire(&paths).unwrap()).unwrap();
    door.open(&paths, || false).unwrap();
    let requests = door.asks().listen();
    check_pairing(&paths, &requests, "before the group runs");
    let (_hub, server) = start_behind(&paths, door, None).unwrap();
    check_pairing(&paths, &requests, "in the group");

    // the group's end does not wait for a request that has no answer
    let _waiting = pairing_send(&paths.sock, "pair");
    let _request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
    let (closed, done) = mpsc::channel();
    thread::spawn(move || closed.send(server.close().is_ok()));
    assert!(done.recv_timeout(Duration::from_secs(5)).unwrap());
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn check_pairing(paths: &Paths, requests: &mpsc::Receiver<crate::runtime::pairing::Ask>, when: &str) {
    use crate::runtime::pairing::MEMBER;
    // a shell between them, as a member's command has
    let member = std::process::Command::new("sh")
        .args(["-c", "\"$0\" --exact runtime::server::tests::pairing_member_program --ignored --nocapture; :"])
        .arg(std::env::current_exe().unwrap())
        .env("COLLAB_PAIRING_TEST_SOCKET", &paths.sock)
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&member.stdout);
    assert!(out.contains(&format!("error: {MEMBER}")), "{when}: {out}");
    assert!(requests.try_recv().is_err(), "{when}: the screen is not asked");

    // this process is not below the group's: a program of the person
    for (cmd, code) in [("pair", true), ("web", false)] {
        let asked = pairing_send(&paths.sock, cmd);
        let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(request.code, code);
        request.answer.send(Ok(cmd.into())).unwrap();
        assert_eq!(pairing_answer(asked), cmd);
    }
}

#[test]
fn an_open_door_refuses_every_other_request_until_its_group_runs() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
    let mut door = Door::new(&paths, ProjectOwner::acquire(&paths).unwrap()).unwrap();
    door.open(&paths, || false).unwrap();
    assert!(!paths.data.join("db").exists());
    let ask = |line: &str| {
        let mut stream = ipc::connect(&paths.sock).unwrap();
        ipc::read_timeout(&stream, Some(Duration::from_secs(5))).unwrap();
        stream.write_all(line.as_bytes()).unwrap();
        pairing_answer(stream)
    };
    let hello = |hello: &[u8]| String::from_utf8(hello.to_vec()).unwrap();
    let refused = [
        "collab-cli alice status \n".to_owned(),
        "collab-cli alice tasks \n".into(),
        "collab-cli alice tables \n".into(),
        "collab-cli alice say 5\nhello".into(),
        "collab-hello alice\n".into(),
        "collab-hello alice managed\n".into(),
        hello(crate::runtime::askpass::HELLO) + "\n",
        hello(crate::runtime::runs::HELLO.as_bytes()) + "{}\n",
        "something else\n".into(),
    ];
    for line in &refused {
        assert_eq!(ask(line), format!("error: {}", door::STARTING), "{line:?}");
    }

    // It asks nothing before the group runs, so the group answers it.
    let mut early = ipc::connect(&paths.sock).unwrap();
    ipc::read_timeout(&early, Some(Duration::from_secs(5))).unwrap();
    let (_hub, server) = start_behind(&paths, door, None).unwrap();
    early.write_all(b"collab-cli alice status \n").unwrap();
    assert!(pairing_answer(early).starts_with("collab runs for "));
    assert_eq!(ask("collab-cli alice say 5\nhello"), "#1");
    server.close().unwrap();
}

#[test]
fn a_door_that_no_group_used_leaves_no_socket_and_no_new_root() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
    let root = paths.data.join("root");
    let door = || Door::new(&paths, ProjectOwner::acquire(&paths).unwrap()).unwrap();
    let gone = || assert!(!paths.data.join("db").exists() && !ipc::has_listener(&paths.sock).unwrap() && !(cfg!(unix) && paths.sock.exists()));

    let mut stopped = door();
    assert_eq!(stopped.open(&paths, || true).unwrap_err().kind(), io::ErrorKind::Interrupted);
    drop(stopped);
    assert!(!root.exists());
    gone();

    let mut open = door();
    open.open(&paths, || false).unwrap();
    assert_eq!(std::fs::read_to_string(&root).unwrap(), format!("{}\n", paths.root.display()));
    assert!(ipc::has_listener(&paths.sock).unwrap() && ProjectOwner::acquire(&paths).is_err());
    // A request that waits does not hold up the end.
    let requests = open.asks().listen();
    let waiting = pairing_send(&paths.sock, "web");
    let _request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
    drop(open);
    drop(waiting);
    assert!(!root.exists());
    gone();

    // The `root` of an earlier run keeps its content and its time.
    std::fs::write(&root, "an earlier run\n").unwrap();
    let time = std::time::SystemTime::now() - Duration::from_secs(3600);
    File::options().write(true).open(&root).unwrap().set_modified(time).unwrap();
    let before = root.metadata().unwrap().modified().unwrap();
    let mut again = door();
    again.open(&paths, || false).unwrap();
    drop(again);
    assert_eq!((std::fs::read_to_string(&root).unwrap().as_str(), root.metadata().unwrap().modified().unwrap()), ("an earlier run\n", before));
    gone();
}

#[test]
fn shutdown_drains_a_write_without_waiting_for_an_idle_client() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
    let (hub, mut server) = start(&paths).unwrap();
    let mut idle = ipc::connect(&paths.sock).unwrap();
    // Complete the CLI header but not the body. No DB work is admitted yet.
    idle.write_all(b"collab-cli alice say 4\n").unwrap();
    let work = hub.admit().unwrap();
    server.db.execute("CREATE TABLE close_probe (id INTEGER PRIMARY KEY)", ()).unwrap();
    let mut tx = server.db.begin().unwrap();
    tx.execute("INSERT INTO close_probe VALUES (1)", ()).unwrap();

    server.stop().unwrap();
    assert!(hub.admit().is_none());
    let (result, closed) = mpsc::channel();
    let closing = thread::spawn(move || result.send(server.close()).unwrap());
    assert!(matches!(closed.recv_timeout(Duration::from_millis(100)), Err(mpsc::RecvTimeoutError::Timeout)));
    tx.commit().unwrap();
    drop(work);
    closed.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    closing.join().unwrap();

    let reopened = open(&paths).unwrap();
    assert_eq!(reopened.query_one::<i64, _>("SELECT COUNT(*) FROM close_probe", ()).unwrap(), 1);
    reopened.close().unwrap();
    drop(idle);
}

/// What reading a tools/call's `_meta` costs, on Claude Code's line:
/// `cargo test --release --lib call_meta_cost -- --ignored --nocapture`.
#[test]
#[ignore]
fn call_meta_cost() {
    #[derive(Deserialize)]
    struct Bare<'a> {
        #[serde(borrow)]
        _name: &'a str,
        #[serde(borrow, default)]
        _arguments: Option<&'a RawValue>,
    }
    let line = r#"{"name":"post","arguments":{"kind":"finding","body":"the parser drops a trailing comma"},"_meta":{"claudecode/toolUseId":"toolu_01FoX2UZezkm6vmreiDCoUvi","progressToken":2}}"#;
    let bare = line.replace(r#""name""#, r#""_name""#).replace(r#""arguments""#, r#""_arguments""#);
    let rounds = 1_000_000;
    let time = |f: &dyn Fn()| {
        let at = std::time::Instant::now();
        for _ in 0..rounds {
            f();
        }
        at.elapsed().as_nanos() as f64 / rounds as f64
    };
    let before = time(&|| {
        std::hint::black_box(serde_json::from_str::<Bare>(std::hint::black_box(&bare)).unwrap());
    });
    let after = time(&|| {
        std::hint::black_box(serde_json::from_str::<Call>(std::hint::black_box(line)).unwrap());
    });
    println!("tools/call params: {before:.0} ns without _meta read, {after:.0} ns with it");
}

#[test]
fn an_acp_member_is_managed_and_is_not_offered_move_lines() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
    let (_hub, _server) = start(&paths).unwrap();
    let ask = |hello: &str, method: &str| {
        let mut w = ipc::connect(&paths.sock).unwrap();
        ipc::read_timeout(&w, Some(Duration::from_secs(10))).unwrap();
        let mut r = BufReader::new(ipc::clone(&w).unwrap());
        writeln!(w, "collab-hello {hello}").unwrap();
        writeln!(w, "{}", serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": {}})).unwrap();
        let mut line = String::new();
        r.read_line(&mut line).unwrap();
        serde_json::from_str::<serde_json::Value>(&line).unwrap()
    };
    let names =
        |hello: &str| ask(hello, "tools/list")["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].to_string()).collect::<Vec<_>>().join(" ");
    let (acp, claude) = (names("gem acp"), names("carl managed"));
    assert!(acp.contains("\"read\"") && !acp.contains("move_lines") && !acp.contains("\"wait\""), "{acp}");
    assert!(claude.contains("move_lines"), "{claude}");
    assert!(acp.contains("\"task_accept\"") && claude.contains("\"task_accept\""));
    // managed: its brief is in its system prompt, not in the instructions
    let brief = ask("ann acp", "initialize")["result"]["instructions"].as_str().unwrap().to_owned();
    assert!(!brief.contains("You are @ann"), "{brief}");
}

#[test]
fn a_claude_member_s_move_lines_runs_only_as_collab_allowed_that_call() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
    let (hub, _server) = start(&paths).unwrap();
    let tree = paths.data.join("worktrees/carl");
    std::fs::create_dir_all(&tree).unwrap();
    // its guard lines are there twice: a second move would match them
    std::fs::write(tree.join("a.rs"), "one\ntwo\ntwo\n").unwrap();
    std::fs::write(tree.join("b.rs"), "zero\n").unwrap();
    let allow = |request: &str, call: &str, input: &serde_json::Value| {
        hub.moves.asked("carl", request, call, Some("auto"));
        hub.moves.answered("carl", request, Some(input));
    };
    let connect = |hello: &str| {
        let mut w = ipc::connect(&paths.sock).unwrap();
        ipc::read_timeout(&w, Some(Duration::from_secs(10))).unwrap();
        let r = BufReader::new(ipc::clone(&w).unwrap());
        writeln!(w, "collab-hello {hello}").unwrap();
        (w, r)
    };
    let call = |(w, r): &mut (Stream, BufReader<Stream>), meta: serde_json::Value| {
        let args = serde_json::json!({"source": "a.rs", "target": "b.rs", "first": 2, "last": 2, "first_text": "two", "last_text": "two", "at": "end"});
        let msg = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "move_lines", "arguments": args, "_meta": meta}});
        writeln!(w, "{msg}").unwrap();
        let mut line = String::new();
        r.read_line(&mut line).unwrap();
        let v: serde_json::Value = serde_json::from_str(&line).unwrap();
        (v["result"]["content"][0]["text"].as_str().unwrap().to_owned(), v["result"]["isError"] == true, args)
    };
    // one that joined on its own: never
    let mut joined = connect("dora");
    let (text, err, args) = call(&mut joined, serde_json::json!({}));
    assert!(err && text.contains("only for a member collab runs"), "{text}");
    let mut carl = connect("carl managed");
    // no answer kept for the call, or one for another call or input
    let (text, err, _) = call(&mut carl, serde_json::json!({"claudecode/toolUseId": "toolu_s1"}));
    assert!(err && text.contains("did not allow"), "{text}");
    allow("rq_s1", "toolu_s1", &serde_json::json!({"source": "a.rs", "target": "x.rs"}));
    let (text, err, _) = call(&mut carl, serde_json::json!({"claudecode/toolUseId": "toolu_s1"}));
    assert!(err && text.contains("did not allow"), "{text}");
    let untouched = |tree: &Path| {
        assert_eq!(std::fs::read_to_string(tree.join("a.rs")).unwrap(), "one\ntwo\ntwo\n");
        assert_eq!(std::fs::read_to_string(tree.join("b.rs")).unwrap(), "zero\n");
    };
    untouched(&tree);
    // allowed, then /stop while it waits on the lock: no file changes,
    // and an allowance revoked before its call never runs
    allow("rq_s3", "toolu_s3", &args);
    let lock = hub.moves.edit_lock(&tree).unwrap();
    let held = lock.lock().unwrap();
    let (text, err, _) = thread::scope(|s| {
        s.spawn(|| {
            thread::sleep(Duration::from_millis(100));
            hub.moves.revoke("carl");
        });
        call(&mut carl, serde_json::json!({"claudecode/toolUseId": "toolu_s3"}))
    });
    drop(held);
    assert!(err && text.contains("stopped"), "{text}");
    untouched(&tree);
    allow("rq_s4", "toolu_s4", &args);
    hub.moves.revoke("carl");
    let (text, err, _) = call(&mut carl, serde_json::json!({"claudecode/toolUseId": "toolu_s4"}));
    assert!(err && text.contains("did not allow"), "{text}");
    untouched(&tree);
    // allowed with this input: it runs once
    allow("rq_s2", "toolu_s2", &args);
    let (text, err, _) = call(&mut carl, serde_json::json!({"claudecode/toolUseId": "toolu_s2"}));
    assert!(!err && text == "Moved 1 lines from a.rs to b.rs:2–2.", "{text}");
    assert_eq!(std::fs::read_to_string(tree.join("b.rs")).unwrap(), "zero\ntwo\n");
    // the same call again, even allowed again, with guards that still
    // match: its reply, not a second move
    allow("rq_s2b", "toolu_s2", &args);
    let (text, err, _) = call(&mut carl, serde_json::json!({"claudecode/toolUseId": "toolu_s2"}));
    assert!(!err && text == "This call ran already: Moved 1 lines from a.rs to b.rs:2–2.", "{text}");
    let moved = |tree: &Path| {
        assert_eq!(std::fs::read_to_string(tree.join("a.rs")).unwrap(), "one\ntwo\n");
        assert_eq!(std::fs::read_to_string(tree.join("b.rs")).unwrap(), "zero\ntwo\n");
    };
    moved(&tree);
    // an earlier collab's record file, with many calls and one that was
    // running as it stopped (a line cut by the crash reads as none): the
    // next call puts it in the store, and the reply kept there stays
    let mut old = String::new();
    for n in 0..100 {
        old.push_str(&format!("{{\"call\":\"toolu_other{n}\",\"reply\":{{\"Ok\":\"Moved 1 lines\"}}}}\n"));
    }
    old.push_str("{\"call\":\"toolu_s5\",\"reply\":null}\n{\"call\":\"toolu_s5\",\"rep");
    std::fs::create_dir_all(paths.data.join("moves")).unwrap();
    std::fs::write(paths.data.join("moves/carl.calls"), old).unwrap();
    allow("rq_s2c", "toolu_s2", &args);
    let (text, err, _) = call(&mut carl, serde_json::json!({"claudecode/toolUseId": "toolu_s2"}));
    assert!(!err && text.starts_with("This call ran already"), "{text}");
    assert!(!paths.data.join("moves/carl.calls").exists());
    moved(&tree);
    // the one that was running: its effect is not known, and it does not
    // run again
    allow("rq_s5", "toolu_s5", &args);
    let (text, err, _) = call(&mut carl, serde_json::json!({"claudecode/toolUseId": "toolu_s5"}));
    assert!(err && text.contains("its effect is not known"), "{text}");
    moved(&tree);
}

/// A Claude member's call of a person's MCP tool runs on its own thread:
/// while one waits on the server, the connection reads on, another call
/// is answered, and a cancel stops the first, with no answer written.
#[test]
fn a_claude_member_s_mcp_call_is_cancelled_alone_while_another_runs() {
    use crate::mcp::fake::{echo, recorded, serve};
    const FULL: &str = "mcp__collab__fixture__fixture_echo";
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
    let mcp = dir.path().join("mcp");
    let reply = recorded("call_json");
    let (url, log) = serve(move |req| if req.json()["params"]["arguments"]["text"] == "slow" { None } else { reply(req) });
    crate::mcp_config::save(&mcp, "fixture", &url, Some("fake-forward-token-1401"), &[echo()]).unwrap();
    let calls = || log.lock().unwrap().iter().filter(|r| r.json()["method"] == "tools/call").count();
    let (hub, _server) = start(&paths).unwrap();
    hub.set_mcp(mcp.clone());
    let mut w = ipc::connect(&paths.sock).unwrap();
    ipc::read_timeout(&w, Some(Duration::from_secs(10))).unwrap();
    let mut r = BufReader::new(ipc::clone(&w).unwrap());
    writeln!(w, "collab-hello carl managed").unwrap();
    let mut read = || {
        let mut line = String::new();
        r.read_line(&mut line).unwrap();
        serde_json::from_str::<serde_json::Value>(&line).unwrap()
    };
    writeln!(w, r#"{{"jsonrpc":"2.0","id":1,"method":"tools/list"}}"#).unwrap();
    let list = read();
    assert!(list["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "fixture__fixture_echo"), "{list}");
    let send = |w: &mut Stream, id: u64, call: &str, text: &str| {
        let args = serde_json::json!({"text": text});
        crate::runtime::forward::asked(&hub.personal_mcp, "carl", Some(&mcp), &format!("rq_{call}"), call, FULL, &args).unwrap();
        crate::runtime::forward::answered(&hub.personal_mcp, "carl", &format!("rq_{call}"), Some(&args)).unwrap();
        let msg = serde_json::json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": "fixture__fixture_echo", "arguments": args, "_meta": {"claudecode/toolUseId": call}}});
        writeln!(w, "{msg}").unwrap();
    };
    send(&mut w, 2, "toolu_slow", "slow");
    while calls() == 0 {
        thread::sleep(Duration::from_millis(5));
    }
    send(&mut w, 3, "toolu_fast", "hello");
    let fast = read();
    assert!(fast["id"] == 3 && fast["result"]["isError"] != true && fast["result"]["content"][0]["text"].as_str().unwrap().ends_with("hello"), "{fast}");
    writeln!(w, r#"{{"jsonrpc":"2.0","method":"notifications/cancelled","params":{{"requestId":2}}}}"#).unwrap();
    let session = crate::store::mcp_calls("carl");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !matches!(hub.write(|s| s.call_of(&session, "toolu_slow")).unwrap(), Some(crate::store::Call::Done { is_error: true, .. })) {
        assert!(std::time::Instant::now() < deadline, "the cancelled call still runs");
        thread::sleep(Duration::from_millis(5));
    }
    // the next line is the ping's: the cancelled call got no answer
    writeln!(w, r#"{{"jsonrpc":"2.0","id":4,"method":"ping"}}"#).unwrap();
    assert_eq!(read()["id"], 4);
    assert_eq!(calls(), 2);
}

/// A member's program that reads no more while a person's MCP tool's
/// answer is written holds no shutdown.
#[test]
fn a_client_that_reads_no_answer_does_not_hold_shutdown() {
    use crate::mcp::fake::{echo, http_answer, recorded, serve};
    const FULL: &str = "mcp__collab__fixture__fixture_echo";
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
    let mcp = dir.path().join("mcp");
    let reply = recorded("call_json");
    let release = Arc::new(AtomicBool::new(false));
    let held = release.clone();
    // the answer waits until carl's socket is full
    let (url, log) = serve(move |req| {
        if req.json()["method"] != "tools/call" {
            return reply(req);
        }
        while !held.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(5));
        }
        let mut response = crate::mcp::fake::fixture()["exchanges"]["call_json"]["response"].clone();
        response["body"]["id"] = req.json()["id"].clone();
        response["body"]["result"]["content"][0]["text"] = "x".repeat(60 << 10).into();
        Some(http_answer(&response))
    });
    crate::mcp_config::save(&mcp, "fixture", &url, Some("fake-forward-token-1538"), &[echo()]).unwrap();
    let (hub, mut server) = start(&paths).unwrap();
    hub.set_mcp(mcp.clone());
    let mut w = ipc::connect(&paths.sock).unwrap();
    ipc::read_timeout(&w, Some(Duration::from_secs(10))).unwrap();
    let mut r = BufReader::new(ipc::clone(&w).unwrap());
    writeln!(w, "collab-hello carl managed").unwrap();
    writeln!(w, r#"{{"jsonrpc":"2.0","id":1,"method":"tools/list"}}"#).unwrap();
    let mut line = String::new();
    r.read_line(&mut line).unwrap();
    let call = |w: &mut Stream, id: u64, call: &str| {
        let args = serde_json::json!({"text": "big"});
        crate::runtime::forward::asked(&hub.personal_mcp, "carl", Some(&mcp), &format!("rq_{call}"), call, FULL, &args).unwrap();
        crate::runtime::forward::answered(&hub.personal_mcp, "carl", &format!("rq_{call}"), Some(&args)).unwrap();
        let msg = serde_json::json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": "fixture__fixture_echo", "arguments": args, "_meta": {"claudecode/toolUseId": call}}});
        writeln!(w, "{msg}").unwrap();
    };
    call(&mut w, 2, "toolu_big");
    while log.lock().unwrap().iter().all(|q| q.json()["method"] != "tools/call") {
        thread::sleep(Duration::from_millis(5));
    }
    // answers carl does not read fill its socket
    let mut flood = ipc::clone(&w).unwrap();
    thread::spawn(move || {
        for id in 10..2000 {
            if writeln!(flood, r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/list"}}"#).is_err() {
                break;
            }
        }
    });
    thread::sleep(Duration::from_millis(300));
    release.store(true, Ordering::SeqCst);
    let session = crate::store::mcp_calls("carl");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !matches!(hub.write(|s| s.call_of(&session, "toolu_big")).unwrap(), Some(crate::store::Call::Done { .. })) {
        assert!(std::time::Instant::now() < deadline, "the call did not finish");
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(log.lock().unwrap().iter().filter(|q| q.json()["method"] == "tools/call").count(), 1);
    // its answer now waits on the socket, which carl does not read
    thread::sleep(Duration::from_millis(100));
    server.stop().unwrap();
    let (result, closed) = mpsc::channel();
    let closing = thread::spawn(move || result.send(server.close()).unwrap());
    closed.recv_timeout(Duration::from_secs(5)).expect("a client that reads nothing held the shutdown").unwrap();
    closing.join().unwrap();
    drop((r, w));
}

#[cfg(unix)]
#[test]
fn close_joins_the_listener_and_idle_clients_even_if_its_path_is_removed() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
    let (hub, server) = start(&paths).unwrap();
    hub.set_roster(vec!["alice".into()]);
    let mut idle = ipc::connect(&paths.sock).unwrap();
    ipc::read_timeout(&idle, Some(Duration::from_secs(5))).unwrap();
    idle.write_all(b"collab-hello alice managed\n{\"jsonrpc\":\"2.0\",\"method\":\"ping\",\"id\":1}\n").unwrap();
    let mut idle = BufReader::new(idle);
    let mut reply = String::new();
    idle.read_line(&mut reply).unwrap();
    assert!(!reply.is_empty());
    std::fs::remove_file(&paths.sock).unwrap();
    let (result, closed) = mpsc::channel();
    let closing = thread::spawn(move || result.send(server.close()).unwrap());
    closed.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    closing.join().unwrap();
    assert_eq!(idle.read_line(&mut reply).unwrap(), 0);
    open(&paths).unwrap().close().unwrap();
}

/// A `collab status` or a forked child holds the lock a moment: `open`
/// waits it out. A lock held past `LOCK_WAIT` says collab runs.
#[cfg(target_os = "linux")]
#[test]
fn open_waits_out_a_lock_no_collab_holds() {
    use std::io::Read;
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
    paths.make_data().unwrap();
    open(&paths).unwrap().close().unwrap();
    let lock = paths.data.join("db").join("db.lock");
    // holds the lock from its "held" line until its stdin closes
    let hold = || {
        let mut child = std::process::Command::new("flock")
            .arg(&lock)
            .args(["sh", "-c", "echo held; read x"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut held = [0; 5];
        child.stdout.as_mut().unwrap().read_exact(&mut held).unwrap();
        assert_eq!(&held, b"held\n");
        child
    };
    // another process's pid in the file, as a `collab status` leaves it
    std::fs::write(&lock, "1").unwrap();
    let mut child = hold();
    let release = child.stdin.take().unwrap();
    let releasing = thread::spawn(move || {
        thread::sleep(Duration::from_millis(300));
        drop(release);
    });
    let t = std::time::Instant::now();
    open(&paths).unwrap().close().unwrap();
    assert!(t.elapsed() >= Duration::from_millis(300) && t.elapsed() < LOCK_WAIT, "{:?}", t.elapsed());
    releasing.join().unwrap();
    child.wait().unwrap();

    // a lock held past the wait: another collab
    let mut child = hold();
    let t = std::time::Instant::now();
    let Err(err) = open(&paths) else { panic!("opened a database another collab holds") };
    assert!(err.to_string().contains("already running") && t.elapsed() >= LOCK_WAIT, "{err} {:?}", t.elapsed());
    drop(child.stdin.take());
    child.wait().unwrap();
}

#[test]
fn a_start_names_the_retention_run_that_holds_the_database() {
    const CHILD: &str = "COLLAB_TEST_RETENTION_ROOT";
    let paths = |root: std::path::PathBuf| Paths::new(root.clone(), root.join("group.sock"));
    if let Some(root) = std::env::var_os(CHILD) {
        let Err(err) = start(&paths(root.into())) else { panic!("opened the database during retention") };
        assert!(err.to_string().contains("OpenAI request retention is in progress"), "{err}");
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let paths = paths(dir.path().to_owned());
    paths.make_data().unwrap();
    std::fs::create_dir(paths.data.join("db")).unwrap();
    let (db, _lock) = open_for_retention(&paths).unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "runtime::server::tests::a_start_names_the_retention_run_that_holds_the_database"])
        .env(CHILD, dir.path())
        .output()
        .unwrap();
    assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"), "{out:?}");
    db.close().unwrap();
}

#[test]
fn a_git_call_past_its_limit_is_stopped() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(git_within(dir.path(), &["--version"], Duration::from_secs(10), &|| false), Ran::Ok);
    assert_eq!(git_within(dir.path(), &["no-such-command"], Duration::from_secs(10), &|| false), Ran::Failed);
    // a command that hangs, as a fetch on a network that never answers
    let start = std::time::Instant::now();
    assert_eq!(git_within(dir.path(), &["-c", "alias.hang=!sleep 30", "hang"], Duration::from_millis(300), &|| false), Ran::Late);
    assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
}

/// A repository on main with collab/ann one commit ahead and collab/bob
/// one past ann; its post-merge hook sleeps the seconds in .git/wait.
#[cfg(unix)]
pub(super) fn merge_repo() -> (tempfile::TempDir, Arc<Hub>, Paths) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let git = |args: &[&str]| assert!(git(&root, &[&["-c", "user.name=t", "-c", "user.email=t@t"][..], args].concat()).is_some(), "git {args:?}");
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(root.join("f"), "base").unwrap();
    git(&["add", "f"]);
    git(&["commit", "-q", "-m", "base"]);
    for (branch, from) in [("collab/ann", "main"), ("collab/bob", "collab/ann")] {
        git(&["checkout", "-q", "-b", branch, from]);
        std::fs::write(root.join("f"), branch).unwrap();
        git(&["commit", "-q", "-am", branch]);
    }
    git(&["checkout", "-q", "main"]);
    let hook = root.join(".git/hooks/post-merge");
    std::fs::write(&hook, "#!/bin/sh\nexec sleep \"$(cat .git/wait 2>/dev/null || echo 0)\"\n").unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let db = Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    let paths = Paths::new(root.clone(), root.join("sock"));
    (tmp, hub, paths)
}

#[cfg(unix)]
#[test]
fn a_successful_claim_advances_a_clean_member_branch_but_keeps_dirty_work() {
    let (_tmp, _, paths) = merge_repo();
    paths.make_data().unwrap();
    let db = Database::open(&paths.dsn).unwrap();
    store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    let tree = worktree::workdir(&paths, "ann");
    let old = git(&tree, &["rev-parse", "HEAD"]).unwrap();
    git(&paths.root, &["merge", "--ff-only", "collab/bob"]).unwrap();
    let main = git(&paths.root, &["rev-parse", "HEAD"]).unwrap();
    let mut ann = Local::join(hub, &paths, "ann").unwrap();
    let go = AtomicBool::new(false);
    let mut call = |name, args, id| ann.call(name, Some(&RawValue::from_string(String::from(args)).unwrap()), id, &go);
    assert!(call("claim", r#"{"id":99}"#, "c0").1);
    assert_eq!(git(&tree, &["rev-parse", "HEAD"]).unwrap(), old);

    std::fs::write(tree.join("f"), "dirty").unwrap();
    assert!(!call("task", r#"{"title":"First"}"#, "c1").1);
    let (text, error) = call("claim", r#"{"id":1}"#, "c2");
    assert!(!error && text.contains("the member worktree has changed tracked files"), "{text}");
    assert_eq!(git(&tree, &["rev-parse", "HEAD"]).unwrap(), old);
    assert_eq!(std::fs::read_to_string(tree.join("f")).unwrap(), "dirty");

    git(&tree, &["restore", "f"]).unwrap();
    assert!(!call("task", r#"{"title":"Second"}"#, "c3").1);
    let (text, error) = call("claim", r#"{"id":2}"#, "c4");
    assert!(!error && text.starts_with("claimed task 2"), "{text}");
    assert_eq!(git(&tree, &["rev-parse", "HEAD"]).unwrap(), main);
}

#[test]
fn main_flow_is_private_to_the_project_and_cannot_change_while_it_runs() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let a = Paths::new(a.path().into(), a.path().join("sock"));
    let b = Paths::new(b.path().into(), b.path().join("sock"));
    assert_eq!(main_flow(&a, None).unwrap(), MainFlow::Local);
    for flow in [MainFlow::Pr, MainFlow::Stack] {
        assert_eq!(main_flow(&a, Some(flow)).unwrap(), flow);
        assert_eq!(main_flow(&b, None).unwrap(), MainFlow::Local);
        let (hub, server) = start(&a).unwrap();
        assert_eq!(hub.main_flow, flow);
        assert!(main_flow(&a, Some(MainFlow::Local)).unwrap_err().to_string().contains("Stop the group first."));
        assert_eq!(main_flow(&a, None).unwrap(), flow);
        server.close().unwrap();
        drop(hub);
        let (hub, server) = start(&a).unwrap();
        assert_eq!(hub.main_flow, flow);
        server.close().unwrap();
        drop(hub);
    }
    assert_eq!(main_flow(&a, Some(MainFlow::Local)).unwrap(), MainFlow::Local);
    assert_eq!(main_flow(&a, None).unwrap(), MainFlow::Local);
    // a value of a later collab, or a damaged one, is refused
    for value in ["local\n", "pr", "queue\n", ""] {
        std::fs::write(a.data.join(crate::platform::paths::MAIN_FLOW_FILE), value).unwrap();
        assert!(main_flow(&a, None).unwrap_err().to_string().contains("Invalid main-flow setting"), "{value:?}");
    }
}

#[cfg(unix)]
#[test]
fn pr_main_flow_keeps_the_local_base_for_each_delivery_path() {
    let (_temp, _, paths) = merge_repo();
    main_flow(&paths, Some(MainFlow::Pr)).unwrap();
    let (hub, _server) = start(&paths).unwrap();
    let root = &paths.root;
    let base = git(root, &["rev-parse", "HEAD"]).unwrap();
    let head = git(root, &["rev-parse", "collab/ann"]).unwrap();
    hub.set_ready("ann", &head);
    let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap();
    let go = AtomicBool::new(false);
    let mut seq = 0;
    let mut call = |tool, input: &str| {
        seq += 1;
        ann.call(tool, Some(&RawValue::from_string(input.into()).unwrap()), &seq.to_string(), &go)
    };
    assert!(!call("task", r#"{"title":"code","claim":true}"#).1);
    let (out, err) = call("done", r#"{"id":1,"note":"code"}"#);
    assert!(err && out.contains(PR_MAIN_FLOW), "{out}");
    let (out, err) = call("ready", "{}");
    assert!(err && out.contains(PR_MAIN_FLOW), "{out}");
    for ready in [None, Some(head.as_str())] {
        assert!(matches!(merge(&hub, &paths, "ann", ready), Merged::Not(why) if why == PR_MAIN_FLOW));
    }
    git(root, &["remote", "add", "origin", root.to_str().unwrap()]).unwrap();
    git(root, &["update-ref", "refs/pull/7/head", &head]).unwrap();
    pr_flow::fake_delivery_pr("main", &base, &head);
    assert!(!call("done", r#"{"id":1,"pr":7,"note":"code"}"#).1);
    assert!(!call("task", r#"{"title":"analysis","claim":true}"#).1);
    assert!(!call("done", r#"{"id":2,"no_commit":true,"note":"analysis"}"#).1);
    assert_eq!(hub.read(|s| s.pr(1)).unwrap(), Some(7));
    assert!(hub.read(|s| s.no_commit(2)).unwrap());
    assert_eq!(git(root, &["rev-parse", "HEAD"]).unwrap(), base);
}

/// A merge names the task its commit was done at, not the task its owner
/// finished last: a scratch report then names the merged task.
#[cfg(unix)]
#[test]
fn a_merge_names_the_task_done_at_its_commit() {
    let (_tmp, hub, paths) = merge_repo();
    let at = |r: &str| git(&paths.root, &["rev-parse", r]).unwrap();
    let (ann, base) = (at("collab/ann"), at("HEAD"));
    hub.write(|s| {
        let mut title = String::new();
        for (id, sha) in [(1, &ann), (2, &base)] {
            s.add_task(id, "x", "ann", None, None)?;
            s.claim(id, "ann", &mut title)?;
            s.done_as(id, "ann", None, None, false, Some(sha), &mut title)?;
        }
        stoolap::Result::Ok(())
    })
    .unwrap();
    hub.set_ready("ann", &ann);
    match merge_within(&hub, &paths, "ann", Some(&ann), Duration::from_secs(30), &|| false) {
        Merged::Done { task, on_main: true, .. } => assert_eq!(task, Some(1)),
        _ => panic!("ann's branch was not merged"),
    }
}

#[cfg(unix)]
#[test]
fn a_merge_on_another_branch_does_not_report_a_main_update() {
    let (_temp, hub, paths) = merge_repo();
    git(&paths.root, &["checkout", "-b", "another"]).unwrap();
    assert!(matches!(merge(&hub, &paths, "ann", None), Merged::Done { on_main: false, .. }));
}

/// A post-merge hook that never ends: HEAD moved, so the merge is done and
/// says its hook was cut; the same merge again merges nothing. A stop
/// before git starts runs none, and HEAD stays.
#[cfg(unix)]
#[test]
fn a_merge_whose_hook_hangs_is_done_once_and_a_stop_before_it_runs_no_git() {
    let (_tmp, hub, paths) = merge_repo();
    let at = |r: &str| git(&paths.root, &["rev-parse", r]).unwrap();
    let ann = at("collab/ann");
    let base = at("HEAD");
    // marked ready: its notice merges that commit
    hub.set_ready("ann", &ann);
    // stopped before it starts: no git runs, so even no repository is no matter
    let nowhere = Paths::new(paths.root.join("nowhere"), paths.sock.clone());
    match merge_within(&hub, &nowhere, "ann", Some(&ann), Duration::from_secs(30), &|| true) {
        Merged::Failed(why) => assert_eq!(why, stopped("ann")),
        _ => panic!("a stopped merge merged"),
    }
    match merge_within(&hub, &paths, "ann", Some(&ann), Duration::from_secs(30), &|| true) {
        Merged::Failed(why) => assert_eq!(why, stopped("ann")),
        _ => panic!("a stopped merge merged"),
    }
    assert_eq!(at("HEAD"), base);
    // the mark stays, for /merge @ann
    assert_eq!(hub.ready_at("ann").as_deref(), Some(ann.as_str()));
    // no time: no git runs either, another git's lock is not named, and the mark stays
    std::fs::write(paths.root.join(".git/index.lock"), "").unwrap();
    for at in [&nowhere, &paths] {
        match merge_within(&hub, at, "ann", Some(&ann), Duration::ZERO, &|| false) {
            Merged::Failed(why) => assert_eq!(why, "collab/ann was not merged: git merge did not end in 0 s, so collab stopped it. /merge @ann tries again."),
            _ => panic!("a merge with no time merged"),
        }
    }
    std::fs::remove_file(paths.root.join(".git/index.lock")).unwrap();
    assert_eq!(at("HEAD"), base);
    assert_eq!(hub.ready_at("ann").as_deref(), Some(ann.as_str()));
    std::fs::write(paths.root.join(".git/wait"), "60").unwrap();
    let start = std::time::Instant::now();
    assert!(matches!(merge_within(&hub, &paths, "ann", Some(&ann), Duration::from_secs(1), &|| false), Merged::Done { .. }));
    assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    assert_eq!(at("HEAD"), ann);
    // the same notice again: in already, nothing runs
    assert!(matches!(merge_within(&hub, &paths, "ann", Some(&ann), Duration::from_secs(1), &|| false), Merged::Not(why) if why.is_empty()));
    let mut rows = Vec::new();
    hub.read(|s| s.messages_before(i64::MAX, 10, &mut rows)).unwrap();
    let merged: Vec<&str> = rows.iter().filter(|m| m.kind == "merge" && m.body.starts_with("merged ")).map(|m| m.body.as_str()).collect();
    assert_eq!(merged.len(), 1, "{merged:?}");
    assert!(merged[0].ends_with("; its post-merge hook did not end in 1 s, so collab stopped it half way"), "{}", merged[0]);
}

#[cfg(unix)]
#[test]
fn a_merge_finishing_after_a_new_ready_mark_keeps_the_new_mark() {
    let (_tmp, hub, paths) = merge_repo();
    let at = |r: &str| git(&paths.root, &["rev-parse", r]).unwrap();
    let (first, next) = (at("collab/ann"), at("collab/bob"));
    git(&paths.root, &["branch", "-f", "collab/ann", &next]).unwrap();
    let hook = paths.root.join(".git/hooks/post-merge");
    std::fs::write(&hook, "#!/bin/sh\n: > .git/hook-started\nexec sleep 60\n").unwrap();
    hub.set_ready("ann", &first);
    let posted = std::cell::Cell::new(false);
    let stop = || {
        if !paths.root.join(".git/hook-started").exists() {
            return false;
        }
        if !posted.replace(true) {
            hub.set_ready("ann", &next);
        }
        true
    };
    assert!(matches!(merge_within(&hub, &paths, "ann", Some(&first), Duration::from_secs(5), &stop), Merged::Done { .. }));
    assert_eq!(at("HEAD"), first);
    assert_eq!(hub.ready_at("ann").as_deref(), Some(next.as_str()));
    std::fs::remove_file(hook).unwrap();
    assert!(matches!(merge_within(&hub, &paths, "ann", Some(&next), Duration::from_secs(5), &|| false), Merged::Done { .. }));
    assert_eq!(at("HEAD"), next);
    assert_eq!(hub.ready_at("ann"), None);
}

/// What a stopped git can leave: a lock, or changed files; none, nothing.
#[test]
fn a_stopped_merge_names_what_it_left_in_the_main_checkout() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let git = |args: &[&str]| assert!(git(root, &[&["-c", "user.name=t", "-c", "user.email=t@t"][..], args].concat()).is_some(), "git {args:?}");
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(root.join("f"), "base").unwrap();
    git(&["add", "f"]);
    git(&["commit", "-q", "-m", "base"]);
    assert_eq!(left_behind(root, false), " Run git status in the main checkout before the next merge.");
    std::fs::write(root.join(".git/index.lock"), "").unwrap();
    assert!(left_behind(root, false).contains(".git/index.lock left"));
    // there before collab's git started: another git's, not to be removed
    assert!(!left_behind(root, true).contains("index.lock"));
}

/// A stopped merge runs no git status after it: a hook of that (here an
/// fsmonitor that never answers) would hold the worker again.
#[cfg(unix)]
#[test]
fn a_stopped_merge_waits_on_no_git_after_it() {
    let (_tmp, hub, paths) = merge_repo();
    let ann = git(&paths.root, &["rev-parse", "collab/ann"]).unwrap();
    let monitor = paths.root.join(".git/monitor");
    std::fs::write(&monitor, "#!/bin/sh\nexec sleep 60\n").unwrap();
    std::fs::set_permissions(&monitor, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    assert!(git(&paths.root, &["config", "core.fsmonitor", &monitor.to_string_lossy()]).is_some());
    hub.set_ready("ann", &ann);
    let start = std::time::Instant::now();
    let stop = || start.elapsed() > Duration::from_secs(1);
    match merge_within(&hub, &paths, "ann", Some(&ann), Duration::from_secs(60), &stop) {
        Merged::Failed(why) => assert!(why.starts_with(&stopped("ann")), "{why}"),
        _ => panic!("a merge whose index never answers merged"),
    }
    assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
}

/// A done notice's note, between collab's words before and after it.
#[test]
fn a_done_notice_s_note_is_read_back() {
    let reviewed = "@ann finished task 12 at 1a2b3c4 (fix (b); @bob reviews it); @bob reviews it once its check passes (it was sent back at x)";
    assert_eq!(done_note(reviewed, Some("bob")), Some("fix (b); @bob reviews it"));
    assert_eq!(done_note("@ann finished task 12 as PR #4 (a fix); collab runs its check, and approves it once that passes", None), Some("a fix"));
    // a note over lines, all of it; collab's lines after it are not
    let lines = "@ann finished task 12 at 1a2b3c4 (one (1)\n- two\n\nthree); @bob reviews it: look\n- accept: x (y)";
    assert_eq!(done_note(lines, Some("bob")), Some("one (1)\n- two\n\nthree"));
    let alone = format!("@ann finished task 12 (one\ntwo (2)){CHECK_END}\nshot: /d/shots/task-12-1.png\nEvidence: metric from task 13.");
    assert_eq!(done_note(&alone, None), Some("one\ntwo (2)"));
    assert_eq!(done_note(&format!("@ann finished task 12 (a\nb){CARRY_END}"), None), Some("a\nb"));
    assert_eq!(done_note("@ann finished task 12 (a fix)", None), Some("a fix"));
    // none given
    assert_eq!(done_note("@ann finished task 12; @bob reviews it (it was sent back at x)", Some("bob")), None);
}

/// range-diff names a commit new after a rebase but shows none of it: the
/// hint adds `git show` for it, and nothing when no commit is new.
#[test]
fn a_range_diff_hint_shows_the_commits_new_since() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let git = |args: &[&str]| git(root, &[&["-c", "user.name=t", "-c", "user.email=t@t"][..], args].concat()).unwrap_or_else(|| panic!("git {args:?}"));
    let commit = |file: &str| {
        std::fs::write(root.join(file), file).unwrap();
        git(&["add", file]);
        git(&["commit", "-q", "-m", file]);
        git(&["rev-parse", "HEAD"])
    };
    git(&["init", "-q", "-b", "main"]);
    commit("base");
    git(&["checkout", "-q", "-b", "old"]);
    let old = commit("parser");
    git(&["checkout", "-q", "main"]);
    let base = commit("main");
    git(&["checkout", "-q", "-b", "new"]);
    git(&["cherry-pick", &old]);
    let rebased = git(&["rev-parse", "HEAD"]);
    let go = || false;
    let new_commits = |after: &str, stop: &dyn Fn() -> bool| new_commits(root, &format!("{base}..{old}"), &format!("{base}..{after}"), stop);
    assert_eq!(new_commits(&rebased, &go), "");
    // as long as core.abbrev makes it, as range-diff does
    let short = |sha: &str| git(&["rev-parse", "--short", sha]);
    let fix = commit("fix");
    assert_eq!(new_commits(&fix, &go), format!("; new commits: git show {}", short(&fix)));
    // stopped: no git runs, and the hint is as before
    assert_eq!(new_commits(&fix, &|| true), "");
    // past five, how many more
    let more: Vec<String> = (1..=6).map(|i| commit(&format!("more{i}"))).collect();
    let shown: Vec<String> = [&fix][..].iter().map(|s| s.as_str()).chain(more[..4].iter().map(String::as_str)).map(short).collect();
    assert_eq!(new_commits(&more[5], &go), format!("; new commits: git show {} (and 2 more)", shown.join(" ")));
}

/// The main tree moves after a merge, and its post-checkout hook can hang
/// too: the time left or a /stop ends it, and the merge is told once.
#[cfg(unix)]
#[test]
fn a_merge_whose_main_tree_hook_hangs_ends_and_is_told_once() {
    let (_tmp, hub, paths) = merge_repo();
    let at = |r: &str| git(&paths.root, &["rev-parse", r]).unwrap();
    let wait = paths.root.join(".git/wait-checkout");
    let hook = paths.root.join(".git/hooks/post-checkout");
    std::fs::write(&hook, format!("#!/bin/sh\nexec sleep \"$(cat '{}' 2>/dev/null || echo 0)\"\n", wait.display())).unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::write(&wait, "60").unwrap();
    let (ann, bob) = (at("collab/ann"), at("collab/bob"));
    hub.set_ready("ann", &ann);
    hub.set_ready("bob", &bob);
    // the time left ends it
    let start = std::time::Instant::now();
    assert!(matches!(merge_within(&hub, &paths, "ann", Some(&ann), Duration::from_secs(2), &|| false), Merged::Done { .. }));
    assert!(start.elapsed() < Duration::from_secs(6), "{:?}", start.elapsed());
    assert_eq!(at("HEAD"), ann);
    assert!(matches!(merge_within(&hub, &paths, "ann", Some(&ann), Duration::from_secs(2), &|| false), Merged::Not(why) if why.is_empty()));
    // a /stop while it hangs ends it
    let start = std::time::Instant::now();
    let stop = || start.elapsed() > Duration::from_secs(1);
    assert!(matches!(merge_within(&hub, &paths, "bob", Some(&bob), Duration::from_secs(60), &stop), Merged::Done { .. }));
    assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    assert_eq!(at("HEAD"), bob);
    let mut rows = Vec::new();
    hub.read(|s| s.messages_before(i64::MAX, 10, &mut rows)).unwrap();
    let merged = rows.iter().filter(|m| m.kind == "merge" && m.body.starts_with("merged ")).count();
    assert_eq!(merged, 2);
}

/// The worker merges one at a time in order. A merge that runs long is
/// said once; /stop ends it and drops the one waiting (queued once though
/// asked twice); one queued after the /stop runs.
#[cfg(unix)]
#[test]
fn merges_run_in_order_and_a_stop_ends_the_running_and_waiting_ones_only() {
    let (_tmp, hub, paths) = merge_repo();
    let bob = git(&paths.root, &["rev-parse", "collab/bob"]).unwrap();
    std::fs::write(paths.root.join(".git/wait"), "60").unwrap();
    let (tx, rx) = mpsc::channel();
    let merges = Merges::start(hub.clone(), paths.clone(), Duration::from_secs(30), move |news| {
        let _ = tx.send(match news {
            MergeNews::Slow(who) => format!("slow {who}"),
            MergeNews::Ended { who, merged: Merged::Done { .. }, .. } => format!("done {who}"),
            MergeNews::Ended { who, merged: Merged::Not(why) | Merged::Failed(why), .. } => format!("not {who}: {why}"),
        });
    })
    .unwrap();
    let next = || rx.recv_timeout(Duration::from_secs(10)).unwrap();
    merges.queue("ann", None);
    merges.queue("bob", None);
    merges.queue("bob", None);
    assert_eq!(next(), "slow ann");
    assert_eq!(merges.stop(), ["bob"]);
    assert_eq!(next(), "done ann");
    std::fs::write(paths.root.join(".git/wait"), "0").unwrap();
    merges.queue("bob", None);
    assert_eq!(next(), "done bob");
    assert_eq!(git(&paths.root, &["rev-parse", "HEAD"]).unwrap(), bob);
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "a merge ran twice");
    let mut rows = Vec::new();
    hub.read(|s| s.messages_before(i64::MAX, 10, &mut rows)).unwrap();
    assert!(rows.iter().any(|m| m.body.ends_with("; /stop @all stopped its post-merge hook half way")));
}

/// A claim makes the task's scratch and says where it is; the merge tells
/// its owner the size later, on a thread of its own, and without the size
/// once a /stop ends the count.
#[cfg(unix)]
#[test]
fn a_claim_gives_its_scratch_and_a_merge_tells_its_size_without_waiting() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    paths.make_data().unwrap();
    let db = Database::open(&paths.dsn).unwrap();
    store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap();
    let go = AtomicBool::new(false);
    let task = RawValue::from_string(r#"{"title":"x"}"#.into()).unwrap();
    assert!(!ann.call("task", Some(&task), "c1", &go).1);
    let (text, err) = ann.call("claim", Some(&RawValue::from_string(r#"{"id":1}"#.into()).unwrap()), "c2", &go);
    let root = crate::platform::scratch::root(&paths.data).unwrap();
    let dir = root.join("ann/1");
    assert!(!err && text.starts_with(&format!("claimed task 1\nscratch: {}", dir.display())), "{text}");
    assert!(dir.is_dir());
    for i in 0..200 {
        std::fs::write(dir.join(i.to_string()), [0u8; 10]).unwrap();
    }
    let notices = || {
        let mut rows = Vec::new();
        hub.read(|s| s.messages_before(i64::MAX, 20, &mut rows)).unwrap();
        rows.into_iter().filter(|m| m.kind == "scratch").map(|m| m.body).collect::<Vec<_>>()
    };
    let wait = |n: usize| {
        let end = std::time::Instant::now() + Duration::from_secs(10);
        while notices().len() < n && std::time::Instant::now() < end {
            thread::sleep(Duration::from_millis(20));
        }
        notices()
    };
    // a count that waits at each file until `go_on` is dropped: the call
    // returns at once all the same
    let (go_on, held) = std::sync::mpsc::channel::<()>();
    let start = std::time::Instant::now();
    scratch_notice(hub.clone(), &paths.data, "ann", 1, move || {
        let _ = held.recv_timeout(Duration::from_millis(20));
        false
    });
    assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
    assert!(notices().is_empty());
    drop(go_on);
    let end = format!("scratch {}: 2.0 KB. `collab scratch --clean` deletes the scratch of every finished task.", dir.display());
    assert_eq!(wait(1), [end]);
    scratch_notice(hub.clone(), &paths.data, "ann", 1, || true);
    let stopped = format!("scratch {}. `collab scratch --clean` deletes the scratch of every finished task.", dir.display());
    assert_eq!(wait(2)[1], stopped);
    // no directory: no notice
    scratch_notice(hub.clone(), &paths.data, "ann", 2, || false);
    thread::sleep(Duration::from_millis(200));
    assert_eq!(notices().len(), 2);
}

#[test]
fn a_zero_size_scratch_notice_is_omitted_only_if_the_directory_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    assert_eq!(scratch_body(path, Some(0)), None);
    assert!(scratch_body(path, None).is_some_and(|body| body.starts_with(&format!("scratch {}.", path.display()))));
    let file = path.join("empty-file");
    std::fs::write(&file, []).unwrap();
    // A zero-byte file is still an entry. A failed read_dir is not proof of emptiness either.
    for path in [path, &file] {
        assert!(scratch_body(path, Some(0)).is_some_and(|body| body.starts_with(&format!("scratch {}: 0 B.", path.display()))));
    }
}

#[test]
fn a_git_whose_group_cannot_be_ended_is_left_with_its_group_named() {
    let dir = tempfile::tempdir().unwrap();
    // the group kill (on Windows the job's) fails: git alone is killed,
    // and its shell and sleeps, as a fetch's remote helper, still run
    let fail = |_| Err(io::Error::other("no kill"));
    let start = std::time::Instant::now();
    let ran = git_killed_by(dir.path(), &["-c", "alias.hang=!sleep 30 & sleep 30", "hang"], Duration::from_millis(300), &|| false, fail);
    let Ran::Left(pgid) = ran else { panic!("{ran:?}") };
    assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
    // on Unix the group still runs, until a group kill ends it; on
    // Windows git_within closed its tied job, which ended it
    #[cfg(unix)]
    {
        assert!(crate::platform::proc::group_left(pgid), "its group still runs");
        crate::platform::proc::kill_group(pgid).unwrap();
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while crate::platform::proc::group_left(pgid) && std::time::Instant::now() < end {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(!crate::platform::proc::group_left(pgid), "a group kill ends it");
    }
    #[cfg(windows)]
    let _ = pgid;
}

#[test]
fn a_job_goes_to_its_role_first_and_the_others_without_one() {
    let db = Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    let s = Session::new(db).unwrap();
    let names = ["ann", "bob", "cy", "dee"].map(String::from).to_vec();
    let mut crew = Crew { names, warm: Vec::new(), plan: Vec::new(), roles: Vec::new() };
    let pick = |crew: &Crew, job, owner| pick_reviewer(&s, crew, job, owner, "").unwrap().unwrap_or_default();
    // no roles: as before, the least in hand, then by name
    assert_eq!(pick(&crew, Role::Reviewer, "ann"), "bob");
    assert_eq!(pick(&crew, Role::Advisor, "ann"), "bob");
    crew.roles = vec![("bob".into(), Role::Writer), ("cy".into(), Role::Reviewer), ("dee".into(), Role::Advisor)];
    assert_eq!(pick(&crew, Role::Reviewer, "ann"), "cy");
    assert_eq!(pick(&crew, Role::Advisor, "ann"), "dee");
    assert_eq!(pick(&crew, Role::Writer, "ann"), "bob");
    // its own task: a member with no role reviews it, not a writer
    // nor an advisor; an advisor takes a task last
    assert_eq!(pick(&crew, Role::Reviewer, "cy"), "ann");
    assert_eq!(pick(&crew, Role::Writer, "bob"), "ann");
    // only those kept from it left: one of them, not no one
    crew.roles.push(("ann".into(), Role::Writer));
    assert_eq!(pick(&crew, Role::Reviewer, "cy"), "ann");
    crew.roles.retain(|(n, _)| n != "ann");
    // the role's member gone from the group: as if it had none
    crew.names.retain(|n| n != "cy");
    assert_eq!(pick(&crew, Role::Reviewer, "bob"), "ann");
    crew.names.retain(|n| n != "dee");
    assert_eq!(pick(&crew, Role::Advisor, "ann"), "bob");
}

#[test]
fn at_equal_load_a_warm_openai_writer_precedes_a_cold_claude_writer() {
    let db = Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
    let s = Session::new(db).unwrap();
    hub.set_roster(vec!["claude".into(), "openai".into()]);
    hub.join("claude").unwrap();
    hub.join("openai").unwrap();
    let pick = || pick_reviewer(&s, &Crew::of(&hub), Role::Writer, "owner", "").unwrap().unwrap();
    assert_eq!(pick(), "claude");
    let until = std::time::Instant::now() + Duration::from_secs(300);
    hub.set_warm("openai", Some(until));
    assert_eq!(pick(), "openai");
    hub.set_warm("claude", Some(until));
    assert_eq!(pick(), "claude");
}

/// At equal load a member on a plan goes first, then a warm one, then by
/// name; the load still comes first. The same rule picks a reviewer and a
/// taker.
#[test]
fn at_equal_load_a_member_on_a_plan_precedes_a_warm_one_on_the_api() {
    // its own database: "memory://" is one the process shares, and other
    // tests add task 1 to it
    let db = Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
    let s = Session::new(db).unwrap();
    hub.set_roster(["ann", "bob", "cy"].map(String::from).to_vec());
    // cy not started yet: it can be picked, and its route counts
    for n in ["ann", "bob"] {
        hub.join(n).unwrap();
    }
    let pick = |job| pick_reviewer(&s, &Crew::of(&hub), job, "owner", "").unwrap().unwrap();
    let pays = |p: [Pays; 3]| hub.set_pays(["ann", "bob", "cy"].into_iter().map(String::from).zip(p).collect());
    let warm = Some(std::time::Instant::now() + Duration::from_secs(300));
    // ann warm on the API, cy cold on a plan: cy, for a review and a take
    hub.set_warm("ann", warm);
    pays([Pays::Other, Pays::Other, Pays::Plan]);
    assert_eq!(pick(Role::Reviewer), "cy");
    assert_eq!(pick(Role::Writer), "cy");
    // two on a plan: the warm one, then by name
    hub.set_warm("bob", warm);
    pays([Pays::Other, Pays::Plan, Pays::Plan]);
    assert_eq!(pick(Role::Reviewer), "bob");
    hub.set_warm("bob", None);
    assert_eq!(pick(Role::Reviewer), "bob");
    // a route not known counts as the API: as the cache and the name say
    pays([Pays::Other; 3]);
    assert_eq!(pick(Role::Reviewer), "ann");
    // an OpenAI member is on a plan while no API key is selected, as the
    // pick reads it, not as the TUI last said it
    pays([Pays::Other, Pays::Other, Pays::OpenAi]);
    assert_eq!(pick(Role::Reviewer), "cy");
    hub.api_spend.select_api(true);
    assert_eq!(pick(Role::Reviewer), "ann");
    hub.api_spend.select_api(false);
    // the load comes first: cy on a plan with a task in hand loses to ann
    s.add_task(1, "cy's", "cy", None, None).unwrap();
    s.claim(1, "cy", &mut String::new()).unwrap();
    assert_eq!(pick(Role::Reviewer), "ann");
}

#[test]
fn a_local_member_s_stop_ends_the_fetch_its_done_waits_on_and_the_task_stays() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    // an origin that never answers, as a network that hangs
    for args in [&["init", "-q"][..], &["config", "protocol.ext.allow", "always"], &["remote", "add", "origin", "ext::sleep 30"]] {
        assert!(git(root, args).is_some(), "{args:?}");
    }
    let paths = Paths::new(root.to_owned(), root.join("sock"));
    paths.make_data().unwrap();
    let db = Database::open(&paths.dsn).unwrap();
    store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    let mut ann = Local::join(hub, &paths, "ann").unwrap();
    let go = AtomicBool::new(false);
    let task = RawValue::from_string(r#"{"title":"x","claim":true}"#.into()).unwrap();
    let (text, err) = ann.call("task", Some(&task), "c1", &go);
    assert!(!err, "{text}");
    let stop = AtomicBool::new(false);
    let done = RawValue::from_string(r#"{"id":1,"note":"n","pr":7}"#.into()).unwrap();
    let sha = "a".repeat(40);
    pr_flow::fake_delivery_pr("main", &sha, &sha);
    let (text, err) = ann.call("done", Some(&done), "before", &AtomicBool::new(true));
    assert!(err && text == "Done was stopped before it was accepted. Call done again.", "{text}");
    let start = std::time::Instant::now();
    let (text, err) = thread::scope(|s| {
        s.spawn(|| {
            thread::sleep(Duration::from_millis(300));
            stop.store(true, Ordering::Relaxed);
        });
        ann.call("done", Some(&done), "c2", &stop)
    });
    assert!(err && text == "PR #7: could not fetch its head: git fetch was stopped by /stop. Call done again.", "{text}");
    assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    let sql = RawValue::from_string(r#"{"sql":"SELECT status FROM tasks WHERE id = 1"}"#.into()).unwrap();
    let (text, err) = ann.call("query", Some(&sql), "c3", &go);
    assert!(!err && text.contains("claimed"), "{text}");
}

/// A rebase's failed check says check.back only when it gave its done
/// task back; one held again already says check.fail.
#[test]
fn a_rebase_s_failed_check_says_back_only_when_it_gave_the_task_back() {
    let db = Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db).unwrap()).unwrap();
    let mut t = String::new();
    hub.write(|s| {
        s.add_task(1, "x", "alice", None, None)?;
        s.claim(1, "alice", &mut t)?;
        s.done(1, "alice", None, None, &mut t)
    })
    .unwrap();
    let about = |step: &str| About::of("alice", Some(1), Some(step));
    let steps = |hub: &Hub| {
        let mut out = String::new();
        hub.write(|s| s.query("SELECT step FROM messages WHERE kind = 'check' ORDER BY id", 4000, &mut out)).unwrap();
        out
    };
    rebase_failed(&hub, 1, "alice", "✗ task 1", about).unwrap();
    assert!(steps(&hub).contains("check.back"), "{}", steps(&hub));
    // held by alice again: no task goes back
    rebase_failed(&hub, 1, "alice", "✗ task 1", about).unwrap();
    let said = steps(&hub);
    assert_eq!((said.matches("check.back").count(), said.matches("check.fail").count()), (1, 1), "{said}");
}

#[test]
fn a_local_member_moves_lines_in_its_own_worktree_and_a_stop_ends_the_lock_wait() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    paths.make_data().unwrap();
    let db = Database::open(&paths.dsn).unwrap();
    store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap();
    let go = AtomicBool::new(false);
    let args = RawValue::from_string(r#"{"source":"a.rs","target":"b.rs","first":2,"last":2,"first_text":"two","last_text":"two","at":"end"}"#.into()).unwrap();
    let (text, err) = ann.call("move_lines", Some(&args), "c1", &go);
    assert!(err && text.contains("only in your own worktree"), "{text}");
    let tree = paths.data.join("worktrees/ann");
    std::fs::create_dir_all(&tree).unwrap();
    std::fs::write(tree.join("a.rs"), "one\ntwo\n").unwrap();
    std::fs::write(tree.join("b.rs"), "zero\n").unwrap();
    let lock = hub.moves.edit_lock(&tree).unwrap();
    let held = lock.lock().unwrap();
    let stop = AtomicBool::new(false);
    let (text, err) = thread::scope(|s| {
        s.spawn(|| {
            thread::sleep(Duration::from_millis(100));
            stop.store(true, Ordering::Relaxed);
        });
        ann.call("move_lines", Some(&args), "c2", &stop)
    });
    drop(held);
    assert!(err && text.contains("stopped"), "{text}");
    assert_eq!(std::fs::read_to_string(tree.join("a.rs")).unwrap(), "one\ntwo\n");
    let (text, err) = ann.call("move_lines", Some(&args), "c3", &go);
    assert!(!err && text == "Moved 1 lines from a.rs to b.rs:2–2.", "{text}");
    assert_eq!(std::fs::read_to_string(tree.join("a.rs")).unwrap(), "one\n");
    assert_eq!(std::fs::read_to_string(tree.join("b.rs")).unwrap(), "zero\ntwo\n");
    assert!(paths.data.join("moves").is_dir() && !paths.data.join("moves/ann.json").exists());
}

#[test]
fn a_local_member_joins_calls_tools_and_leaves_with_its_read_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    paths.make_data().unwrap();
    let db = Database::open(&paths.dsn).unwrap();
    store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap();
    assert!(hub.online_slot("ann").is_some());
    assert!(Local::join(hub.clone(), &paths, "ann").is_err(), "one connection a member");
    hub.post("bob", "question", "@ann does it build?").unwrap();
    let stop = &AtomicBool::new(false);
    let (text, err) = ann.call("read", None, "c1", stop);
    assert!(!err && text.contains("does it build?"), "{text}");
    ann.kept(true);
    let post = RawValue::from_string(r#"{"kind":"answer","body":"it builds"}"#.into()).unwrap();
    let (text, err) = ann.call("post", Some(&post), "c2", stop);
    assert!(!err, "{text}");
    hub.post("bob", "question", "@ann and the tests?").unwrap();
    let (text, err) = ann.call("read", None, "c3", stop);
    assert!(!err && text.contains("and the tests?") && !text.contains("it builds"), "{text}");
    ann.kept(true);
    let (text, err) = ann.call("wait", None, "c4", stop);
    assert!(err && text == MANAGED_WAIT, "{text}");
    let seen = ann.conn.seen();
    drop(ann);
    assert!(hub.online_slot("ann").is_none());
    let (_, kept) = Session::new(Database::open(&paths.dsn).unwrap()).unwrap().join("ann").unwrap();
    assert_eq!(kept, seen, "its read position is kept when it leaves");
}

/// A refusal a hook kept on disk is in the refusals table at the next query.
#[test]
fn a_query_reads_the_refusals_kept_since_the_last() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    paths.make_data().unwrap();
    let db = Database::open(&paths.dsn).unwrap();
    store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap();
    crate::rules::refusals::record(&paths.data, "bob", "claude", "Bash", &serde_json::json!({"command": "sed -i s/a/b/ f"}), "in-place", "no");
    let sql = RawValue::from_string(r#"{"sql":"SELECT member, provider, rule, sample FROM refusals"}"#.into()).unwrap();
    let (text, err) = ann.call("query", Some(&sql), "c1", &AtomicBool::new(false));
    assert!(!err, "{text}");
    assert_eq!(text, "member | provider | rule | sample\nbob | claude | in-place | sed -i s/a/b/ f");
}

#[test]
fn a_member_outside_the_shell_audience_can_query_the_result() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    paths.make_data().unwrap();
    let db = Database::open(&paths.dsn).unwrap();
    store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    let mut bob = Local::join(hub.clone(), &paths, "bob").unwrap();
    hub.shell_result("user", "One line of output", true).unwrap();
    let stop = AtomicBool::new(false);
    let (text, err) = bob.call("read", None, "c1", &stop);
    assert!(!err && !text.contains("One line of output"), "{text}");
    let sql = RawValue::from_string(r#"{"sql":"SELECT body FROM messages WHERE kind = 'shell'"}"#.into()).unwrap();
    let (text, err) = bob.call("query", Some(&sql), "c2", &stop);
    assert!(!err, "{text}");
    assert_eq!(text, "body\nOne line of output");
}

/// What a wake read before its program wrote it is not the connection's
/// read: a read of its own after the write failed has the messages, and a
/// leave while a write waits does not store them.
#[test]
fn an_unwritten_wake_read_is_not_the_connection_s() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    paths.make_data().unwrap();
    let db = Database::open(&paths.dsn).unwrap();
    store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap();
    let stop = &AtomicBool::new(false);
    let first = hub.post("bob", "say", "@ann first").unwrap();
    let (_, mark) = read_for(&hub, "ann", false).unwrap();
    assert!(ann.conn.seen() < first);
    mark.written(false);
    let (text, err) = ann.call("read", None, "c1", stop);
    assert!(!err && text.contains("@ann first"), "{text}");
    ann.kept(true);
    let second = hub.post("bob", "say", "@ann second").unwrap();
    let (_, mark) = read_for(&hub, "ann", false).unwrap();
    drop(ann);
    drop(mark);
    let (_, kept) = Session::new(Database::open(&paths.dsn).unwrap()).unwrap().join("ann").unwrap();
    assert!((first..second).contains(&kept), "{kept}");
}

/// A read of the member's own whose reply is not written, with no new
/// message in it: the next read has the change to review and the whole
/// board again.
#[test]
fn an_own_read_not_written_gives_back_its_change_and_board() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    paths.make_data().unwrap();
    let db = Database::open(&paths.dsn).unwrap();
    store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap();
    let stop = &AtomicBool::new(false);
    ann.call("read", None, "c0", stop);
    ann.kept(true);
    hub.write(|s| {
        let mut title = String::new();
        s.add_task(1, "t1", "bob", None, None)?;
        s.claim(1, "bob", &mut title)?;
        s.done_as(1, "bob", None, Some("ann"), false, Some("c"), &mut title)?;
        stoolap::Result::Ok(())
    })
    .unwrap();
    hub.set_change(1, "ann", "diff one".into(), "c1".into(), true);
    let (text, _) = ann.call("read", None, "c1", stop);
    assert!(text.contains("run `c1`") && !text.contains(crate::runtime::hub::BOARD_UNCHANGED), "{text}");
    ann.kept(false);
    let (text, _) = ann.call("read", None, "c2", stop);
    assert!(text.contains("run `c1`") && !text.contains(crate::runtime::hub::BOARD_UNCHANGED), "{text}");
    ann.kept(true);
    let (text, _) = ann.call("read", None, "c3", stop);
    assert!(!text.contains("run `c1`") && text.contains(crate::runtime::hub::BOARD_UNCHANGED), "{text}");
}

/// A member's own read is stored once its reply is written: a reply its
/// closed connection did not take leaves the messages unread, also after
/// the leave; a reply written is not read again on the next connection.
#[test]
fn an_own_read_whose_reply_is_not_written_stays_unread() {
    use serde_json::{Value, json};
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("socket"));
    let (hub, _server) = start(&paths).unwrap();
    let connect = || {
        // the last connection must have left
        for _ in 0..500 {
            if hub.online_slot("ann").is_none() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let sock = ipc::connect(&paths.sock).unwrap();
        ipc::read_timeout(&sock, Some(Duration::from_secs(5))).unwrap();
        writeln!(&sock, "collab-hello ann managed").unwrap();
        writeln!(&sock, "{}", json!({"jsonrpc":"2.0", "id":0, "method":"ping"})).unwrap();
        let mut sock = BufReader::new(sock);
        let mut line = String::new();
        sock.read_line(&mut line).unwrap();
        assert!(line.contains(r#""id":0"#), "{line}");
        sock
    };
    let read = json!({"jsonrpc":"2.0", "id":1, "method":"tools/call", "params":{"name":"read", "arguments":{}}});
    let reply = |mut sock: BufReader<Stream>| {
        writeln!(sock.get_ref(), "{read}").unwrap();
        let mut line = String::new();
        sock.read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        v["result"]["content"][0]["text"].as_str().unwrap().to_owned()
    };
    hub.post("bob", "say", "@ann first").unwrap();
    // the connection closes before collab writes the reply: the read
    // waits for the hub's lock, held here until the close. A drop closes a
    // named pipe at once only when it has no clone and is flushed: else
    // another thread closes it later, and the reply can still be written.
    let sock = connect();
    let line = read.to_string();
    hub.read(move |_| {
        writeln!(sock.get_ref(), "{line}").unwrap();
        #[cfg(windows)]
        {
            let Stream::NamedPipe(pipe) = sock.get_ref();
            pipe.inner().flush().unwrap();
        }
        drop(sock);
    });
    let text = reply(connect());
    assert!(text.contains("@ann first"), "{text}");
    let text = reply(connect());
    assert!(!text.contains("@ann first"), "{text}");
}

#[test]
fn a_read_leaves_out_what_its_reader_did_and_a_review_s_title() {
    let t = |author, kind, body| told("claude", author, kind, body, None, None).map(Cow::into_owned);
    // its own posts and collab's notices of what it did
    assert_eq!(t("claude", "plan", "a plan"), None);
    for kind in ["task", "claim", "done", "ready", "join", "leave", "review"] {
        assert_eq!(t(SYSTEM, kind, "@claude claimed task 9: x"), None, "{kind}");
    }
    // a dropped connection reopened what it held: that it reads
    assert_eq!(t(SYSTEM, "leave", "@claude left; reopened task 3, 4").as_deref(), Some("@claude left; reopened task 3, 4"));
    // another's join and leave, as the online line says who is there;
    // but a leave that reopened tasks, which are on the board again
    assert_eq!(t(SYSTEM, "join", "@bob joined"), None);
    assert_eq!(t(SYSTEM, "leave", "@bob left"), None);
    for body in ["@bob left; reopened task 3", "@bob is not a member; reopened task 3"] {
        assert_eq!(t(SYSTEM, "leave", body).as_deref(), Some(body));
    }
    // its restart's ask it made; what came of it it reads
    assert_eq!(t(SYSTEM, "restart", "@claude asks collab to restart: 41 is in"), None);
    for body in [
        "@claude the build for your restart failed; collab goes on as it is:\nerror",
        "@claude your restart waits for these turns to end, each with its time so far: @bob 4m. collab gives the restart up after it waits 10m.",
        "@claude your restart waited 10m and was given up. These turns did not end, each with its time so far: @bob 14m. collab goes on as it is. Call restart again after these turns end.",
    ] {
        assert_eq!(t(SYSTEM, "restart", body).as_deref(), Some(body));
    }
    // another's restart that waits for its turn it reads whole too
    let waits =
        "@bob your restart waits for these turns to end, each with its time so far: @claude 4m, @alice 12s. collab gives the restart up after it waits 10m.";
    assert_eq!(t(SYSTEM, "restart", waits).as_deref(), Some(waits));
    // its own review it wrote; another's, or a review of its task, it reads
    assert_eq!(t(SYSTEM, "review", "@claude approved task 9 by @bob: ok"), None);
    assert_eq!(t(SYSTEM, "claim", "@claudette claimed task 9: x").as_deref(), Some("@claudette claimed task 9: x"));
    assert_eq!(t("alice", "plan", "a plan").as_deref(), Some("a plan"));
    // a title with parentheses of its own goes whole, the note and findings stay
    let review = format!("@alice approved task 216 by @claude (Logo (ann #85, poll 8/9): the rings): ok (it reads)\n- a.rs:1 x{APPROVED_END}");
    assert_eq!(t(SYSTEM, "review", &review).as_deref(), Some("@alice approved task 216 by @claude: ok (it reads)\n- a.rs:1 x"));
    let back = format!("@collab sent back task 2 by @alice (lexer): its check failed{SENT_BACK_END}");
    assert_eq!(t(SYSTEM, "review", &back).as_deref(), Some("@collab sent back task 2 by @alice: its check failed"));
    // one it cannot read the title of stays as it is
    assert_eq!(t(SYSTEM, "review", "@alice approved task 3 by @bob (open: x").as_deref(), Some("@alice approved task 3 by @bob (open: x"));
    // another's work it neither reviews nor owns: what happened only
    let done = "@bob finished task 5 at 1a2b3c4 (lexer.rs: the EOF case (tested)); @alice reviews it once its check passes\n- accept: x\nshot: a.png";
    assert_eq!(t(SYSTEM, "done", done).as_deref(), Some("@bob finished task 5 at 1a2b3c4; @alice reviews it once its check passes"));
    // a note over lines, or one that never closes, goes too
    let lines = "@bob finished task 5 at 1a2b3c4 (one\ntwo (2)); @alice reviews it\n- accept: x";
    assert_eq!(t(SYSTEM, "done", lines).as_deref(), Some("@bob finished task 5 at 1a2b3c4; @alice reviews it"));
    assert_eq!(t(SYSTEM, "done", "@bob finished task 5 at 1a2b3c4 (open\nx").as_deref(), Some("@bob finished task 5 at 1a2b3c4"));
    // without a note, a parenthesis further down is no note
    assert_eq!(t(SYSTEM, "done", "@bob finished task 5; @alice reviews it\n- accept: x (y)").as_deref(), Some("@bob finished task 5; @alice reviews it"));
    let review = format!("@alice approved task 5 by @bob: ok\n- nit: a.rs:1 y{APPROVED_END}");
    assert_eq!(t(SYSTEM, "review", &review).as_deref(), Some("@alice approved task 5 by @bob: ok"));
    assert_eq!(t(SYSTEM, "ready", "@bob marked collab/bob ready to merge into master: 1 commit(s), at 1a2b3c4 x"), None);
    assert_eq!(t(SYSTEM, "check", "✓ task 5 at 1a2b3c4: project check passed in 10s: @alice reviews it"), None);
    // ... but whole for its reviewer, and a failed check for everyone
    let mine = done.replace("@alice", "@claude");
    assert_eq!(t(SYSTEM, "done", &mine).as_deref(), Some(mine.as_str()));
    assert!(t(SYSTEM, "check", "✓ task 5 at 1a2b3c4: project check passed in 10s: @claude reviews it").is_some());
    assert!(t(SYSTEM, "check", "✗ task 5's check failed: a test").is_some());
    // @claudette is not @claude
    assert!(!mentions("@claudette reviews it", "claude") && mentions("by @claude: ok", "claude"));
}

#[cfg(target_os = "linux")]
#[test]
fn startup_and_cancel_do_not_wait_for_a_full_neighbor_socket_queue() {
    use std::os::fd::AsRawFd;

    let tmp = tempfile::tempdir().unwrap();
    let neighbor = tmp.path().join("collab-neighbor.sock");
    let listener = ipc::bind(&neighbor).unwrap();
    // SAFETY: listen operates on the open listener and changes its backlog.
    assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 0) }, 0);
    let _queued = ipc::connect(&neighbor).unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("collab-own.sock"));
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let same = Paths::new(paths.root.clone(), neighbor.clone());
        let collision = bind(&same, || false).unwrap_err().kind();
        let before = bind(&paths, || true).unwrap_err().kind();
        let polls = std::cell::Cell::new(0);
        let during = bind(&paths, || {
            polls.set(polls.get() + 1);
            polls.get() == 3
        })
        .unwrap_err()
        .kind();
        let left_no_socket = !paths.sock.exists();
        let (_, server) = start(&paths).unwrap();
        server.close().unwrap();
        tx.send((collision, before, during, left_no_socket, neighbor.exists())).unwrap();
    });
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        (io::ErrorKind::AlreadyExists, io::ErrorKind::Interrupted, io::ErrorKind::Interrupted, true, true)
    );
    drop(listener);
}

#[test]
fn own_lines_leave_out_where_and_give_none_for_a_binary_file() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let git = |args: &[&str]| assert!(git(root, &[&["-c", "user.name=t", "-c", "user.email=t@t"][..], args].concat()).is_some(), "git {args:?}");
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(root.join("f"), "a\nb\n-- c\n").unwrap();
    git(&["add", "f"]);
    git(&["commit", "-q", "-m", "base"]);
    git(&["checkout", "-q", "-b", "x"]);
    std::fs::write(root.join("f"), "a\nB\n").unwrap();
    git(&["commit", "-q", "-am", "x"]);
    git(&["checkout", "-q", "main"]);
    // a taken-out line that starts with "--" is a line of its own
    let own_lines = |commit: &str| own_lines(root, commit, MainFlow::Local);
    let lines = own_lines("x").unwrap();
    assert_eq!(lines, ["diff --git a/f b/f", " a", "-b", "--- c", "+B"]);
    // the same line added in another place is another change
    git(&["checkout", "-q", "-b", "y"]);
    std::fs::write(root.join("f"), "a\nb\n-- c\nX\n").unwrap();
    git(&["commit", "-q", "-am", "y"]);
    git(&["checkout", "-q", "-b", "z", "main"]);
    std::fs::write(root.join("f"), "X\na\nb\n-- c\n").unwrap();
    git(&["commit", "-q", "-am", "z"]);
    git(&["checkout", "-q", "main"]);
    assert_ne!(own_lines("y"), own_lines("z"));
    git(&["checkout", "-q", "x"]);
    std::fs::write(root.join("p.png"), [0u8, 159, 146, 150]).unwrap();
    git(&["add", "p.png"]);
    git(&["commit", "-q", "-m", "png"]);
    git(&["checkout", "-q", "main"]);
    assert!(own_lines("x").is_none());
}

#[test]
fn own_lines_do_not_carry_an_executable_bit_or_symlink_mode() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let run = |args: &[&str]| git(root, &[&["-c", "user.name=t", "-c", "user.email=t@t"][..], args].concat()).unwrap_or_else(|| panic!("git {args:?}"));
    run(&["init", "-qb", "main"]);
    std::fs::write(root.join("f"), "before\n").unwrap();
    run(&["add", "f"]);
    run(&["commit", "-qm", "base"]);
    run(&["switch", "-qc", "edit"]);
    std::fs::write(root.join("f"), "after\n").unwrap();
    std::fs::write(root.join("link"), "f").unwrap();
    run(&["add", "f", "link"]);
    run(&["commit", "-qm", "edit and add a regular file"]);

    // Stage modes directly so this test does not depend on filesystem support.
    run(&["switch", "-qc", "exec"]);
    run(&["update-index", "--chmod=+x", "f"]);
    run(&["commit", "-qm", "make the edited file executable"]);
    run(&["switch", "-qfc", "symlink", "edit"]);
    let blob = run(&["rev-parse", "edit:link"]);
    run(&["update-index", "--cacheinfo", &format!("120000,{blob},link")]);
    run(&["commit", "-qm", "add a symlink instead of a regular file"]);
    run(&["switch", "-qf", "main"]);

    let [edit, exec, symlink] = ["edit", "exec", "symlink"].map(|branch| own_lines(root, branch, MainFlow::Local).unwrap());
    assert!(edit != exec && edit != symlink, "edit: {edit:?}, exec: {exec:?}, symlink: {symlink:?}");
}

/// A repository with a worktree in its `data` for each member of a group, on
/// the member's `collab/` branch.
struct Trees(tempfile::TempDir);

impl Trees {
    fn new(members: &[&str]) -> Trees {
        let t = Trees(tempfile::tempdir().unwrap());
        t.git(t.0.path(), &["init", "-q", "-b", "main"]);
        t.git(t.0.path(), &["commit", "-q", "--allow-empty", "-m", "base"]);
        for m in members {
            t.git(t.0.path(), &["worktree", "add", "-q", "-b", &format!("collab/{m}"), &t.tree(m).to_string_lossy()]);
        }
        t
    }

    fn tree(&self, member: &str) -> PathBuf {
        self.0.path().join("data/worktrees").join(member)
    }

    fn git(&self, dir: &Path, args: &[&str]) {
        assert!(git(dir, &[&["-c", "user.name=t", "-c", "user.email=t@t"][..], args].concat()).is_some(), "git {args:?}");
    }

    fn commit(&self, member: &str, file: &str) {
        let dir = self.tree(member);
        std::fs::write(dir.join(file), member).unwrap();
        self.git(&dir, &["add", file]);
        self.git(&dir, &["commit", "-q", "-m", file]);
    }

    /// What a claim of `name`'s says of the others; @bob holds task 7.
    fn overlap(&self, name: &str) -> String {
        self.overlap_until(name, &|| false)
    }

    fn overlap_until(&self, name: &str, stop: &dyn Fn() -> bool) -> String {
        let held = [store::Held { id: 7, review: false, owner: "bob".into(), reviewer: None, title: "x".into(), no_commit: false }];
        let mut out = String::new();
        // not in the order of their names
        let members = ["claude".into(), "bob".into(), "alice".into()];
        overlap(self.0.path(), &self.0.path().join("data"), name, MainFlow::Local, &members, &held, stop, &mut out);
        out
    }
}

#[cfg(unix)]
#[test]
fn a_stop_ends_the_overlap_before_it_starts_and_in_each_git_it_waits_for() {
    use std::os::unix::fs::OpenOptionsExt;
    let t = Trees::new(&["alice", "bob"]);
    t.commit("bob", "tui.rs");
    assert!(t.overlap("alice").contains("tui.rs"));
    assert_eq!(t.overlap_until("alice", &|| true), "");
    // a HEAD that is a pipe holds the git that reads it: rev-parse reads the
    // worktree's, diff the main checkout's
    for head in [".git/worktrees/alice/HEAD", ".git/HEAD"] {
        let head = t.0.path().join(head);
        let text = std::fs::read(&head).unwrap();
        std::fs::remove_file(&head).unwrap();
        assert!(std::process::Command::new("mkfifo").arg(&head).status().unwrap().success());
        // it opens to write only while a git reads it: the stop comes then
        let held = std::cell::RefCell::new(None);
        let stop = || {
            let mut held = held.borrow_mut();
            if held.is_none() {
                *held = std::fs::OpenOptions::new().write(true).custom_flags(libc::O_NONBLOCK).open(&head).ok();
            }
            held.is_some()
        };
        let start = Instant::now();
        assert_eq!(t.overlap_until("alice", &stop), "");
        assert!(held.borrow().is_some(), "no git read {}", head.display());
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
        std::fs::remove_file(&head).unwrap();
        std::fs::write(&head, text).unwrap();
    }
    assert!(t.overlap("alice").contains("tui.rs"));
}

#[test]
fn a_claim_and_a_done_name_the_files_others_unmerged_branches_change() {
    let t = Trees::new(&["alice", "bob", "claude", "carol"]);
    // nothing unmerged anywhere: nothing to say
    assert_eq!(t.overlap("alice"), "");
    t.commit("bob", "tui.rs");
    t.commit("bob", "b");
    // just claimed, with nothing of its own: all that others change
    assert_eq!(t.overlap("alice"), "\nOthers' unmerged branches change these files; work there may conflict:\n- @bob: task 7, b, tui.rs");
    t.commit("claude", "c");
    assert_eq!(t.overlap("alice"), "\nOthers' unmerged branches change these files; work there may conflict:\n- @bob: task 7, b, tui.rs\n- @claude: c");
    // its own changes: only the files both change
    t.commit("alice", "tui.rs");
    // one gone from the group: its branch is no one's work
    t.commit("carol", "tui.rs");
    assert_eq!(t.overlap("alice"), "\nYour branch changes files others' unmerged branches change too; a rebase may conflict:\n- @bob: task 7, tui.rs");
    // none shared: nothing
    assert_eq!(t.overlap("claude"), "");
}

#[test]
fn an_overlap_is_of_the_work_in_each_worktree_not_of_the_members_branch() {
    let t = Trees::new(&["alice", "bob"]);
    // @bob's old work stays on its collab/ branch, 56 files of it
    for i in 0..56 {
        std::fs::write(t.tree("bob").join(format!("old{i}")), "").unwrap();
    }
    t.git(&t.tree("bob"), &["add", "."]);
    t.git(&t.tree("bob"), &["commit", "-q", "-m", "old"]);
    t.git(&t.tree("bob"), &["switch", "-q", "-c", "fix-b", "main"]);
    t.git(&t.tree("alice"), &["switch", "-q", "-c", "fix-a", "main"]);
    assert_eq!(t.overlap("alice"), "");
    t.commit("alice", "tui.rs");
    assert_eq!(t.overlap("alice"), "");
    // the same file on both separate branches, and on a detached HEAD
    let shared = "\nYour branch changes files others' unmerged branches change too; a rebase may conflict:\n- @bob: task 7, tui.rs";
    t.commit("bob", "tui.rs");
    assert_eq!(t.overlap("alice"), shared);
    t.git(&t.tree("bob"), &["switch", "-q", "--detach"]);
    assert_eq!(t.overlap("alice"), shared);
}

#[test]
fn an_overlap_leaves_out_a_member_with_no_worktree_git_can_read() {
    // @claude has none
    let t = Trees::new(&["alice", "bob"]);
    t.commit("alice", "tui.rs");
    t.commit("bob", "tui.rs");
    assert!(t.overlap("alice").ends_with("\n- @bob: task 7, tui.rs"));
    assert_eq!(t.overlap("claude"), "");
    let link = t.tree("bob").join(".git");
    std::fs::write(&link, "gitdir: /nowhere\n").unwrap();
    assert_eq!((t.overlap("alice"), t.overlap("bob")), Default::default());
    // no .git: not the HEAD of the repository its folder is in
    std::fs::remove_file(&link).unwrap();
    assert_eq!((t.overlap("alice"), t.overlap("bob")), Default::default());
}

#[test]
fn a_done_missing_its_marked_shot_or_metric_goes_back_and_an_unmarked_one_goes_on() {
    let db = Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db).unwrap()).unwrap();
    hub.write(|s| {
        s.add_task(1, "x", "maple", None, Some("shot: the card in both front ends\nmetric: frame time before and after"))?;
        s.claim(1, "ann", &mut String::new())?;
        // what reads as a shot or a measurement but has no marker
        s.add_task(2, "y", "maple", None, Some("Done'da iki ön yüzün çekimi\nmeasure the frame time"))?;
        s.claim(2, "ann", &mut String::new()).map(|_| ())
    })
    .unwrap();
    let why = |id, shot| done_evidence(&hub, id, "ann", shot, &hub.write(|s| s.accept(id)).unwrap()).unwrap().err();
    assert_eq!(
        why(1, true).unwrap(),
        "task 1's accept asks for a measurement (\"metric: frame time before and after\"). Record it with metric on task 1, then call done again."
    );
    // another member's metric is not its owner's
    hub.write(|s| s.add_metric(1, "bob", "frame_ms", 1.0, None, None, None).map(|_| ())).unwrap();
    assert!(why(1, true).is_some());
    hub.write(|s| s.add_metric(1, "ann", "frame_ms", 1.0, None, None, None).map(|_| ())).unwrap();
    assert_eq!(why(1, true), None);
    // a shot given on an earlier done of the task counts
    assert_eq!(
        why(1, false).unwrap(),
        "task 1's accept asks for a shot (\"shot: the card in both front ends\"). Call done again with shot, a png in your worktree."
    );
    hub.notice_to("done", "@ann finished task 1 at 1a2b3c4 (n)\nshot: /d/shots/task-1-1.png", None, About::of("ann", Some(1), Some("done.check"))).unwrap();
    assert_eq!(why(1, false), None);
    assert_eq!(why(2, false), None);
}

#[test]
fn a_done_refusal_lists_both_missing_evidence_types() {
    let db = Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db).unwrap()).unwrap();
    let accept = "shot: before and after\nmetric: frame time";
    let why = done_evidence(&hub, 1, "ann", false, accept).unwrap().err().unwrap();
    assert_eq!(
        why,
        "task 1's accept asks for a shot (\"shot: before and after\") and a measurement (\"metric: frame time\"). \
         Record it with metric on task 1, then call done again with shot, a png in your worktree."
    );
}

#[test]
fn a_parent_done_can_use_evidence_from_two_approved_parts() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    assert!(git(root, &["init", "-q", "-b", "main"]).is_some());
    let paths = Paths::new(root.to_owned(), root.join("sock"));
    paths.make_data().unwrap();
    let db = Database::open(&paths.dsn).unwrap();
    store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    let mut carol = Local::join(hub.clone(), &paths, "carol").unwrap();
    let _maple = Local::join(hub.clone(), &paths, "maple").unwrap();
    let accept = "shot: before and after\nmetric: frame time";
    hub.write(|s| {
        s.add_task(1, "parent", "maple", None, Some(accept))?;
        assert!(s.claim(1, "carol", &mut String::new())?.is_none());
        for (id, title, owner) in [(2, "capture", "ann"), (3, "measure", "bob")] {
            s.add_task(id, title, "maple", Some(1), None)?;
            assert!(s.claim(id, owner, &mut String::new())?.is_none());
            assert!(s.done_as(id, owner, None, Some("maple"), true, None, &mut String::new())?.is_none());
            assert!(s.review(id, true, "checked")?);
        }
        s.add_metric(3, "ann", "frame_ms", 1.0, None, None, None).map(|_| ())
    })
    .unwrap();
    hub.notice_to("done", "@ann finished task 2\nshot: /d/shots/task-2-1.png", None, About::of("ann", Some(2), Some("done.review"))).unwrap();
    let go = AtomicBool::new(false);
    let done = RawValue::from_string(r#"{"id":1,"note":"n","no_commit":true}"#.into()).unwrap();
    let (text, err) = carol.call("done", Some(&done), "missing", &go);
    assert!(err && text.contains("Record it with metric on task 1") && text.ends_with("\nEvidence: shot from task 2."), "{text}");

    hub.write(|s| s.add_metric(3, "bob", "frame_ms", 1.0, None, None, None)).unwrap();
    let own = done_evidence(&hub, 1, "carol", true, accept).unwrap().unwrap();
    let mut sources = String::new();
    own.write_sources(&mut sources);
    assert_eq!(sources, "\nEvidence: metric from task 3.");

    let (tx, posts) = mpsc::channel();
    hub.set_listener(tx);
    let (text, err) = carol.call("done", Some(&done), "done", &go);
    assert!(!err, "{text}");
    let post = posts.try_iter().find(|p| p.kind == "done" && p.about.task == Some(1)).unwrap();
    assert_eq!(post.about.whom.as_deref(), Some("maple"));
    assert!(post.body.ends_with("\nEvidence: shot from task 2, metric from task 3."), "{}", post.body);
    assert!(!paths.data.join("shots").exists());
}

/// A subtask added while `done` runs, after its first look at the board:
/// the task is not finished, and the subtask's parent stays claimed.
#[test]
fn a_subtask_added_during_done_keeps_its_parent_from_finishing() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    assert!(git(root, &["init", "-q", "-b", "main"]).is_some());
    let paths = Paths::new(root.to_owned(), root.join("sock"));
    paths.make_data().unwrap();
    let db = Database::open(&paths.dsn).unwrap();
    store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    let mut carol = Local::join(hub.clone(), &paths, "carol").unwrap();
    let _maple = Local::join(hub.clone(), &paths, "maple").unwrap();
    hub.write(|s| {
        s.add_task(1, "parent", "maple", None, None)?;
        s.claim(1, "carol", &mut String::new()).map(|_| ())
    })
    .unwrap();
    let added = hub.clone();
    super::tools::BEFORE_DONE_WRITE.with(|f| *f.borrow_mut() = Some(Box::new(move || added.write(|s| s.add_task(2, "part", "maple", Some(1), None)).unwrap())));
    let done = RawValue::from_string(r#"{"id":1,"note":"n","no_commit":true}"#.into()).unwrap();
    let (text, err) = carol.call("done", Some(&done), "d", &AtomicBool::new(false));
    super::tools::BEFORE_DONE_WRITE.with(|f| f.borrow_mut().take());
    assert!(err && text.contains("task 1 is not finished: its subtasks 2 are still on the board"), "{text}");
    assert_eq!(hub.read(|s| s.task(1)).unwrap().unwrap().0, "claimed");
}

#[test]
fn only_approved_direct_parts_supply_evidence() {
    let db = Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db).unwrap()).unwrap();
    hub.write(|s| {
        s.add_task(1, "parent", "maple", None, None)?;
        s.add_task(2, "other parent", "maple", None, None)?;
        for (id, parent) in [(3, 1), (4, 2), (5, 3), (6, 1), (7, 1), (8, 1)] {
            s.add_task(id, "part", "maple", Some(parent), None)?;
            assert!(s.claim(id, "ann", &mut String::new())?.is_none());
            assert!(s.done(id, "ann", None, Some("maple"), &mut String::new())?.is_none());
            assert!(s.review(id, id != 6 && id != 8, "checked")?);
            s.add_metric(id, "ann", "frame_ms", 1.0, None, None, None)?;
        }
        // Task 3 was approved once but now waits for another review.
        assert!(s.done(3, "ann", None, Some("maple"), &mut String::new())?.is_none());
        assert!(s.drop_task(8, "ann", "not needed", &mut String::new())?.is_none());
        Ok::<_, stoolap::Error>(())
    })
    .unwrap();
    for id in 3..=8 {
        let body = format!("@ann finished task {id}\nshot: /d/shots/task-{id}-1.png");
        hub.notice_to("done", &body, None, About::of("ann", Some(id), Some("done.review"))).unwrap();
    }
    hub.check_start(7, "check");
    for shot in [true, false] {
        assert_eq!(hub.part_evidence(1, shot).unwrap(), None);
        assert_eq!(hub.part_evidence(2, shot).unwrap(), Some(4));
    }
    hub.check_end(7, "check");
    for shot in [true, false] {
        assert_eq!(hub.part_evidence(1, shot).unwrap(), Some(7));
    }
}

#[test]
fn a_refused_done_says_why_records_done_refused_and_wakes_no_reviewer() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    assert!(git(root, &["init", "-q", "-b", "main"]).is_some());
    let paths = Paths::new(root.to_owned(), root.join("sock"));
    paths.make_data().unwrap();
    let db = Database::open(&paths.dsn).unwrap();
    store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    let mut ann = Local::join(hub, &paths, "ann").unwrap();
    let go = AtomicBool::new(false);
    let task = RawValue::from_string(r#"{"title":"x","claim":true,"accept":["metric: frame time"]}"#.into()).unwrap();
    let (text, err) = ann.call("task", Some(&task), "c1", &go);
    assert!(!err, "{text}");
    // a valid shot with the metric missing: refused before collab keeps a copy
    let tree = paths.data.join("worktrees/ann");
    std::fs::create_dir_all(&tree).unwrap();
    std::fs::write(tree.join("p.png"), [0u8, 159, 146, 150]).unwrap();
    let done = RawValue::from_string(r#"{"id":1,"note":"n","shot":"p.png"}"#.into()).unwrap();
    let (text, err) = ann.call("done", Some(&done), "c2", &go);
    assert!(err && text.starts_with("task 1's accept asks for a measurement"), "{text}");
    assert!(!paths.data.join("shots").exists());
    let sql = RawValue::from_string(r#"{"sql":"SELECT kind, step FROM messages WHERE task = 1 ORDER BY id"}"#.into()).unwrap();
    let (text, _) = ann.call("query", Some(&sql), "c3", &go);
    assert!(text.contains("refused | done.refused") && text.matches("| done.").count() == 1 && !text.contains("review"), "{text}");
    let sql = RawValue::from_string(r#"{"sql":"SELECT status, reviewer FROM tasks WHERE id = 1"}"#.into()).unwrap();
    let (text, _) = ann.call("query", Some(&sql), "c4", &go);
    assert!(text.contains("claimed | NULL"), "{text}");
}

/// A done is refused before its check while tracked files are not
/// committed, or while the branch has all unmerged commits of the member's
/// other task that was sent back, also rebased. Untracked files, a task in
/// review, the task's parent, merged work, a sent-back task taken out from
/// above the task's commits, no_commit and a PR do not stop it.
#[cfg(unix)]
#[test]
fn a_done_with_uncommitted_files_or_another_task_s_commit_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let paths = Paths::new(root.to_owned(), root.join("sock"));
    paths.make_data().unwrap();
    let tree = paths.data.join("worktrees/ann");
    let git_in =
        |dir: &Path, args: &[&str]| git(dir, &[&["-c", "user.name=t", "-c", "user.email=t@t"][..], args].concat()).unwrap_or_else(|| panic!("git {args:?}"));
    let commit = |file: &str| {
        std::fs::write(tree.join(file), file).unwrap();
        git_in(&tree, &["add", file]);
        git_in(&tree, &["commit", "-q", "-m", file]);
        git_in(&tree, &["rev-parse", "HEAD"])
    };
    git_in(root, &["init", "-q", "-b", "main"]);
    std::fs::write(root.join("f"), "base").unwrap();
    git_in(root, &["add", "f"]);
    git_in(root, &["commit", "-q", "-m", "base"]);
    git_in(root, &["worktree", "add", "-q", "-b", "collab/ann", tree.to_str().unwrap()]);
    let db = Database::open(&paths.dsn).unwrap();
    store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    // sent back: 4, merged into main as a rebase does (a new commit); 1;
    // 3, the parent of 2; 7, written on top of 2. 6 is in review.
    let (merged, other, part, rev, _own, above) = (commit("merged"), commit("other"), commit("part"), commit("rev"), commit("own"), commit("above"));
    // on a main that moved on: a commit of its own, not merged's
    git_in(root, &["commit", "-q", "--allow-empty", "-m", "moved"]);
    git_in(root, &["cherry-pick", &merged]);
    let done_at = [(1, &other), (3, &part), (4, &merged), (6, &rev), (7, &above)];
    hub.write(|s| {
        let mut title = String::new();
        for (id, parent) in [(1, None), (3, None), (2, Some(3)), (4, None), (5, None), (6, None), (7, None)] {
            s.add_task(id, "x", "sam", parent, None)?;
            s.claim(id, "ann", &mut title)?;
            if let Some((_, sha)) = done_at.iter().find(|d| d.0 == id) {
                s.done_as(id, "ann", Some("n"), Some("bob"), false, Some(sha), &mut title)?;
                if id != 6 {
                    s.review(id, false, "fix it")?;
                }
            }
        }
        stoolap::Result::Ok(())
    })
    .unwrap();
    for (id, sha) in done_at {
        hub.kept_done_at(id, sha);
    }
    let mut ann = Local::join(hub, &paths, "ann").unwrap();
    let go = AtomicBool::new(false);
    let done = |ann: &mut Local, args: &str| {
        let args = RawValue::from_string(args.into()).unwrap();
        ann.call("done", Some(&args), "c", &go).0
    };
    std::fs::write(tree.join("f"), "changed").unwrap();
    std::fs::write(tree.join("new"), "untracked").unwrap();
    let said = done(&mut ann, r#"{"id":2,"note":"n"}"#);
    assert_eq!(
        said,
        "Task 2 has uncommitted changes in tracked files: f. The check and the review read only commits. \
         Commit or restore these files, then call done again."
    );
    // staged, then undone in the work tree: still not committed
    git_in(&tree, &["add", "f"]);
    std::fs::write(tree.join("f"), "base").unwrap();
    assert_eq!(done(&mut ann, r#"{"id":2,"note":"n"}"#), said);
    git_in(&tree, &["reset", "-q"]);
    let refused = format!(
        "Branch collab/ann contains task 1 ({}), which was sent back. An approval would merge it too. \
         Keep its commits on another branch, rebase collab/ann on main with only the commits of task 2, then call done again.",
        &other[..7]
    );
    assert_eq!(done(&mut ann, r#"{"id":2,"note":"n"}"#), refused);
    // with no commit or as a PR: neither is read
    std::fs::write(tree.join("f"), "changed").unwrap();
    assert!(done(&mut ann, r#"{"id":5,"note":"n","pr":7}"#).starts_with("Cannot verify the target of PR #7:"));
    assert!(done(&mut ann, r#"{"id":5,"note":"n","no_commit":true}"#).starts_with("finished task 5"));
    git_in(&tree, &["checkout", "-q", "f"]);
    // rebased on main, 1 under 2: each commit new, the same patches
    git_in(&tree, &["reset", "-q", "--hard", "main"]);
    git_in(&tree, &["cherry-pick", &other, &part, &rev]);
    assert_ne!(git_in(&tree, &["rev-parse", "HEAD~2"]), other);
    commit("own");
    assert_eq!(done(&mut ann, r#"{"id":2,"note":"n"}"#), refused);
    // a stop before it starts git, and one while git runs: the done is not
    // refused for the dirty tree. The hook that git's diff runs holds it.
    std::fs::write(tree.join("f"), "changed").unwrap();
    let ran = root.join("ran");
    std::fs::write(root.join("hold.sh"), format!("#!/bin/sh\ntouch '{}'\nsleep 30\n", ran.display())).unwrap();
    std::fs::set_permissions(root.join("hold.sh"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    git_in(root, &["config", "core.fsmonitor", root.join("hold.sh").to_str().unwrap()]);
    let others = [SentBack { id: 1, sha: other.clone() }];
    assert_eq!(wrong_delivery(root, &tree, "collab/ann", 2, &others, MainFlow::Local, &|| true), None);
    assert!(!ran.exists(), "git ran after the stop");
    let started = std::time::Instant::now();
    assert_eq!(wrong_delivery(root, &tree, "collab/ann", 2, &others, MainFlow::Local, &|| ran.exists()), None);
    assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
    git_in(root, &["config", "--unset", "core.fsmonitor"]);
    git_in(&tree, &["checkout", "-q", "f"]);
    // 1 taken out; 4's commit as it was before its merge rebased it, its
    // parent 3's, 6's in review and its own, with 7 taken out from above
    // them: 7's commits are there in part only. It goes on.
    git_in(&tree, &["reset", "-q", "--hard", &merged]);
    git_in(&tree, &["cherry-pick", &part, &rev]);
    commit("own");
    assert!(done(&mut ann, r#"{"id":2,"note":"n"}"#).starts_with("finished task 2"));
}

/// A member in its turn when the person cleared the board: its done of the
/// task it held is refused with the note that says why.
#[test]
fn a_done_of_a_task_the_clear_dropped_says_why() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    assert!(git(root, &["init", "-q", "-b", "main"]).is_some());
    let paths = Paths::new(root.to_owned(), root.join("sock"));
    paths.make_data().unwrap();
    let db = Database::open(&paths.dsn).unwrap();
    store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap();
    let go = AtomicBool::new(false);
    let task = RawValue::from_string(r#"{"title":"x","claim":true}"#.into()).unwrap();
    let (text, err) = ann.call("task", Some(&task), "c1", &go);
    assert!(!err, "{text}");
    let mut ids = Vec::new();
    hub.write(|s| s.drop_unfinished("@robin cleared the board with /clear", &mut ids)).unwrap();
    assert_eq!(ids, [1]);
    let done = RawValue::from_string(r#"{"id":1,"note":"n","no_commit":true}"#.into()).unwrap();
    let (text, _) = ann.call("done", Some(&done), "c2", &go);
    assert_eq!(text, "task 1 is dropped by @ann: @robin cleared the board with /clear");
}

#[test]
fn task_names_the_writer_woken_by_its_notice() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    assert!(git(root, &["init", "-q", "-b", "main"]).is_some());
    assert!(git(root, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "base"]).is_some());
    let paths = Paths::new(root.to_owned(), root.join("sock"));
    let (hub, _server) = start(&paths).unwrap();
    let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap();
    hub.set_roster(vec!["ann".into(), "bob".into()]);
    hub.set_roles(vec![("ann".into(), Role::Advisor), ("bob".into(), Role::Writer)]);
    let (tx, posts) = mpsc::channel();
    hub.set_listener(tx);
    let mut add = |id: i64, json: &str, writer: Option<&str>| {
        let args = RawValue::from_string(json.to_owned()).unwrap();
        let (text, error) = ann.call("task", Some(&args), &id.to_string(), &AtomicBool::new(false));
        assert!(!error, "{text}");
        let post = posts.try_iter().find(|post| post.kind == "task").expect("task notice");
        assert_eq!(post.about.task, Some(id));
        assert_eq!(post.about.whom.as_deref(), writer);
        assert_eq!(post.mentions.first().map(String::as_str), writer);
        assert_eq!(text.contains("; woke @"), writer.is_some(), "{text}");
        text
    };
    assert_eq!(add(1, r#"{"title":"Add a parser"}"#, Some("bob")), "added task 1; woke @bob to claim it");
    assert!(add(2, r#"{"title":"Add a test","claim":true}"#, None).starts_with("added task 2; claimed task 2"));
    assert!(add(3, r#"{"title":"Check tomorrow","at":"+1d"}"#, None).starts_with("added task 3, scheduled for "));
    assert!(add(4, r#"{"title":"Follow up","wait_for_task":1}"#, None).starts_with("added task 4"));
    hub.set_role("bob", None);
    assert!(add(5, r#"{"title":"Add a fixture"}"#, None).starts_with("added task 5"));
}

#[test]
fn a_claim_of_a_task_that_follows_one_names_it() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    let (hub, _server) = start(&paths).unwrap();
    std::fs::create_dir_all(paths.data.join("worktrees/ann")).unwrap();
    let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap();
    let mut call = |name: &str, json: String| ann.call(name, Some(&RawValue::from_string(json).unwrap()), "1", &AtomicBool::new(false));
    for title in ["Parser", "Lexer"] {
        hub.add_task(title, "ann", None, &[], i64::MAX, &mut String::new()).unwrap().unwrap();
    }
    hub.write(|s| {
        s.claim(1, "ann", &mut String::new()).unwrap();
        s.done_as(1, "ann", Some("done"), None, true, None, &mut String::new()).unwrap();
    });
    // the reply with its own task's number out, so that two compare
    let mut claim = |id: i64| {
        let (text, error) = call("claim", format!(r#"{{"id":{id}}}"#));
        assert!(!error, "{text}");
        let (_, error) = call("drop", format!(r#"{{"id":{id},"note":"n"}}"#));
        assert!(!error);
        text.replace(&format!("claimed task {id}"), "claimed task N").replace(&format!("{0}ann{0}{id}\n", std::path::MAIN_SEPARATOR), "/ann/N\n")
    };
    let plain = claim(2);
    assert!(!plain.contains("follows"), "{plain}");
    hub.add_task_wait("Docs", "ann", None, Some(1), &[], i64::MAX, None, None, &mut String::new(), None, || false).unwrap().unwrap();
    let line = "\nThis task follows task 1: Parser. `query` shows the note and the messages of task 1.";
    assert_eq!(claim(3), format!("{plain}{line}"));

    // through the tool: a done task, one that is not there and a rename
    let (text, error) = call("task", r#"{"title":"Tests","follows":1,"claim":true}"#.into());
    assert!(!error && text.starts_with("added task 4; claimed task 4") && text.contains(line), "{text}");
    let (text, error) = call("task", r#"{"title":"Tests","follows":9}"#.into());
    assert_eq!((text.as_str(), error), ("There is no task 9.", true));
    let (text, error) = call("task", r#"{"title":"Checks","rename":4,"follows":1}"#.into());
    assert!(error && text.contains("Do not use follows with rename"), "{text}");
}

#[test]
fn task_accept_edits_only_the_authors_open_claimed_or_scheduled_task() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    let (hub, _server) = start(&paths).unwrap();
    let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap();
    let mut bob = Local::join(hub.clone(), &paths, "bob").unwrap();
    let (tx, posts) = mpsc::channel();
    hub.set_listener(tx);
    let call = |local: &mut Local, name, args: serde_json::Value| {
        local.call(name, Some(&RawValue::from_string(args.to_string()).unwrap()), "1", &AtomicBool::new(false))
    };
    let val = |id, accept| serde_json::json!({"id": id, "accept": accept});
    let initial = serde_json::json!({"title":"parser","accept":["old"]});
    assert!(!call(&mut ann, "task", initial).1);
    let (text, err) = call(&mut ann, "task_accept", val(1, vec!["one\ntwo"]));
    assert!(err && text.contains("one line"), "{text}");
    let (text, err) = call(&mut ann, "task_accept", serde_json::json!({"id":1}));
    assert!(err && text.contains("missing field"), "{text}");
    assert!(!call(&mut ann, "task_accept", val(1, vec!["open"])).1);
    assert!(!call(&mut bob, "claim", serde_json::json!({"id":1})).1);
    let (text, err) = call(&mut bob, "task_accept", val(1, vec!["not the author"]));
    assert!(err && text.contains("Only the author"), "{text}");
    assert!(!call(&mut ann, "task_accept", val(1, vec!["claimed", "claimed"])).1);
    let (text, err) = call(&mut ann, "task_accept", val(1, vec![" claimed "]));
    assert!(!err && text.contains("unchanged"), "{text}");
    let notices: Vec<_> = posts.try_iter().filter(|p| p.about.step.as_deref() == Some("task.accept")).collect();
    assert_eq!(notices.len(), 2);
    assert!(notices[0].mentions.is_empty());
    assert_eq!(notices[1].mentions, ["bob"]);
    assert_eq!(notices[1].about.task, Some(1));
    assert_eq!(notices[1].about.whom.as_deref(), Some("bob"));
    assert_eq!(notices[1].body, "@ann changed acceptance criteria for task 1.\nRemoved:\n- open\nAdded:\n- claimed");
    let (text, err) = call(&mut bob, "read", serde_json::json!({}));
    assert!(!err && text.contains(&notices[1].body), "{text}");

    let checks = serde_json::json!({"title":"later","at":"+1h","accept":["old"]});
    assert!(!call(&mut ann, "task", checks).1);
    assert!(!call(&mut ann, "task_accept", val(2, vec![])).1);
    hub.write(|s| {
        assert_eq!(s.task(2).unwrap().unwrap().0, "scheduled");
        assert!(s.accept(2).unwrap().is_empty());
        assert!(s.done(1, "bob", Some("ready"), Some("ann"), &mut String::new()).unwrap().is_none());
    });
    let (text, err) = call(&mut ann, "task_accept", val(1, vec![]));
    assert!(err && text.contains("is review"), "{text}");
    assert!(hub.write(|s| s.review(1, true, "approved")).unwrap());
    let (text, err) = call(&mut ann, "task_accept", val(1, vec![]));
    assert!(err && text.contains("is done"), "{text}");
    let (text, err) = call(&mut ann, "query", serde_json::json!({"sql":"SELECT actor, task, body FROM messages WHERE step = 'task.accept' ORDER BY id"}));
    assert!(!err && text.contains("ann | 1 | @ann changed") && text.contains("ann | 2 | @ann changed") && text.contains("Removed:⏎- old"), "{text}");
}

#[test]
fn only_an_advisor_sets_a_tasks_effort_also_on_another_members_task() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    let (hub, _server) = start(&paths).unwrap();
    hub.set_roles(vec![("fay".into(), Role::Advisor), ("ann".into(), Role::Writer), ("bob".into(), Role::Reviewer)]);
    let mut fay = Local::join(hub.clone(), &paths, "fay").unwrap();
    let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap();
    let mut bob = Local::join(hub.clone(), &paths, "bob").unwrap();
    let (tx, posts) = mpsc::channel();
    hub.set_listener(tx);
    let call = |local: &mut Local, name, args: serde_json::Value| {
        local.call(name, Some(&RawValue::from_string(args.to_string()).unwrap()), "1", &AtomicBool::new(false))
    };
    let lines = |id, accept: &[&str]| serde_json::json!({"id": id, "accept": accept});
    let accept = |id| hub.read(|s| s.accept(id)).unwrap();

    // A writer sets none, neither as it adds its task nor later.
    let (text, err) = call(&mut ann, "task", serde_json::json!({"title":"parser","accept":["one","Effort: high"]}));
    assert!(err && text.contains("Only an advisor or the user can set a task's effort. Remove the line `effort: high`."), "{text}");
    assert!(!call(&mut ann, "task", serde_json::json!({"title":"parser","accept":["one","two"],"claim":true})).1);
    let (text, err) = call(&mut ann, "task_accept", lines(1, &["effort: low"]));
    assert!(err && text.contains("Only an advisor"), "{text}");

    // An advisor sets it on the writer's task; the criteria stay and nobody is woken.
    posts.try_iter().for_each(drop);
    let (text, err) = call(&mut fay, "task_accept", lines(1, &["Effort: high"]));
    assert!(!err && text.contains("Changed the effort of task 1. Effort: default → high."), "{text}");
    assert_eq!(accept(1), "effort: high\none\ntwo");
    let post = posts.try_iter().find(|p| p.about.task == Some(1)).unwrap();
    assert_eq!(post.body, "@fay changed the effort of task 1.\nEffort: default → high");
    assert_eq!((post.about.step.as_deref(), post.about.actor.as_deref(), post.about.whom, post.mentions.len()), (Some("task.effort"), Some("fay"), None, 0));
    let (text, err) = call(&mut fay, "task_accept", lines(1, &["effort: high"]));
    assert!(!err && text.contains("The effort of task 1 is unchanged."), "{text}");
    let (text, err) = call(&mut fay, "task_accept", lines(1, &["effort: high", "three"]));
    assert!(err && text.contains("Only the author"), "{text}");

    // Another member may not send the line alone, also when it changes nothing.
    for local in [&mut ann, &mut bob] {
        let (text, err) = call(local, "task_accept", lines(1, &["effort: high"]));
        assert!(err && text.contains("Only an advisor"), "{text}");
    }
    let (text, err) = call(&mut ann, "task", serde_json::json!({"title":"other","accept":["effort: default"]}));
    assert!(err && text.contains("Remove the line `effort: default`."), "{text}");

    // The author's new criteria keep it, with the line and without it.
    assert!(!call(&mut ann, "task_accept", lines(1, &["one"])).1);
    assert_eq!(accept(1), "effort: high\none");
    assert!(!call(&mut ann, "task_accept", lines(1, &["one", "three", "effort: high"])).1);
    assert_eq!(accept(1), "effort: high\none\nthree");
    let (text, err) = call(&mut ann, "task_accept", lines(1, &["effort: default"]));
    assert!(err && text.contains("Only an advisor"), "{text}");

    for bad in ["effort: max", "EfFoRt: huge", "effort:"] {
        let (text, err) = call(&mut fay, "task_accept", lines(1, &[bad]));
        assert!(err && text.contains("`low`, `medium`, `high` or `xhigh`") && text.contains("Only the user can give a member `max`"), "{text}");
        let (text, err) = call(&mut fay, "task", serde_json::json!({"title":"other","accept":[bad]}));
        assert!(err && text.contains("`low`, `medium`, `high` or `xhigh`") && text.contains("Only the user can give a member `max`"), "{text}");
    }
    for two in [["effort: low", "Effort: high"], ["EFFORT: high", "EFFORT: high"]] {
        let (text, err) = call(&mut fay, "task_accept", lines(1, &two));
        assert!(err && text.contains("Use one `effort:` line"), "{text}");
        let (text, err) = call(&mut fay, "task", serde_json::json!({"title":"other","accept":two}));
        assert!(err && text.contains("Use one `effort:` line"), "{text}");
    }
    assert!(!call(&mut fay, "task_accept", serde_json::json!({"id":1,"add":["effort: medium"]})).1);
    assert_eq!(accept(1), "effort: medium\none\nthree");

    // Its line is no criterion for the reviewer; in review the effort can still change.
    assert!(!call(&mut ann, "done", serde_json::json!({"id":1,"note":"ready","no_commit":true})).1);
    let done = posts.try_iter().find(|p| p.kind == "done").unwrap();
    assert!(done.body.contains("- accept: one") && !done.body.contains("effort"), "{}", done.body);
    assert!(!call(&mut fay, "task_accept", lines(1, &["effort: xhigh"])).1);
    assert_eq!(posts.try_iter().map(|p| p.mentions.len()).sum::<usize>(), 0);
    let (text, err) = call(&mut bob, "review", serde_json::json!({"id":1,"approve":true,"note":"ok","checked":["read the result"]}));
    assert!(!err, "{text}");
    let (text, err) = call(&mut fay, "task_accept", lines(1, &["effort: low"]));
    assert!(err && text.contains("Set the effort only on a task that is not closed"), "{text}");

    // Its own task takes it at once, and `default` removes it with the criteria changed.
    assert!(!call(&mut fay, "task", serde_json::json!({"title":"lexer","accept":["a","Effort: low"]})).1);
    assert_eq!(accept(2), "effort: low\na");
    posts.try_iter().for_each(drop);
    assert!(!call(&mut fay, "task_accept", lines(2, &["b", "effort: default"])).1);
    assert_eq!(accept(2), "b");
    let post = posts.try_iter().next().unwrap();
    assert_eq!(post.body, "@fay changed acceptance criteria for task 2.\nEffort: low → default\nRemoved:\n- a\nAdded:\n- b");
}

#[test]
fn task_accept_posts_only_the_changed_lines() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    let (hub, _server) = start(&paths).unwrap();
    let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap().with_task_edits(true);
    let (tx, posts) = mpsc::channel();
    hub.set_listener(tx);
    let mut call = |name, args: serde_json::Value| {
        let (text, err) = ann.call(name, Some(&RawValue::from_string(args.to_string()).unwrap()), "1", &AtomicBool::new(false));
        assert!(!err, "{text}");
    };
    call("task", serde_json::json!({"title":"parser"}));
    for (args, change) in [
        // The first criteria on a task with none.
        (serde_json::json!({"id":1,"accept":["a","b","c"]}), "Added:\n- a\n- b\n- c"),
        // One line edited among several kept.
        (serde_json::json!({"id":1,"accept":["a","b2","c"]}), "Removed:\n- b\nAdded:\n- b2\nUnchanged: 2."),
        (serde_json::json!({"id":1,"add":["a","d"]}), "Added:\n- d\nUnchanged: 3."),
        (serde_json::json!({"id":1,"accept":["a","c","d"]}), "Removed:\n- b2\nUnchanged: 3."),
        (serde_json::json!({"id":1,"accept":["d","a","c"]}), "Order changed."),
        (serde_json::json!({"id":1,"accept":[]}), "Removed:\n- d\n- a\n- c"),
    ] {
        call("task_accept", args);
        let notice = posts.try_iter().find(|p| p.about.step.as_deref() == Some("task.accept")).expect("a notice");
        assert_eq!(notice.body, format!("@ann changed acceptance criteria for task 1.\n{change}"));
    }
}

#[test]
fn task_accept_adds_new_lines_and_keeps_review_commands() {
    use serde_json::json;

    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    let (hub, _server) = start(&paths).unwrap();
    let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap().with_task_edits(true);
    let mut bob = Local::join(hub.clone(), &paths, "bob").unwrap().with_task_edits(true);
    let call = |local: &mut Local, name, args: serde_json::Value| {
        local.call(name, Some(&RawValue::from_string(args.to_string()).unwrap()), "1", &AtomicBool::new(false))
    };
    assert!(!call(&mut ann, "task", json!({"title":"parser","accept":["first"]})).1);
    hub.write(|s| s.add_accept(1, "$ true")).unwrap();
    assert!(call(&mut ann, "task_accept", json!({"id":1,"accept":[],"add":["bad"]})).1);
    assert!(call(&mut ann, "task_accept", json!({"id":1,"add":["bad\nline"]})).1);
    assert!(call(&mut bob, "task_accept", json!({"id":1,"add":["not the author"]})).1);
    assert!(!call(&mut ann, "task_accept", json!({"id":1,"add":["first","second","second","third"]})).1);
    assert!(call(&mut ann, "task_accept", json!({"id":1,"add":["third"]})).0.contains("unchanged"));
    assert_eq!(hub.read(|s| s.accept(1)).unwrap(), "first\n$ true\nsecond\nthird");
}

#[test]
fn task_rename_preserves_source_parent_and_owner_and_notifies_once() {
    use serde_json::json;

    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    paths.make_data().unwrap();
    let db = Database::open(&paths.dsn).unwrap();
    store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap().with_task_edits(true);
    let mut bob = Local::join(hub.clone(), &paths, "bob").unwrap().with_task_edits(true);
    let (tx, posts) = mpsc::channel();
    hub.set_listener(tx);
    let call = |local: &mut Local, name, args: serde_json::Value| {
        let out = local.call(name, Some(&RawValue::from_string(args.to_string()).unwrap()), "1", &AtomicBool::new(false));
        local.kept(true);
        out
    };
    let from = hub.post("robin", "say", "A source message.").unwrap();
    assert!(!call(&mut ann, "read", json!({})).1);
    assert!(!call(&mut ann, "task", json!({"title":"parent"})).1);
    assert!(!call(&mut ann, "task", json!({"title":"old","from":from,"parent":1})).1);
    assert!(!call(&mut ann, "task", json!({"title":"open title","rename":2})).1);
    assert!(!call(&mut bob, "claim", json!({"id":2})).1);
    let (text, err) = call(&mut bob, "task", json!({"title":"not mine","rename":2}));
    assert!(err && text.contains("Only the author"), "{text}");
    let (text, err) = call(&mut ann, "task", json!({"title":"new","rename":2,"parent":1}));
    assert!(err && text.contains("parent"), "{text}");
    assert!(call(&mut ann, "task", json!({"title":"not\none line","rename":2})).1);
    assert!(call(&mut ann, "task", json!({"title":"new (from #999)","rename":2})).0.contains("source message"));
    assert!(!call(&mut ann, "task", json!({"title":"new","rename":2})).1);
    assert!(call(&mut ann, "task", json!({"title":"new","rename":2})).0.contains("unchanged"));
    let changes: Vec<_> = posts.try_iter().filter(|p| p.about.step.as_deref() == Some("task.rename")).collect();
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[1].mentions, ["bob"]);
    assert_eq!(changes[1].body, format!("@ann renamed task 2.\nBefore: open title (from #{from})\nAfter: new (from #{from})"));
    assert_eq!(hub.read(|s| s.task(2)).unwrap().unwrap(), ("claimed".into(), Some("bob".into()), format!("new (from #{from})"), Some(1)));
    assert!(hub.write(|s| s.done(2, "bob", Some("ready"), Some("ann"), &mut String::new()).unwrap()).is_none());
    let (text, err) = call(&mut ann, "task", json!({"title":"no","rename":2}));
    assert!(err && text.contains("is review"), "{text}");
    assert!(hub.write(|s| s.review(2, true, "approved")).unwrap());
    let (text, err) = call(&mut ann, "task", json!({"title":"no","rename":2}));
    assert!(err && text.contains("is done"), "{text}");
}

#[test]
fn post_and_task_retry_only_the_original_call_for_this_member_and_turn() {
    use serde_json::json;

    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    let (hub, _server) = start(&paths).unwrap();
    let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap().with_task_edits(true);
    let mut bob = Local::join(hub.clone(), &paths, "bob").unwrap().with_task_edits(true);
    let call = |local: &mut Local, name, args: serde_json::Value| {
        let out = local.call(name, Some(&RawValue::from_string(args.to_string()).unwrap()), "1", &AtomicBool::new(false));
        local.kept(true);
        out
    };
    let held = |(text, err): (String, bool)| {
        assert!(err && (text.contains("Not posted") || text.contains("Not added")), "{text}");
        let (_, tail) = text.split_once("with only retry: \"").unwrap();
        json!({"retry":tail.split_once('"').unwrap().0})
    };
    let first = hub.post("bob", "say", "@ann new post").unwrap();
    let post = held(call(&mut ann, "post", json!({"body":"reply with two\nlines","kind":"answer","reply_to":first})));
    assert!(call(&mut bob, "post", post.clone()).1);
    assert!(call(&mut ann, "task", post.clone()).1);
    assert!(call(&mut ann, "post", json!({"retry":post["retry"],"body":"not the original"})).1);
    hub.post("bob", "say", "@ann another post").unwrap();
    let again = held(call(&mut ann, "post", post.clone()));
    assert_ne!(again, post);
    assert!(!call(&mut ann, "post", again.clone()).1);
    assert!(call(&mut ann, "post", again).1);
    hub.post("bob", "say", "@ann task update").unwrap();
    let task_args = json!({"title":"keep the exact task","accept":["criterion"],"claim":true,"from":first});
    let task = held(call(&mut ann, "task", task_args.clone()));
    assert!(!call(&mut ann, "task", task.clone()).1);
    assert!(call(&mut ann, "task", task).1);
    assert_eq!(hub.read(|s| s.task(1)).unwrap().unwrap().2, format!("keep the exact task (from #{first})"));
    assert_eq!(hub.read(|s| s.accept(1)).unwrap(), "criterion");
    let (text, err) = call(&mut ann, "query", json!({"sql":"SELECT body FROM messages WHERE author = 'ann' AND kind = 'answer'"}));
    assert!(!err && text.contains("reply with two⏎lines"), "{text}");
    hub.post("bob", "say", "@ann final update").unwrap();
    let expired = held(call(&mut ann, "task", task_args));
    let raw = RawValue::from_string(expired.to_string()).unwrap();
    assert!(ann.call("task", Some(&raw), "stop", &AtomicBool::new(true)).0.contains("Stopped"));
    hub.held_calls.clear("ann");
    assert!(call(&mut ann, "task", expired).0.contains("No held call"));
}

#[test]
fn recalled_messages_do_not_hold_post_or_task() {
    use serde_json::json;

    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    let (hub, _server) = start(&paths).unwrap();
    hub.set_person("robin");
    let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap();
    let call = |ann: &mut Local, name, args: &serde_json::Value| {
        let raw = RawValue::from_string(args.to_string()).unwrap();
        let result = ann.call(name, Some(&raw), "1", &AtomicBool::new(false));
        ann.kept(true);
        result
    };
    for (tool, args) in [("post", json!({"body":"Ready to proceed","kind":"decision"})), ("task", json!({"title":"Split the parser"}))] {
        let live = hub.post("robin", "say", "@ann keep this update").unwrap();
        let recalled = hub.post("robin", "say", "@ann recall this update").unwrap();
        hub.unpost(recalled, "robin").unwrap();
        let (text, err) = call(&mut ann, tool, &args);
        assert!(err && text.contains(&format!("#{live} robin [say] @ann keep this update")), "{tool}: {text}");
        assert!(!text.contains("recall this update"), "{tool}: {text}");
        let (text, err) = call(&mut ann, "read", &json!({}));
        assert!(!err && text.contains("New messages:\n(none)"), "{tool}: {text}");
        let (text, err) = call(&mut ann, tool, &args);
        assert!(!err, "{tool}: {text}");
    }
}

#[test]
fn guarded_write_stops_before_writing_and_while_waiting_for_news() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    let (hub, _server) = start(&paths).unwrap();
    let ann = Local::join(hub.clone(), &paths, "ann").unwrap();
    let mut news = String::new();
    let mut read = None;
    let err = "Stopped before writing.";
    assert_eq!(ann.conn.write_or_show_news(0, || true, &mut news, &mut read, |_| panic!("cancelled write")), Err(err.into()));

    let (waiting, at_lock) = mpsc::channel();
    let (finished, reply) = mpsc::channel();
    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        hub.read(|_| {
            scope.spawn(|| {
                let checks = std::cell::Cell::new(0);
                let cancelled = || {
                    let check = checks.get() + 1;
                    checks.set(check);
                    if check == 4 {
                        waiting.send(()).unwrap();
                    }
                    stop.load(Ordering::Acquire)
                };
                let mut attempts = 0;
                let result = ann.conn.write_or_show_news(0, cancelled, &mut news, &mut read, |_| {
                    attempts += 1;
                    assert_eq!(attempts, 1, "cancelled retry");
                    Ok(None)
                });
                finished.send(result).unwrap();
            });
            at_lock.recv_timeout(Duration::from_secs(5)).unwrap();
            stop.store(true, Ordering::Release);
            assert_eq!(reply.recv_timeout(Duration::from_secs(5)).unwrap(), Err(err.into()));
        });
    });
    assert!(news.is_empty() && read.is_none());
}

#[test]
fn task_approval_notices_keep_the_verdict_and_commit_without_repeating_criteria() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    let (hub, _server) = start(&paths).unwrap();
    let (tx, posts) = mpsc::channel();
    hub.set_listener(tx);
    hub.write(|s| {
        for (id, accept) in [(1, Some("author criterion")), (2, None)] {
            s.add_task(id, "parse", "eve", None, accept).unwrap();
            assert!(s.claim(id, "ann", &mut String::new()).unwrap().is_none());
            assert!(s.done_as(id, "ann", None, Some("bob"), true, None, &mut String::new()).unwrap().is_none());
        }
        s.add_task(3, "parse", "eve", None, Some("tests pass")).unwrap();
        assert!(s.claim(3, "ann", &mut String::new()).unwrap().is_none());
        assert!(s.done(3, "ann", Some("ready"), Some("bob"), &mut String::new()).unwrap().is_none());
    });
    let sha = "1234abc0000000000000000000000000000000000";
    hub.set_done_at(3, sha).unwrap();
    let verdict = |id, approve, findings| {
        assert!(review(&hub, tmp.path(), &paths.data, "bob", id, approve, "verdict", findings, &[], &[], None, &mut String::new()).unwrap());
    };
    verdict(1, false, &["$ echo repro"]);
    hub.write(|s| {
        assert!(s.done_as(1, "ann", None, Some("bob"), true, None, &mut String::new()).unwrap().is_none());
        let cmd = Checks::new(&paths.data, false, s.accept(1).unwrap()).unwrap();
        let receipt = store::ReceiptRows { sha: Some(sha), tree: None, rows: &[] };
        let number = s.arm_check(1, sha, &cmd.record(false).unwrap(), false, &receipt).unwrap();
        assert!(s.pass_delivery(1, number, sha, None).unwrap());
    });
    verdict(1, true, &[]);
    verdict(2, true, &[]);
    verdict(3, true, &[]);
    let notices: Vec<_> = posts.try_iter().collect();
    assert_eq!(notices.len(), 4);
    assert_eq!(
        notices[0].body,
        format!("@bob sent back task 1 by @ann (parse): verdict\n- $ echo repro (its repro: collab's check runs it on your next done){SENT_BACK_END}")
    );
    assert_eq!(notices[1].body, format!("@bob approved task 1 by @ann (parse): verdict{NO_COMMIT_END}"));
    assert_eq!(notices[2].body, format!("@bob approved task 2 by @ann (parse): verdict{NO_COMMIT_END}"));
    assert_eq!(notices[3].body, format!("@bob approved task 3 by @ann (parse) at 1234abc: verdict{APPROVED_END}"));
    assert_eq!(notices[3].about.sha.as_deref(), Some(sha));
    assert_eq!(hub.read(|s| s.accept(1)).unwrap(), "author criterion\n$ echo repro");
}

#[test]
fn check_timeout_is_a_positive_number_of_seconds() {
    let tmp = tempfile::tempdir().unwrap();
    assert_eq!(check_limit(tmp.path()).as_secs(), 600);
    let f = tmp.path().join("check-timeout");
    for (value, want) in [("0", 600), ("-5", 600), ("2m", 600), (" 42\r\n", 42)] {
        std::fs::write(&f, value).unwrap();
        assert_eq!(check_limit(tmp.path()).as_secs(), want, "{value}");
    }
}

#[test]
fn a_failed_check_says_when_its_build_directory_is_nearly_full() {
    let target = Path::new("/tmp/collab-1/g-1/check-target");
    assert_eq!(space_note(target, None), "");
    assert_eq!(space_note(target, Some(2 << 30)), "");
    assert_eq!(
        space_note(target, Some(300 << 20)),
        "\nThe build directory /tmp/collab-1/g-1/check-target has 300 MB free. Free space there or change build-dir."
    );
}

// a directory's time is set through File::open, which Windows refuses
#[cfg(unix)]
#[test]
fn a_check_makes_room_from_idle_members_builds_oldest_first_or_does_not_start() {
    use super::builds::{CLEAN_BUILD, after_merge, room_with};
    use std::time::SystemTime;
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    let db = Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    let session = Session::new(db).unwrap();
    session.add_task(1, "parser", "ann", None, None).unwrap();
    session.claim(1, "cid", &mut String::new()).unwrap();
    let hub = Arc::new(Hub::new(session).unwrap());
    let never = || false;
    // no build-dir: nothing to make room in
    let target = data.join("check-target");
    assert_eq!(room_with(&hub, data, &target, 1 << 30, &|| Some(0), &never), Ok(()));
    let base = tempfile::tempdir().unwrap();
    std::fs::write(data.join(crate::platform::scratch::BUILD_FILE), base.path().to_str().unwrap()).unwrap();
    let root = crate::platform::scratch::build_root(data).unwrap().unwrap();
    let target = root.join("check-target");
    // a build `ago` seconds old, for member `who`
    let build = |who: &str, dir: &str, ago: u64| {
        let t = root.join(who).join(dir);
        std::fs::create_dir_all(t.join("debug/deps")).unwrap();
        std::fs::write(t.join("debug/deps/bin"), "x").unwrap();
        let at = SystemTime::now() - Duration::from_secs(ago);
        for d in [t.join("debug/deps"), t.join("debug"), t.clone()] {
            std::fs::File::open(&d).unwrap().set_modified(at).unwrap();
        }
        t
    };
    let ann = build("ann", "target", 7200);
    let bob = build("bob", "main-target", 3600);
    let cid = build("cid", "target", 9000);
    let dan = build("dan", "target", 9000);
    let eve = build("eve", "target", 0);
    let fay = build("fay", "target", 5000);
    let gus = build("gus", "target", 0);
    for who in ["ann", "bob", "cid", "dan", "eve", "fay", "gus"] {
        hub.join(who);
    }
    hub.set_doing("dan", "Bash cargo build", Some(std::time::Instant::now()));
    // room enough: nothing goes
    assert_eq!(room_with(&hub, data, &target, 1 << 30, &|| Some(CLEAN_BUILD), &never), Ok(()));
    assert!(ann.is_dir());
    // stopped before it starts: nothing goes
    assert!(room_with(&hub, data, &target, 1 << 30, &|| Some(500 << 20), &|| true).is_err());
    assert!(ann.is_dir() && fay.is_dir() && bob.is_dir());
    // too little: the idle ones go, the oldest first, until there is; fay,
    // idle when listed, starts a turn once ann's build went and keeps hers
    let free = || {
        if !ann.exists() {
            hub.set_doing("fay", "Bash cargo build", Some(std::time::Instant::now()));
        }
        Some(if ann.exists() {
            500 << 20
        } else if bob.exists() {
            1500 << 20
        } else {
            3 << 30
        })
    };
    assert_eq!(room_with(&hub, data, &target, 1 << 30, &free, &never), Ok(()));
    assert!(!ann.exists() && !bob.exists());
    assert!(fay.is_dir());
    // a task in hand, a turn that runs or a build written now keeps its build
    assert!(cid.is_dir() && dan.is_dir() && eve.is_dir());
    // still too little with none idle left: the check does not start
    let why = room_with(&hub, data, &target, 1 << 30, &|| Some(500 << 20), &never).unwrap_err();
    assert_eq!(why, format!("The check did not start. The build directory {} has 500 MB free. Free space there or change build-dir.", target.display()));
    // a merge stopped before it removes, or while it waits for the turn: the build stays
    after_merge(hub.clone(), data, "gus", || true);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = stop.clone();
    after_merge(hub.clone(), data, "dan", move || flag.load(std::sync::atomic::Ordering::SeqCst));
    std::thread::sleep(Duration::from_millis(300));
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    hub.set_doing("dan", "idle", None);
    std::thread::sleep(Duration::from_millis(1500));
    assert!(gus.is_dir() && dan.is_dir());
    hub.set_doing("dan", "Bash cargo build", Some(std::time::Instant::now()));
    // a merge: a member with a task in hand keeps its build; one whose turn runs loses it once the turn ends
    after_merge(hub.clone(), data, "cid", never);
    after_merge(hub.clone(), data, "dan", never);
    std::thread::sleep(Duration::from_millis(300));
    assert!(dan.is_dir());
    hub.set_doing("dan", "idle", None);
    let start = std::time::Instant::now();
    while dan.exists() && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!dan.exists());
    assert!(cid.is_dir());
}

#[cfg(unix)]
#[test]
fn a_check_reclaims_only_an_idle_unlocked_bench_build() {
    use super::builds::{CLEAN_BUILD, room_with};
    use std::cell::Cell;
    use std::fs::{self, File, OpenOptions, TryLockError};
    use std::os::unix::fs::symlink;
    use std::time::SystemTime;

    let data = tempfile::tempdir().unwrap();
    let base = tempfile::tempdir().unwrap();
    fs::write(data.path().join(crate::platform::scratch::BUILD_FILE), base.path().as_os_str().as_encoded_bytes()).unwrap();
    let root = crate::platform::scratch::build_root(data.path()).unwrap().unwrap();
    let target = root.join("check-target");
    let bench = root.join(".bench/target");
    fs::create_dir_all(&bench).unwrap();
    fs::write(bench.join("artifact"), "build").unwrap();
    let lock_path = root.join(".bench/lock");
    let lock = File::create(&lock_path).unwrap();
    let db = Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db).unwrap()).unwrap();
    let room = |free: &dyn Fn() -> Option<u64>, stop: &dyn Fn() -> bool| room_with(&hub, data.path(), &target, 1 << 30, free, stop);
    let enough = || Some(CLEAN_BUILD);
    let free = || Some(if bench.exists() { 500 << 20 } else { CLEAN_BUILD });

    assert!(room(&free, &|| false).is_err()); // new
    let old = SystemTime::now() - Duration::from_secs(7200);
    File::open(&bench).unwrap().set_modified(old).unwrap();
    File::open(bench.join("artifact")).unwrap().set_modified(old).unwrap();
    lock.set_modified(old).unwrap();
    assert_eq!(room(&enough, &|| false), Ok(()));
    assert!(room(&free, &|| true).is_err());
    lock.try_lock().unwrap();
    assert!(room(&free, &|| false).is_err());
    assert!(bench.is_dir());
    drop(lock);

    let watch = OpenOptions::new().read(true).write(true).open(&lock_path).unwrap();
    let during = Cell::new(0);
    let stop_in_scan = || match watch.try_lock() {
        Ok(()) => {
            watch.unlock().unwrap();
            false
        }
        Err(TryLockError::WouldBlock) => {
            during.set(during.get() + 1);
            during.get() >= 2
        }
        Err(e) => panic!("{e}"),
    };
    assert!(room(&free, &stop_in_scan).is_err());
    assert!(during.get() >= 2 && bench.is_dir(), "stop checks under the lock: {}", during.get());

    assert_eq!(room(&free, &|| false), Ok(()));
    assert!(!bench.exists());
    assert!(lock_path.is_file());

    let outside = tempfile::tempdir().unwrap();
    symlink(outside.path(), &bench).unwrap();
    assert!(room(&free, &|| false).is_err());
    assert!(bench.is_symlink() && outside.path().is_dir());
}

#[test]
fn task_accept_does_not_save_or_wake_when_its_notice_fails() {
    let db = Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    let session = Session::new(db.clone()).unwrap();
    session.add_task(1, "parser", "ann", None, Some("old")).unwrap();
    session.claim(1, "bob", &mut String::new()).unwrap();
    let hub = Hub::new(session).unwrap();
    let (tx, posts) = mpsc::channel();
    hub.set_listener(tx);
    db.execute("INSERT INTO messages (id, author, kind, body) VALUES (1, 'test', 'say', 'conflict')", ()).unwrap();
    assert!(hub.task_accept(1, "ann", "new", || true).unwrap().is_err());
    assert!(hub.task_accept(1, "ann", "new", || false).is_err());
    assert!(hub.task_rename(1, "ann", "new", || true).unwrap().is_err());
    assert!(hub.task_rename(1, "ann", "new", || false).is_err());
    assert_eq!(hub.read(|s| s.task(1)).unwrap().unwrap().2, "parser");
    assert_eq!(hub.write(|s| s.accept(1)).unwrap(), "old");
    assert!(posts.try_recv().is_err());
    db.execute("DELETE FROM messages WHERE id = 1", ()).unwrap();
    assert!(hub.task_accept(1, "ann", "new", || false).unwrap().unwrap());
    let post = posts.try_recv().unwrap();
    assert_eq!(post.id, 1);
    assert_eq!(post.mentions, ["bob"]);
    assert_eq!(hub.write(|s| s.accept(1)).unwrap(), "new");
}

#[test]
fn task_accept_reopens_a_database_without_the_review_accept_column() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    {
        paths.make_data().unwrap();
        let db = Database::open(&paths.dsn).unwrap();
        store::init_schema(&db).unwrap();
        db.execute("ALTER TABLE tasks DROP COLUMN review_accept", ()).unwrap();
        db.execute(
            "INSERT INTO tasks (id, title, author, status, owner, accept) VALUES (1, 'legacy', 'ann', 'claimed', 'bob', 'old' || $1 || '$ true')",
            ("\n",),
        )
        .unwrap();
        db.execute("INSERT INTO messages (id, author, kind, body, task, step) VALUES (1, 'collab', 'review', 'legacy return', 1, 'review.back')", ()).unwrap();
        db.close().unwrap();
    }
    let (hub, _server) = start(&paths).unwrap();
    assert!(hub.task_accept(1, "ann", "new", || false).unwrap().unwrap_err().contains("Keep the review command"));
    assert!(hub.task_accept(1, "ann", "new\n$ true", || false).unwrap().unwrap());
    assert_eq!(hub.write(|s| s.accept(1)).unwrap(), "new\n$ true");
}

#[cfg(unix)]
mod check_queue {
    use super::*;
    use std::cell::RefCell;
    use std::time::Instant;

    mod evidence;
    mod receipts;
    mod verify;

    struct Fixture {
        paths: Paths,
        hub: Arc<Hub>,
        restarted: RefCell<Vec<Arc<Hub>>>,
        posts: mpsc::Receiver<hub::Posted>,
        // The last Hub can flush the database as it closes.
        _tmp: tempfile::TempDir,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let hubs = std::iter::once(&self.hub).chain(self.restarted.get_mut().iter());
            for hub in hubs.clone() {
                hub.stop();
            }
            let until = Instant::now() + Duration::from_secs(5);
            // A result notice precedes release of the worker's Hub.
            while hubs.clone().any(|hub| Arc::strong_count(hub) > 1) {
                if Instant::now() >= until {
                    if !thread::panicking() {
                        panic!("Check workers still hold the database for {}", self.paths.root.display());
                    }
                    return;
                }
                thread::sleep(Duration::from_millis(1));
            }
        }
    }

    impl Fixture {
        fn new() -> Self {
            Self::with_person(Some("person"))
        }

        fn with_person(person: Option<&str>) -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path();
            assert!(git(root, &["init", "-qb", "main"]).is_some());
            let paths = Paths::new(root.to_owned(), root.join("sock"));
            paths.make_data().unwrap();
            let db = Database::open(&paths.dsn).unwrap();
            store::init_schema(&db).unwrap();
            let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
            if let Some(person) = person {
                hub.set_person(person);
            }
            let (tx, posts) = mpsc::channel();
            hub.set_listener(tx);
            let f = Self { paths, hub, restarted: RefCell::default(), posts, _tmp: tmp };
            f.commit();
            f
        }

        fn commit(&self) -> String {
            let root = &self.paths.root;
            assert!(git(root, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "--no-gpg-sign", "-qm", "test", "--allow-empty"]).is_some());
            git(root, &["rev-parse", "HEAD"]).unwrap()
        }

        fn prepare(&self, id: i64, owner: &str) {
            self.hub
                .write(|s| {
                    let mut title = String::new();
                    s.add_task(id, "check test", owner, None, None)?;
                    s.claim(id, owner, &mut title)?;
                    s.done_as(id, owner, None, Some("person"), false, None, &mut title)?;
                    Ok::<_, stoolap::Error>(())
                })
                .unwrap();
        }

        fn queue(&self, id: i64, owner: &str, head: &str, cmd: &str) {
            self.hub.set_done_at(id, head).unwrap();
            run_check(
                self.hub.clone(),
                self.paths.root.clone().into(),
                self.paths.data.clone().into(),
                id,
                head.into(),
                Checks::Commands { project: Some(cmd.into()), accept: self.hub.write(|s| s.accept(id)).unwrap() },
                owner.into(),
                Some("person".into()),
                false,
            );
        }

        fn status(&self, id: i64) -> String {
            self.hub.write(|s| s.task(id)).unwrap().unwrap().0
        }

        fn result(&self) -> hub::Posted {
            let until = Instant::now() + Duration::from_secs(8);
            loop {
                let post = self.posts.recv_timeout(until.saturating_duration_since(Instant::now())).expect("missing check result");
                if matches!(post.kind.as_str(), "check" | "review") {
                    return post;
                }
            }
        }

        fn started(&self, id: i64, head: &str) {
            let marker = self.paths.data.join("checks").join(format!("{id}-{}", &head[..7])).join("started");
            wait_until(|| marker.exists());
        }
    }

    #[test]
    fn project_check_offer_uses_the_first_accepted_commit_and_survives_restart() {
        use crate::store::CheckOffer;
        let f = Fixture::new();
        let root = &f.paths.root;
        let first = f.commit();
        assert!(git(root, &["branch", "collab/ann", &first]).is_some());
        let mut ann = Local::join(f.hub.clone(), &f.paths, "ann").unwrap();
        let call = |ann: &mut Local, name, json: &str| ann.call(name, Some(&RawValue::from_string(json.into()).unwrap()), "1", &AtomicBool::new(false));
        let offer = || f.hub.read(Session::check_offer).unwrap();
        call(&mut ann, "task", r#"{"title":"observe only","claim":true}"#);
        assert!(!call(&mut ann, "done", r#"{"id":1,"no_commit":true,"note":"observed"}"#).1);
        let refusal = call(&mut ann, "done", r#"{"id":99,"note":"wrong task"}"#);
        assert!(refusal.1 || !refusal.0.contains("finished task"), "{refusal:?}");
        assert_eq!(offer(), None);
        call(&mut ann, "task", r#"{"title":"deliver with acceptance check","claim":true,"accept":["$ true"]}"#);
        assert!(!call(&mut ann, "done", r#"{"id":2,"note":"first delivery"}"#).1);
        assert_eq!(offer(), Some(CheckOffer::Pending(first.clone())));
        assert!(!f.paths.data.join("check").exists());
        assert_eq!(f.result().about.step.as_deref(), Some("check.pass"));
        let second = f.commit();
        assert!(git(root, &["branch", "-f", "collab/ann", &second]).is_some());
        call(&mut ann, "task", r#"{"title":"deliver again","claim":true}"#);
        assert!(!call(&mut ann, "done", r#"{"id":3,"note":"second delivery"}"#).1);
        assert_eq!(offer(), Some(CheckOffer::Pending(first.clone())));
        project_check::answer(&f.hub, &f.paths.data, offer().as_ref(), None, || false).unwrap();
        let (hub, _) = restart_checks(&f);
        assert_eq!(hub.read(Session::check_offer).unwrap(), Some(CheckOffer::Declined(Some(first))));
    }

    #[test]
    fn project_check_saved_before_done_write_applies_to_that_delivery() {
        let f = Fixture::new();
        let branch = f.commit();
        assert!(git(&f.paths.root, &["branch", "collab/ann", &branch]).is_some());
        let mut ann = Local::join(f.hub.clone(), &f.paths, "ann").unwrap();
        let go = AtomicBool::new(false);
        let call = |ann: &mut Local, name, json: &str| ann.call(name, Some(&RawValue::from_string(json.into()).unwrap()), "1", &go);
        assert!(!call(&mut ann, "task", r#"{"title":"check this commit","claim":true}"#).1);
        let (hub, data) = (f.hub.clone(), f.paths.data.clone());
        super::super::tools::BEFORE_DONE_WRITE.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || project_check::answer(&hub, &data, None, Some("true"), || false).unwrap()));
        });
        let result = call(&mut ann, "done", r#"{"id":1,"note":"finished"}"#);
        super::super::tools::BEFORE_DONE_WRITE.with(|hook| hook.borrow_mut().take());
        assert!(!result.1, "{result:?}");
        let check = f.hub.read(|s| s.delivery(1)).unwrap().unwrap().1.expect("the saved check must be armed");
        assert!(check.commands.contains("true"), "{:?}", check.commands);
        assert_eq!(f.result().about.step.as_deref(), Some("check.pass"));
    }

    #[test]
    fn project_check_saved_after_delivery_runs_only_if_approval_rebases() {
        for moved in [false, true] {
            let f = Fixture::new();
            let root = &f.paths.root;
            let run = |args: &[&str]| git(root, args).unwrap_or_else(|| panic!("git {args:?}"));
            run(&["config", "user.name", "t"]);
            run(&["config", "user.email", "t@t"]);
            run(&["switch", "-qc", "collab/ann"]);
            std::fs::write(root.join("member"), "delivery\n").unwrap();
            run(&["add", "member"]);
            let delivered = f.commit();
            run(&["switch", "-q", "main"]);
            if moved {
                std::fs::write(root.join("main-file"), "separate change\n").unwrap();
                run(&["add", "main-file"]);
                f.commit();
            }
            let mut ann = Local::join(f.hub.clone(), &f.paths, "ann").unwrap();
            let go = AtomicBool::new(false);
            let call = |ann: &mut Local, name, json: &str| ann.call(name, Some(&RawValue::from_string(json.into()).unwrap()), "1", &go);
            assert!(!call(&mut ann, "task", r#"{"title":"ship the branch","claim":true}"#).1);
            assert!(!call(&mut ann, "done", r#"{"id":1,"note":"finished"}"#).1);
            let offer = Some(crate::store::CheckOffer::Pending(delivered.clone()));
            assert_eq!(f.hub.read(Session::check_offer).unwrap(), offer);
            project_check::answer(&f.hub, &f.paths.data, offer.as_ref(), Some("true"), || false).unwrap();
            assert!(f.hub.read(|s| s.delivery(1)).unwrap().unwrap().1.is_none());
            let mut out = String::new();
            assert!(review(&f.hub, root, &f.paths.data, "person", 1, true, "", &[], &[], &[], None, &mut out).unwrap(), "{out}");
            if moved {
                let (_, check) = f.hub.read(|s| s.delivery(1)).unwrap().unwrap();
                let check = check.expect("the rebased SHA has a check");
                assert_ne!(check.sha, delivered);
                assert!(check.commands.contains("true"));
                let deadline = Instant::now() + Duration::from_secs(8);
                loop {
                    let post = f.posts.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("missing rebased check result");
                    if post.about.step.as_deref() == Some("check.carry") {
                        break;
                    }
                }
            } else {
                assert!(f.hub.read(|s| s.delivery(1)).unwrap().unwrap().1.is_none());
                assert_eq!(f.hub.approved_at("ann").as_deref(), Some(delivered.as_str()));
            }
        }
    }

    #[test]
    fn a_check_shows_its_nextest_place_while_it_runs_and_drops_it_at_the_summary() {
        let f = Fixture::new();
        let (tx, redraws) = mpsc::channel();
        f.hub.set_redraw(tx);
        f.prepare(7, "ann");
        let head = f.commit();
        let (go, ends) = (f.paths.data.join("go"), f.paths.data.join("ends"));
        let wait = |p: &std::path::Path| format!("while [ ! -e '{}' ]; do sleep 0.02; done", p.display());
        // as the project's check: nextest, then more work after its summary
        let cmd = format!(
            "printf '    Starting 3 tests across 1 binary\\n        PASS [   0.002s] (  1/3) c a\\n        FAIL [   0.003s] (  2/3) c b\\n'; {}; printf '     Summary [   1.0s] 3 tests run\\n'; {}",
            wait(&go),
            wait(&ends)
        );
        f.queue(7, "ann", &head, &cmd);
        let place = || f.hub.checks().into_iter().find(|c| c.0 == 7).map(|c| c.2);
        wait_until(|| place() == Some(Some(crate::nextest::Progress { done: 2, total: 3, failed: 1 })));
        assert!(redraws.recv_timeout(Duration::from_secs(5)).is_ok(), "a new place asks for a frame");
        std::fs::write(&go, "").unwrap();
        // the check still runs, with no place: its bar sweeps again
        wait_until(|| place() == Some(None));
        std::fs::write(&ends, "").unwrap();
        assert_eq!(f.result().about.step.as_deref(), Some("check.pass"));
        assert!(f.hub.checks().is_empty());
    }

    #[test]
    fn a_counted_command_stops_before_it_starts_and_while_it_runs() {
        use super::super::checks::{End, run_counted};
        let seen = std::sync::Mutex::new(Vec::new());
        let note = |p| seen.lock().unwrap().push(p);
        let mut cmd = std::process::Command::new("sh");
        cmd.args(["-c", "printf '  PASS [ 0.1s] (1/9) c a\\n'; sleep 30"]);
        let (end, _) = run_counted(&mut cmd, Duration::from_secs(60), &|| true, &note).unwrap();
        assert!(matches!(end, End::Stopped));
        assert!(seen.lock().unwrap().is_empty());
        let start = Instant::now();
        let (end, _) = run_counted(&mut cmd, Duration::from_secs(60), &|| !seen.lock().unwrap().is_empty(), &note).unwrap();
        assert!(matches!(end, End::Stopped));
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
        let p = crate::nextest::Progress { done: 1, total: 9, failed: 0 };
        assert_eq!(*seen.lock().unwrap(), [Some(p), None]);
    }

    #[test]
    fn task_accept_checks_only_new_author_criteria_and_keeps_the_review_command() {
        let f = Fixture::new();
        let mut ann = Local::join(f.hub.clone(), &f.paths, "ann").unwrap();
        let mut bob = Local::join(f.hub.clone(), &f.paths, "bob").unwrap();
        let call = |local: &mut Local, name, args: serde_json::Value| {
            local.call(name, Some(&RawValue::from_string(args.to_string()).unwrap()), "1", &AtomicBool::new(false))
        };
        let repro = r#"$ mkdir -p "$CARGO_TARGET_DIR" && echo repro >> "$CARGO_TARGET_DIR/repro" "#;
        let check = r#"$ mkdir -p "$CARGO_TARGET_DIR" && echo new >> "$CARGO_TARGET_DIR/new""#;
        let original = serde_json::json!({"title":"old", "accept":["$ exit 17", repro]});
        assert!(!call(&mut ann, "task", original).1);
        assert!(!call(&mut bob, "claim", serde_json::json!({"id":1})).1);
        // A reviewer can require a command already in the author's list.
        f.hub.write(|s| s.done_as(1, "bob", Some("first"), Some("ann"), true, None, &mut String::new())).unwrap();
        let (text, err) = call(&mut ann, "review", serde_json::json!({"id":1,"approve":false,"note":"Run the repro.","findings":[repro]}));
        assert!(!err, "{text}");
        let edit = |lines| serde_json::json!({"id":1,"accept":lines});
        let (text, err) = call(&mut ann, "task_accept", edit(vec![check]));
        assert!(err && text.contains("Keep the review command"), "{text}");
        let (text, err) = call(&mut ann, "task_accept", edit(vec!["shot: new screenshot", "metric: new timing", check, repro, repro]));
        assert!(!err, "{text}");
        let done = serde_json::json!({"id":1,"note":"revised","no_commit":true});
        let (text, err) = call(&mut bob, "done", done.clone());
        assert!(err && text.contains("shot: new screenshot"), "{text}");
        let shot = f.paths.data.join("frame.png");
        std::fs::write(&shot, []).unwrap();
        let done = serde_json::json!({"id":1,"note":"revised","no_commit":true,"shot":shot});
        let (text, err) = call(&mut bob, "done", done.clone());
        assert!(err && text.contains("metric: new timing"), "{text}");
        f.hub.write(|s| s.add_metric(1, "bob", "time", 1.0, None, None, None)).unwrap();
        let (text, err) = call(&mut bob, "done", done);
        assert!(!err, "{text}");
        let until = Instant::now() + Duration::from_secs(8);
        loop {
            let notice = f.posts.recv_timeout(until.saturating_duration_since(Instant::now())).expect("missing check pass");
            if notice.about.step.as_deref() == Some("check.pass") {
                assert_eq!(notice.mentions, ["ann"]);
                break;
            }
        }
        let target = f.paths.data.join("check-target");
        assert_eq!(std::fs::read_to_string(target.join("new")).unwrap(), "new\n");
        assert_eq!(std::fs::read_to_string(target.join("repro")).unwrap(), "repro\n");
        let (text, err) = call(&mut ann, "read", serde_json::json!({}));
        assert!(!err && text.contains(&format!("\n- {check}\n  pass ")) && text.contains(&format!("\n- {repro}\n  pass ")), "{text}");
        assert!(text.contains("\n- Removed: $ exit 17\n") && !text.contains("\n- $ exit 17\n"), "{text}");
    }

    #[test]
    fn task_accept_refuses_done_if_the_criteria_change_before_the_transition() {
        let f = Fixture::new();
        let mut bob = Local::join(f.hub.clone(), &f.paths, "bob").unwrap();
        let mut body = String::new();
        f.hub.add_task("parser", "ann", None, &[], i64::MAX, &mut body).unwrap();
        f.hub.write(|s| s.claim(1, "bob", &mut body)).unwrap();
        let shot = f.paths.data.join("frame.png");
        std::fs::write(&shot, []).unwrap();
        let args = RawValue::from_string(serde_json::json!({"id":1,"no_commit":true,"note":"done","shot":shot}).to_string()).unwrap();
        let guard = f.hub.lock_check_result(|| false).unwrap();
        let done = thread::spawn(move || bob.call("done", Some(&args), "1", &AtomicBool::new(false)));
        // The initial criteria were read before the shot was copied.
        wait_until(|| f.paths.data.join("shots").read_dir().is_ok_and(|mut dir| dir.next().is_some()));
        assert!(f.hub.task_accept(1, "ann", "metric: add evidence", || false).unwrap().unwrap());
        drop(guard);
        let (text, err) = done.join().unwrap();
        assert!(err && text.contains("Acceptance criteria changed"), "{text}");
        assert_eq!(f.status(1), "claimed");
    }

    #[test]
    fn a_done_keeps_its_commit_as_it_goes_into_review_though_its_notice_fails() {
        let f = Fixture::new();
        let root = &f.paths.root;
        assert!(git(root, &["branch", "collab/bob"]).is_some());
        let mut bob = Local::join(f.hub.clone(), &f.paths, "bob").unwrap();
        let mut ann = Local::join(f.hub.clone(), &f.paths, "ann").unwrap();
        let call = |local: &mut Local, name, args: serde_json::Value| {
            local.call(name, Some(&RawValue::from_string(args.to_string()).unwrap()), "1", &AtomicBool::new(false))
        };
        assert!(!call(&mut ann, "task", serde_json::json!({"title":"parser"})).1);
        assert!(!call(&mut bob, "claim", serde_json::json!({"id":1})).1);
        let on_branch = |msg: &str| {
            let at = |args: &[&str]| git(root, args).unwrap();
            let tree = at(&["rev-parse", "collab/bob^{tree}"]);
            let c = at(&["-c", "user.name=t", "-c", "user.email=t@t", "commit-tree", &tree, "-p", "collab/bob", "-m", msg]);
            at(&["update-ref", "refs/heads/collab/bob", &c]);
            c
        };
        let done = on_branch("parser");
        // the done notice's id is taken: the done stops after the task went
        // into review, as a crash there would
        let db = Database::open(&f.paths.dsn).unwrap();
        let next = f.hub.next_msg();
        db.execute("INSERT INTO messages (id, author, kind, body) VALUES ($1, 'test', 'say', 'conflict')", (next,)).unwrap();
        let (text, err) = call(&mut bob, "done", serde_json::json!({"id":1,"note":"x"}));
        assert!(err, "{text}");
        assert_eq!(f.status(1), "review");
        db.execute("DELETE FROM messages WHERE id = $1", (next,)).unwrap();
        // a commit after the done is not what was reviewed
        on_branch("unreviewed");
        let (text, err) = call(&mut ann, "review", serde_json::json!({"id":1,"approve":true,"note":"ok"}));
        assert!(!err, "{text}");
        assert_eq!(f.hub.approved_at("bob").as_deref(), Some(&*done));
    }

    #[test]
    fn a_check_builds_under_the_build_dir_the_person_set() {
        let f = Fixture::new();
        let base = tempfile::tempdir().unwrap();
        std::fs::write(f.paths.data.join("build-dir"), base.path().to_str().unwrap()).unwrap();
        f.prepare(1, "bob");
        let head = f.commit();
        f.queue(1, "bob", &head, r#"mkdir -p "$CARGO_TARGET_DIR" && touch "$CARGO_TARGET_DIR/ran""#);
        let post = f.result();
        assert_eq!(post.about.step.as_deref(), Some("check.pass"), "{}", post.body);
        let root = crate::platform::scratch::build_root(&f.paths.data).unwrap().unwrap();
        assert!(root.starts_with(base.path()));
        assert!(root.join("check-target/ran").is_file());
        assert!(!f.paths.data.join("check-target").exists());
    }

    #[test]
    fn an_approval_waits_for_a_finished_check_s_result() {
        let f = Fixture::new();
        f.prepare(1, "bob");
        let head = f.commit();
        f.hub.set_done_at(1, &head).unwrap();
        // the check has ended and left the queue; its failure, which it
        // gives under check_result, is not given yet
        let guard = f.hub.lock_check_result(|| false).unwrap();
        let (hub, root, data) = (f.hub.clone(), f.paths.root.clone(), f.paths.data.clone());
        let approval = thread::spawn(move || {
            let mut out = String::new();
            let ok = review(&hub, &root, &data, "ann", 1, true, "ok", &[], &[], &[], None, &mut out).unwrap();
            (ok, out)
        });
        thread::sleep(Duration::from_millis(200));
        let mut out = String::new();
        review(&f.hub, &f.paths.root, &f.paths.data, SYSTEM, 1, false, "its check failed", &["exit 1"], &[], &[], None, &mut out).unwrap();
        drop(guard);
        let (ok, out) = approval.join().unwrap();
        assert!(!ok && out.contains("not in review"), "{out}");
        assert_eq!(f.status(1), "claimed");
    }

    #[test]
    fn a_stop_ends_an_approval_s_wait_and_approves_nothing() {
        let f = Fixture::new();
        f.prepare(1, "bob");
        let head = f.commit();
        f.hub.set_done_at(1, &head).unwrap();
        let approve = |stop: &AtomicBool| {
            let mut out = String::new();
            let ok = review(&f.hub, &f.paths.root, &f.paths.data, "ann", 1, true, "ok", &[], &[], &[], Some(stop), &mut out).unwrap();
            (ok, out)
        };
        let stopped = "Review was stopped before it was accepted. Call review again.";
        // stopped before it waits
        let guard = f.hub.lock_check_result(|| false).unwrap();
        assert_eq!(approve(&AtomicBool::new(true)), (false, stopped.to_owned()));
        // stopped while it waits
        let stop = Arc::new(AtomicBool::new(false));
        let later = stop.clone();
        let stopper = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            later.store(true, Ordering::Release);
        });
        assert_eq!(approve(&stop), (false, stopped.to_owned()));
        stopper.join().unwrap();
        drop(guard);
        assert_eq!(f.status(1), "review");
        assert_eq!(f.hub.approved_at("bob"), None);
    }

    #[test]
    fn an_approval_keeps_the_commit_done_before_it_not_a_later_done_s() {
        let f = Fixture::new();
        f.prepare(1, "bob");
        let done = f.commit();
        f.hub.set_done_at(1, &done).unwrap();
        let later = f.commit();
        // a second done of the task comes in as soon as the approval lets
        // check_result go
        let hub = f.hub.clone();
        let again = later.clone();
        super::review::AFTER_WRITE.with(|h| *h.borrow_mut() = Some(Box::new(move || hub.set_done_at(1, &again).unwrap())));
        let mut out = String::new();
        let ok = review(&f.hub, &f.paths.root, &f.paths.data, "ann", 1, true, "ok", &[], &[], &[], None, &mut out).unwrap();
        super::review::AFTER_WRITE.with(|h| *h.borrow_mut() = None);
        assert!(ok, "{out}");
        assert_eq!(f.hub.done_at(1).as_deref(), Some(&*later));
        assert_eq!(f.hub.approved_at("bob").as_deref(), Some(&*done));
    }

    #[test]
    fn a_start_finishes_a_rebase_s_move_a_stop_cut_or_tells_its_owner() {
        let f = Fixture::new();
        let root = &f.paths.root;
        let at = |dir: &Path, args: &[&str]| git(dir, &[&["-c", "user.name=t", "-c", "user.email=t@t"][..], args].concat()).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let w = tmp.path().join("bob");
        at(root, &["worktree", "add", "-q", "-b", "collab/bob", &w.to_string_lossy()]);
        std::fs::write(w.join("parser"), "bob's").unwrap();
        at(&w, &["add", "parser"]);
        at(&w, &["commit", "-qm", "parser"]);
        let approved = at(root, &["rev-parse", "collab/bob"]);
        std::fs::write(root.join("lexer"), "main's").unwrap();
        at(root, &["add", "lexer"]);
        at(root, &["commit", "-qm", "lexer"]);
        // the rebase, made aside as rebase_approved makes it
        let aside = tmp.path().join("aside");
        at(root, &["worktree", "add", "-q", "--detach", &aside.to_string_lossy(), "main"]);
        at(&aside, &["cherry-pick", &approved]);
        let rebased = at(&aside, &["rev-parse", "HEAD"]);
        let marker = f.paths.data.join("rebase").join("bob.moving");
        std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
        let cut = |to: &str| {
            at(root, &["update-ref", "refs/heads/collab/bob", to]);
            std::fs::write(&marker, format!("{approved}\n{rebased}\n{}\n", w.display())).unwrap();
        };
        // cut after the branch moved: bob's index is the approved tree's,
        // so his next commit would take out main's lexer
        cut(&rebased);
        assert_eq!(at(&w, &["diff", "--cached", "--name-status"]), "D\tlexer");
        finish_rebases(&f.hub, root, &f.paths.data);
        assert_eq!(at(&w, &["status", "--porcelain"]), "");
        assert_eq!(std::fs::read_to_string(w.join("lexer")).unwrap(), "main's");
        assert!(!marker.exists());
        assert!(f.posts.try_recv().is_err());
        // a commit made on it before the start: bob is told what to check
        at(&w, &["read-tree", &approved]);
        at(&w, &["commit", "-qm", "takes out the lexer"]);
        cut(&at(root, &["rev-parse", "collab/bob"]));
        finish_rebases(&f.hub, root, &f.paths.data);
        let post = f.posts.try_recv().unwrap();
        let short = &rebased[..7];
        assert_eq!(
            post.body,
            format!(
                "@bob collab rebased collab/bob to {short} and stopped before it updated your worktree's files. \
                 A commit from that worktree can remove changes from main. \
                 Run `git diff {short} collab/bob`. Restore each line that you did not change."
            )
        );
        assert_eq!((post.mentions, post.about.step.as_deref()), (vec!["bob".to_owned()], Some("rebase.left")));
        assert!(!marker.exists());
        // a marker cut while it was written is dropped, and nothing is said
        std::fs::write(&marker, format!("{approved}\n")).unwrap();
        finish_rebases(&f.hub, root, &f.paths.data);
        assert!(!marker.exists() && f.posts.try_recv().is_err());
        // so is one with three lines that are not two commits
        std::fs::write(&marker, format!("{approved}\nabcdef界\n{}\n", w.display())).unwrap();
        finish_rebases(&f.hub, root, &f.paths.data);
        assert!(!marker.exists() && f.posts.try_recv().is_err());
    }

    /// bob's branch, approved, checked out in its worktree with a change
    /// of his not committed, and main moved past it: (worktree, approved).
    fn approved_behind(f: &Fixture, tmp: &Path) -> (std::path::PathBuf, String) {
        let root = &f.paths.root;
        let at = |dir: &Path, args: &[&str]| git(dir, &[&["-c", "user.name=t", "-c", "user.email=t@t"][..], args].concat()).unwrap();
        let w = tmp.join("bob");
        // collab's own rebase commits: an identity where none is set (CI)
        at(root, &["config", "user.name", "t"]);
        at(root, &["config", "user.email", "t@t"]);
        at(root, &["worktree", "add", "-q", "-b", "collab/bob", &w.to_string_lossy()]);
        std::fs::write(w.join("parser"), "bob's").unwrap();
        at(&w, &["add", "parser"]);
        at(&w, &["commit", "--no-gpg-sign", "-qm", "parser"]);
        let approved = at(root, &["rev-parse", "collab/bob"]);
        f.hub.set_approved("bob", &approved).unwrap();
        std::fs::write(root.join("lexer"), "main's").unwrap();
        at(root, &["add", "lexer"]);
        at(root, &["commit", "--no-gpg-sign", "-qm", "lexer"]);
        std::fs::write(w.join("parser"), "bob's, later").unwrap();
        (w, approved)
    }

    /// The owner commits while collab moves the branch to its rebase: the
    /// commit is refused, and the branch keeps main's change.
    #[test]
    fn a_commit_while_collab_moves_a_branch_to_its_rebase_keeps_main_s_change() {
        let f = Fixture::new();
        let tmp = tempfile::tempdir().unwrap();
        let (w, _) = approved_behind(&f, tmp.path());
        let committed = Arc::new(AtomicBool::new(false));
        let (dir, flag) = (w.clone(), committed.clone());
        super::checks::MOVING.with(|h| {
            *h.borrow_mut() = Some(Box::new(move || {
                let ok = git(&dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "--no-gpg-sign", "-qam", "bob's later"]).is_some();
                flag.store(ok, Ordering::Release);
            }))
        });
        let rebased = super::checks::rebase_approved(&f.hub, &f.paths.root, &f.paths.data, "bob", &|| false);
        super::checks::MOVING.with(|h| h.borrow_mut().take());
        assert!(rebased.is_some());
        assert_eq!(git(&f.paths.root, &["show", "collab/bob:lexer"]).as_deref(), Some("main's"));
        assert!(!committed.load(Ordering::Acquire));
        assert_eq!(git(&w, &["status", "--porcelain"]).as_deref(), Some("M parser"));
        assert_eq!(std::fs::read_to_string(w.join("lexer")).unwrap(), "main's");
    }

    #[test]
    fn a_rebase_of_collab_s_removes_only_its_own_record() {
        let check = |container: bool| {
            let f = Fixture::new();
            let root = &f.paths.root;
            let tmp = tempfile::tempdir().unwrap();
            let (w, approved) = approved_behind(&f, tmp.path());
            if container {
                git(root, &["branch", "-m", "collab/bob", "collab-docker/bob"]).unwrap();
            }
            let foreign = tmp.path().join("foreign");
            git(root, &["worktree", "add", "-q", "--detach", &foreign.to_string_lossy(), "main"]).unwrap();
            std::fs::rename(&foreign, tmp.path().join("away")).unwrap();
            // a stop left one, and its folder is gone or no worktree any more
            let left = f.paths.data.join("rebase").join("bob");
            for folder in [false, true] {
                git(root, &[worktree::add(), &["-q", "--detach", "--force", &left.to_string_lossy(), &approved]].concat()).unwrap();
                std::fs::remove_dir_all(&left).unwrap();
                if folder {
                    std::fs::create_dir_all(left.join("in-the-way")).unwrap();
                    git(root, &["update-ref", &format!("refs/heads/{}", worktree::branch("bob")), &approved]).unwrap();
                    git(&w, &["reset", "-q", "--hard", &approved]).unwrap();
                }
                assert!(super::checks::rebase_approved(&f.hub, root, &f.paths.data, "bob", &|| false).is_some(), "{folder}");
                let list = git(root, &["worktree", "list", "--porcelain"]).unwrap();
                assert!(list.contains("/foreign\n") && !list.contains("/rebase/bob\n"), "{list}");
            }
        };
        check(false);
        crate::platform::run::in_container(|| check(true));
    }

    /// The branch moves off the approved commit while collab moves it: the
    /// files go back, the index is the owner's, and nothing of collab's is
    /// left. A lock of the owner's git leaves the move to the owner.
    #[test]
    fn a_branch_moved_meanwhile_or_an_index_locked_leaves_the_worktree_as_it_was() {
        let f = Fixture::new();
        let tmp = tempfile::tempdir().unwrap();
        let (w, approved) = approved_behind(&f, tmp.path());
        let root = f.paths.root.clone();
        let other =
            git(&root, &["-c", "user.name=t", "-c", "user.email=t@t", "commit-tree", &format!("{approved}^{{tree}}"), "-p", &approved, "-m", "x"]).unwrap();
        let to = other.clone();
        super::checks::MOVING.with(|h| *h.borrow_mut() = Some(Box::new(move || assert!(git(&root, &["update-ref", "refs/heads/collab/bob", &to]).is_some()))));
        let rebased = super::checks::rebase_approved(&f.hub, &f.paths.root, &f.paths.data, "bob", &|| false);
        super::checks::MOVING.with(|h| h.borrow_mut().take());
        assert_eq!(rebased, None);
        assert_eq!(git(&f.paths.root, &["rev-parse", "collab/bob"]), Some(other.clone()));
        assert!(!w.join("lexer").exists());
        assert_eq!(git(&w, &["diff", "--cached", "--name-only", &approved]).as_deref(), Some(""));
        assert_eq!(std::fs::read_to_string(w.join("parser")).unwrap(), "bob's, later");
        let index = git(&w, &["rev-parse", "--path-format=absolute", "--git-path", "index"]).unwrap();
        for left in [format!("{index}.lock"), format!("{index}.collab")] {
            assert!(!Path::new(&left).exists(), "{left}");
        }
        assert!(!f.paths.data.join("rebase/bob.moving").exists());
        // a git of bob's holds his index: its lock stays as it is
        assert!(git(&f.paths.root, &["update-ref", "refs/heads/collab/bob", &approved]).is_some());
        std::fs::write(format!("{index}.lock"), "").unwrap();
        assert_eq!(super::checks::rebase_approved(&f.hub, &f.paths.root, &f.paths.data, "bob", &|| false), None);
        assert_eq!(std::fs::read(format!("{index}.lock")).unwrap(), b"");
        assert_eq!(git(&f.paths.root, &["rev-parse", "collab/bob"]), Some(approved));
        assert!(!w.join("lexer").exists() && !f.paths.data.join("rebase/bob.moving").exists());
    }

    /// A stop cut a move while collab held the index: the next start moves
    /// the branch and the index on, and lets the index go.
    #[test]
    fn a_start_finishes_a_move_a_stop_cut_while_collab_held_the_index() {
        let f = Fixture::new();
        let tmp = tempfile::tempdir().unwrap();
        let (w, approved) = approved_behind(&f, tmp.path());
        let root = &f.paths.root;
        let at = |dir: &Path, args: &[&str]| git(dir, &[&["-c", "user.name=t", "-c", "user.email=t@t"][..], args].concat()).unwrap();
        let aside = tmp.path().join("aside");
        at(root, &["worktree", "add", "-q", "--detach", &aside.to_string_lossy(), "main"]);
        at(&aside, &["cherry-pick", "--no-gpg-sign", &approved]);
        let rebased = at(&aside, &["rev-parse", "HEAD"]);
        // cut after the lock and the copy of the index: the branch and the files as approved
        let index = at(&w, &["rev-parse", "--path-format=absolute", "--git-path", "index"]);
        std::fs::write(format!("{index}.lock"), format!("collab moves this branch to {rebased}\n")).unwrap();
        std::fs::copy(&index, format!("{index}.collab")).unwrap();
        let marker = f.paths.data.join("rebase").join("bob.moving");
        std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
        std::fs::write(&marker, format!("{approved}\n{rebased}\n{}\n", w.display())).unwrap();
        finish_rebases(&f.hub, root, &f.paths.data);
        assert_eq!(at(root, &["rev-parse", "collab/bob"]), rebased);
        assert_eq!(at(&w, &["status", "--porcelain"]), "M parser");
        assert_eq!(std::fs::read_to_string(w.join("lexer")).unwrap(), "main's");
        for left in [format!("{index}.lock"), format!("{index}.collab")] {
            assert!(!Path::new(&left).exists(), "{left}");
        }
        assert!(!marker.exists() && f.posts.try_recv().is_err());
    }

    /// bob's branch approved and main past it, and a stop that cut collab's
    /// move while it held bob's index, the branch then at `branch_at`:
    /// (worktree, approved, rebased, index, marker).
    fn cut_move(f: &Fixture, tmp: &Path, branch_at: impl FnOnce(&str, &str) -> String) -> (std::path::PathBuf, String, String, String, std::path::PathBuf) {
        let (w, approved) = approved_behind(f, tmp);
        let root = &f.paths.root;
        let at = |dir: &Path, args: &[&str]| git(dir, &[&["-c", "user.name=t", "-c", "user.email=t@t"][..], args].concat()).unwrap();
        let aside = tmp.join("aside");
        at(root, &["worktree", "add", "-q", "--detach", &aside.to_string_lossy(), "main"]);
        at(&aside, &["cherry-pick", "--no-gpg-sign", &approved]);
        let rebased = at(&aside, &["rev-parse", "HEAD"]);
        let to = branch_at(&approved, &rebased);
        assert!(git(root, &["update-ref", "refs/heads/collab/bob", &to]).is_some());
        let index = at(&w, &["rev-parse", "--path-format=absolute", "--git-path", "index"]);
        std::fs::write(format!("{index}.lock"), format!("collab moves this branch to {rebased}\n")).unwrap();
        std::fs::copy(&index, format!("{index}.collab")).unwrap();
        let marker = f.paths.data.join("rebase").join("bob.moving");
        std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
        std::fs::write(&marker, format!("{approved}\n{rebased}\n{}\n", w.display())).unwrap();
        (w, approved, rebased, index, marker)
    }

    /// A stop cut a move before the branch moved, and the next start moves
    /// it but cannot put the index in place: the lock, the moved index and
    /// the marker stay, so no commit runs on the old index; a later start
    /// finishes it.
    #[test]
    fn a_start_that_moves_the_branch_but_not_the_index_keeps_it_locked() {
        let f = Fixture::new();
        let tmp = tempfile::tempdir().unwrap();
        let (w, _, rebased, index, marker) = cut_move(&f, tmp.path(), |approved, _| approved.to_owned());
        let (lock, temp) = (format!("{index}.lock"), format!("{index}.collab"));
        // the index a directory: no rename lands on it
        std::fs::remove_file(&index).unwrap();
        std::fs::create_dir_all(Path::new(&index).join("in-the-way")).unwrap();
        finish_rebases(&f.hub, &f.paths.root, &f.paths.data);
        assert_eq!(git(&f.paths.root, &["rev-parse", "collab/bob"]), Some(rebased.clone()));
        assert_eq!(std::fs::read_to_string(&lock).unwrap(), format!("collab moves this branch to {rebased}\n"));
        assert!(Path::new(&temp).exists() && marker.exists() && f.posts.try_recv().is_err());
        assert!(git(&w, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "--no-gpg-sign", "-qam", "bob's later"]).is_none());
        std::fs::remove_dir_all(&index).unwrap();
        finish_rebases(&f.hub, &f.paths.root, &f.paths.data);
        assert_eq!(git(&w, &["status", "--porcelain"]).as_deref(), Some("M parser"));
        assert_eq!(std::fs::read_to_string(w.join("lexer")).unwrap(), "main's");
        assert!(!Path::new(&lock).exists() && !Path::new(&temp).exists() && !marker.exists());
    }

    /// A stop cut a move after the branch moved, before the index did, and
    /// the next start cannot finish it: the lock, the moved index and the
    /// marker stay, so no commit runs on the old index; a later start
    /// finishes it.
    #[test]
    fn a_move_a_start_cannot_finish_keeps_the_index_locked_till_one_can() {
        let f = Fixture::new();
        let tmp = tempfile::tempdir().unwrap();
        let (w, _, rebased, index, marker) = cut_move(&f, tmp.path(), |_, rebased| rebased.to_owned());
        let (lock, temp) = (format!("{index}.lock"), format!("{index}.collab"));
        let good = std::fs::read(&temp).unwrap();
        std::fs::write(&temp, "not an index").unwrap();
        finish_rebases(&f.hub, &f.paths.root, &f.paths.data);
        assert_eq!(std::fs::read_to_string(&lock).unwrap(), format!("collab moves this branch to {rebased}\n"));
        assert!(Path::new(&temp).exists() && marker.exists() && f.posts.try_recv().is_err());
        assert!(git(&w, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "--no-gpg-sign", "-qam", "bob's later"]).is_none());
        std::fs::write(&temp, good).unwrap();
        finish_rebases(&f.hub, &f.paths.root, &f.paths.data);
        assert_eq!(git(&w, &["status", "--porcelain"]).as_deref(), Some("M parser"));
        assert_eq!(std::fs::read_to_string(w.join("lexer")).unwrap(), "main's");
        assert!(!Path::new(&lock).exists() && !Path::new(&temp).exists() && !marker.exists());
    }

    /// A stop cut a move, and the branch went elsewhere before the next
    /// start: the worktree's files and index stay as they are, collab's
    /// lock goes, and the owner is told.
    #[test]
    fn a_cut_move_of_a_branch_moved_since_leaves_the_files_and_tells_the_owner() {
        let f = Fixture::new();
        let tmp = tempfile::tempdir().unwrap();
        let root = f.paths.root.clone();
        let (w, approved, _, index, marker) = cut_move(&f, tmp.path(), |approved, _| {
            git(&root, &["-c", "user.name=t", "-c", "user.email=t@t", "commit-tree", &format!("{approved}^{{tree}}"), "-p", approved, "-m", "x"]).unwrap()
        });
        let before = std::fs::read(&index).unwrap();
        finish_rebases(&f.hub, &f.paths.root, &f.paths.data);
        assert_eq!(std::fs::read(&index).unwrap(), before);
        assert_eq!(std::fs::read_to_string(w.join("parser")).unwrap(), "bob's, later");
        assert!(!w.join("lexer").exists());
        assert_eq!(git(&w, &["diff", "--cached", "--name-only", &approved]).as_deref(), Some(""));
        for left in [format!("{index}.lock"), format!("{index}.collab")] {
            assert!(!Path::new(&left).exists(), "{left}");
        }
        assert!(!marker.exists() && f.posts.try_recv().is_ok());
    }

    /// A pre-rebase hook that hangs: a stop before the rebase runs no git,
    /// and one while it runs ends it and its hook; the branch stays, and
    /// collab's rebase worktree is gone.
    #[cfg(unix)]
    #[test]
    fn a_stop_ends_collab_s_rebase_before_and_while_its_hook_runs() {
        let f = Fixture::new();
        let tmp = tempfile::tempdir().unwrap();
        let (_w, approved) = approved_behind(&f, tmp.path());
        let root = &f.paths.root;
        let pid = tmp.path().join("hook.pid");
        let hook = root.join(".git/hooks/pre-rebase");
        std::fs::write(&hook, format!("#!/bin/sh\necho $$ > '{}'\nexec sleep 30\n", pid.display())).unwrap();
        std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let rebase = f.paths.data.join("rebase/bob");
        assert_eq!(super::checks::rebase_approved(&f.hub, root, &f.paths.data, "bob", &|| true), None);
        assert!(!pid.exists() && !rebase.exists());
        let stop = Arc::new(AtomicBool::new(false));
        let later = stop.clone();
        let file = pid.clone();
        let stopper = thread::spawn(move || {
            wait_until(|| file.exists());
            later.store(true, Ordering::Release);
        });
        let start = Instant::now();
        assert_eq!(super::checks::rebase_approved(&f.hub, root, &f.paths.data, "bob", &|| stop.load(Ordering::Acquire)), None);
        assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
        stopper.join().unwrap();
        assert!(process_gone(std::fs::read_to_string(&pid).unwrap().trim()));
        assert_eq!(git(root, &["rev-parse", "collab/bob"]), Some(approved));
        assert!(!rebase.exists());
    }

    fn wait_until(probe: impl Fn() -> bool) {
        let start = Instant::now();
        while !probe() {
            assert!(start.elapsed() < Duration::from_secs(5));
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn process_gone(pid: &str) -> bool {
        assert!(pid.parse::<u32>().is_ok(), "{pid}");
        let out = std::process::Command::new("ps").args(["-o", "stat=", "-p", pid]).output().unwrap();
        let state = String::from_utf8_lossy(&out.stdout);
        state.trim().is_empty() || state.trim().starts_with('Z')
    }

    #[test]
    fn timeout_kills_the_group_reports_the_tail_and_releases_the_queue() {
        let f = Fixture::new();
        let head = f.commit();
        std::fs::write(f.paths.data.join("check-timeout"), "3").unwrap();
        f.prepare(1, "ann");
        f.prepare(2, "bob");
        f.queue(1, "ann", &head, "echo discard-me; for n in $(seq 1 20); do echo line-$n; done; sleep 30 & echo child=$!; echo shell=$$ >&2; wait");
        f.queue(2, "bob", &head, "echo next");
        let timed_out = f.result();
        assert!(timed_out.body.contains("timed out (limit: 3 s)") && timed_out.body.contains("check-timeout"), "{}", timed_out.body);
        assert!(timed_out.body.lines().any(|l| l == "line-20") && !timed_out.body.lines().any(|l| l == "discard-me"), "{}", timed_out.body);
        for prefix in ["child=", "shell="] {
            let pid = timed_out.body.lines().find_map(|l| l.strip_prefix(prefix)).unwrap();
            wait_until(|| process_gone(pid));
        }
        assert!(f.result().body.contains("✓ task 2 at "));
        assert_eq!(f.status(1), "claimed");
        assert_eq!(f.status(2), "review");
    }

    #[test]
    fn acceptance_commands_share_the_projects_deadline() {
        let f = Fixture::new();
        let head = f.commit();
        // Each command ends in time alone, also on a loaded machine. Both together do not.
        std::fs::write(f.paths.data.join("check-timeout"), "4").unwrap();
        f.prepare(1, "ann");
        f.hub.write(|s| s.add_accept(1, "$ echo accept-started; sleep 2.5")).unwrap();
        f.queue(1, "ann", &head, "sleep 2.5");
        let post = f.result();
        assert!(post.body.contains("timed out") && post.body.lines().any(|l| l == "accept-started"), "{}", post.body);
    }

    #[test]
    fn a_timeout_leaves_no_child_from_a_successful_earlier_command() {
        let f = Fixture::new();
        let head = f.commit();
        std::fs::write(f.paths.data.join("check-timeout"), "3").unwrap();
        f.prepare(1, "ann");
        f.hub.write(|s| s.add_accept(1, "$ cat pid; sleep 60")).unwrap();
        f.queue(1, "ann", &head, "sleep 60 & echo child=$! > pid");
        let post = f.result();
        assert!(post.body.contains("timed out"), "{}", post.body);
        let pid = post.body.lines().find_map(|l| l.strip_prefix("child=")).unwrap();
        wait_until(|| process_gone(pid));
    }

    #[test]
    fn a_carried_checks_git_reads_do_not_block_a_different_done() {
        const SHIM_DIR: &str = "COLLAB_TEST_CARRIED_READY_SHIM";
        let Some(shim_dir) = std::env::var_os(SHIM_DIR) else {
            // Change PATH only for the fresh test process. The parallel
            // suite must never see this project's fake Git.
            use std::os::unix::fs::PermissionsExt;
            let tmp = tempfile::tempdir().unwrap();
            let shim = tmp.path().join("git");
            std::fs::write(
                &shim,
                "#!/bin/sh\nif [ \"$3:$6\" = 'rev-parse:collab/ann' ]; then echo $$ > \"$COLLAB_TEST_CARRIED_READY_SHIM/reading\"; exec sleep 60; fi\nexec \"$COLLAB_TEST_REAL_GIT\" \"$@\"\n",
            )
            .unwrap();
            std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o700)).unwrap();
            let path = std::env::var_os("PATH").unwrap();
            let git = std::env::split_paths(&path).map(|d| d.join("git")).find(|p| p.is_file()).unwrap();
            let path = std::env::join_paths(std::iter::once(tmp.path().to_owned()).chain(std::env::split_paths(&path))).unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "runtime::server::tests::check_queue::a_carried_checks_git_reads_do_not_block_a_different_done", "--nocapture"])
                .env("PATH", path)
                .env(SHIM_DIR, tmp.path())
                .env("COLLAB_TEST_REAL_GIT", git)
                .status()
                .unwrap();
            assert!(status.success());
            return;
        };
        let marker = std::path::PathBuf::from(shim_dir).join("reading");
        let f = Fixture::new();
        let head = f.commit();
        f.prepare(50, "ann");
        assert!(f.hub.write(|s| s.review(50, true, "approved")).unwrap());
        f.hub.set_done_at(50, &head).unwrap();
        run_check(
            f.hub.clone(),
            f.paths.root.clone().into(),
            f.paths.data.clone().into(),
            50,
            head.clone(),
            Checks::Commands { project: Some("true".into()), accept: String::new() },
            "ann".into(),
            None,
            true,
        );
        wait_until(|| std::fs::read_to_string(&marker).is_ok_and(|pid| !pid.trim().is_empty()));
        let pid = std::fs::read_to_string(marker).unwrap();

        assert!(git(&f.paths.root, &["branch", "collab/bob", &head]).is_some());
        std::fs::write(f.paths.data.join("check"), "true").unwrap();
        let mut bob = Local::join(f.hub.clone(), &f.paths, "bob").unwrap();
        let go = AtomicBool::new(false);
        let task = RawValue::from_string(r#"{"title":"independent check","claim":true}"#.into()).unwrap();
        let (out, err) = bob.call("task", Some(&task), "b1", &go);
        assert!(!err, "{out}");
        let done = RawValue::from_string(r#"{"id":1,"note":"independent delivery"}"#.into()).unwrap();
        let (out, err) = bob.call("done", Some(&done), "b2", &go);
        assert!(!err, "{out}");
        let post = f.result();
        assert!(post.body.contains("✓ task 1 at "), "{}", post.body);
        assert!(!process_gone(pid.trim()));

        f.hub.stop_checks(&["ann".into()]);
        let stopped = f.result();
        assert!(stopped.body.contains("task 50") && stopped.body.contains("stopped"), "{}", stopped.body);
        wait_until(|| process_gone(pid.trim()));
        assert_eq!(f.status(50), "claimed");
        assert!(f.hub.ready_at("ann").is_none());
    }

    #[test]
    fn a_carried_pass_waits_for_another_check_of_the_same_commit() {
        let f = Fixture::new();
        let root = &f.paths.root;
        let base = git(root, &["rev-parse", "HEAD"]).unwrap();
        let head = f.commit();
        assert!(git(root, &["branch", "collab/ann", &head]).is_some());
        assert!(git(root, &["reset", "--hard", &base]).is_some());
        std::fs::write(f.paths.data.join("check-timeout"), "8").unwrap();
        let target = f.paths.data.join("check-target");
        std::fs::create_dir_all(&target).unwrap();
        for id in 1..=2 {
            f.prepare(id, "ann");
            assert!(f.hub.write(|s| s.review(id, true, "approved")).unwrap());
            f.hub.set_done_at(id, &head).unwrap();
        }
        // The fixture can disappear on panic, before the check's own deadline.
        let gate = |name| {
            format!(
                concat!(
                    r#"echo $$ > "$CARGO_TARGET_DIR/carried-pass-{name}.pid"; touch started; tries=0; "#,
                    r#"while [ "$tries" -lt 400 ] && [ -d "$CARGO_TARGET_DIR" ] && kill -0 {owner}; do "#,
                    r#"test ! -f "$CARGO_TARGET_DIR/{name}" || exit 0; tries=$((tries + 1)); sleep 0.02; done; exit 1"#,
                ),
                name = name,
                owner = std::process::id(),
            )
        };
        f.hub.write(|s| s.add_accept(2, &format!("$ {}", gate("second")))).unwrap();
        let carry = |id, cmd| {
            let checks = Checks::Commands { project: cmd, accept: f.hub.write(|s| s.accept(id)).unwrap() };
            run_check(f.hub.clone(), root.clone().into(), f.paths.data.clone().into(), id, head.clone(), checks, "ann".into(), None, true);
        };
        carry(1, Some(gate("first")));
        f.started(1, &head);
        carry(2, None);
        std::fs::write(target.join("first"), "").unwrap();
        f.started(2, &head);
        let first = f.result();
        let mut out = String::new();
        let manual = Conn::ready_for(&f.hub, root, "ann", &mut out, &mut String::new()).unwrap();
        let early = f.hub.ready_at("ann");
        std::fs::write(target.join("second"), "").unwrap();

        assert!(first.body.contains("✓ task 1 at ") && first.body.contains("can call ready"), "{}", first.body);
        assert!(early.is_none());
        assert!(!manual && out.contains("task 2's check still runs"), "{out}");
        let second = f.result();
        assert!(second.body.contains("✓ task 2 at ") && second.body.contains("merges @ann's branch now"), "{}", second.body);
        assert_eq!(f.hub.ready_at("ann").as_deref(), Some(head.as_str()));
        for name in ["first", "second"] {
            let pid = std::fs::read_to_string(target.join(format!("carried-pass-{name}.pid"))).unwrap();
            wait_until(|| process_gone(pid.trim()));
        }
    }

    #[test]
    fn an_external_signal_gets_one_retry_but_an_exit_code_does_not() {
        let f = Fixture::new();
        let head = f.commit();
        for id in 1..=3 {
            f.prepare(id, "ann");
        }
        f.queue(
            1,
            "ann",
            &head,
            "mkdir -p \"$CARGO_TARGET_DIR\"; mark=\"$CARGO_TARGET_DIR/retry\"; if ! test -f \"$mark\"; then touch \"$mark\"; kill -9 $$; fi",
        );
        let retry = f.result();
        assert!(retry.body.contains("Retrying once") && retry.body.contains("signal 9 from outside collab after"), "{}", retry.body);
        assert!(f.result().body.contains("✓ task 1 at "));

        f.queue(2, "ann", &head, "kill -TERM $$");
        assert!(f.result().body.contains("Retrying once"));
        let back = f.result();
        assert!(back.body.contains("sent back task 2") && back.body.contains("signal 15 from outside collab after"), "{}", back.body);
        assert_eq!(f.status(2), "claimed");

        f.queue(3, "ann", &head, "exit 137");
        let back = f.result();
        assert!(back.body.contains("sent back task 3") && back.body.contains("exit status: 137"), "{}", back.body);
    }

    #[test]
    fn a_new_done_stops_the_old_check_and_publishes_only_the_new_result() {
        let f = Fixture::new();
        let root = &f.paths.root;
        let old = f.commit();
        assert!(git(root, &["branch", "collab/ann", &old]).is_some());
        let mut ann = Local::join(f.hub.clone(), &f.paths, "ann").unwrap();
        let go = AtomicBool::new(false);
        let task = RawValue::from_string(r#"{"title":"check test","claim":true}"#.into()).unwrap();
        let (out, err) = ann.call("task", Some(&task), "c1", &go);
        assert!(!err, "{out}");
        let done = RawValue::from_string(r#"{"id":1,"note":"ready"}"#.into()).unwrap();
        let check = f.paths.data.join("check");
        std::fs::write(&check, "touch started; sleep 60; exit 1").unwrap();
        let (out, err) = ann.call("done", Some(&done), "c2", &go);
        assert!(!err, "{out}");
        f.started(1, &old);
        let new = f.commit();
        assert!(git(root, &["branch", "-f", "collab/ann", &new]).is_some());
        std::fs::write(&check, "echo new-check").unwrap();
        let (out, err) = ann.call("done", Some(&done), "c3", &go);
        assert!(!err, "{out}");
        let post = f.result();
        assert!(post.body.contains("✓ task 1 at "), "{}", post.body);
        assert_eq!(post.about.sha.as_deref(), Some(new.as_str()));
        assert_eq!(f.status(1), "review");
    }

    #[test]
    fn stop_cancels_checks_before_and_during_execution() {
        let f = Fixture::new();
        let head = f.commit();
        f.prepare(1, "ann");
        f.prepare(2, "bob");
        f.queue(1, "ann", &head, "touch started; sleep 60");
        f.started(1, &head);
        f.queue(2, "bob", &head, "echo must-not-run; exit 1");
        f.hub.stop_checks(&["bob".into()]);
        let queued = f.result();
        assert!(queued.body.contains("task 2") && queued.body.contains("stopped") && !queued.body.contains("must-not-run"), "{}", queued.body);
        assert!(f.hub.checking(1));
        f.hub.stop_checks(&["all".into()]);
        let running = f.result();
        assert!(running.body.contains("task 1") && running.body.contains("stopped"), "{}", running.body);
        assert_eq!(f.status(1), "claimed");
        assert_eq!(f.status(2), "claimed");
    }

    #[test]
    fn stop_interrupts_git_before_the_check_command_starts() {
        use std::os::unix::fs::PermissionsExt;

        let f = Fixture::new();
        let head = f.commit();
        let hook = f.paths.root.join(".git/hooks/post-checkout");
        assert!(git(&f.paths.root, &["config", "core.hooksPath", hook.parent().unwrap().to_str().unwrap()]).is_some());
        std::fs::write(&hook, "#!/bin/sh\ntouch started\nsleep 60\n").unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o700)).unwrap();
        f.prepare(1, "ann");
        f.queue(1, "ann", &head, "echo must-not-run; exit 1");
        f.started(1, &head);
        f.hub.stop_checks(&["ann".into()]);
        let post = f.result();
        assert!(post.body.contains("stopped") && !post.body.contains("must-not-run"), "{}", post.body);
        assert_eq!(f.status(1), "claimed");
    }

    #[test]
    fn shutdown_leaves_an_interrupted_check_for_resume() {
        let f = Fixture::new();
        let head = f.commit();
        f.prepare(1, "ann");
        f.queue(1, "ann", &head, "touch started; sleep 60");
        f.started(1, &head);
        f.hub.stop_work();
        f.hub.drain_work();
        assert_eq!(f.status(1), "review");
        std::fs::write(f.paths.data.join("check"), "echo resumed").unwrap();
        let (_, posts) = restart_checks(&f);
        let post = posts.recv_timeout(Duration::from_secs(8)).unwrap();
        assert!(post.body.contains("✓ task 1 at "), "{}", post.body);
    }

    /// A container's records are locked, and git adds no worktree over a
    /// locked record even with `--force`.
    #[test]
    fn a_check_runs_where_the_folder_of_an_earlier_one_is_gone_and_leaves_no_record() {
        let check = || {
            let f = Fixture::new();
            let root = &f.paths.root;
            let head = f.commit();
            let left = f.paths.data.join("checks").join(format!("1-{}", &head[..7]));
            git(root, &[worktree::add(), &["-q", "--detach", &left.to_string_lossy(), &head]].concat()).unwrap();
            std::fs::remove_dir_all(&left).unwrap();
            f.prepare(1, "ann");
            // the command takes its own folder away too
            f.queue(1, "ann", &head, "test -e .git && rm -r \"$PWD\"");
            let post = f.result();
            assert!(post.body.contains("✓ task 1 at "), "{}", post.body);
            assert_eq!(git(root, &["worktree", "list"]).unwrap().lines().count(), 1);
        };
        check();
        crate::platform::run::in_container(check);
    }

    fn restart_checks(f: &Fixture) -> (Arc<Hub>, mpsc::Receiver<hub::Posted>) {
        let hub = Arc::new(Hub::new(Session::new(Database::open(&f.paths.dsn).unwrap()).unwrap()).unwrap());
        f.restarted.borrow_mut().push(hub.clone());
        let (tx, posts) = mpsc::channel();
        hub.set_listener(tx);
        resume_checks(&hub, &f.paths.root.clone().into(), &f.paths.data.clone().into());
        (hub, posts)
    }

    #[test]
    fn a_saved_solo_local_check_does_not_approve_the_branch_in_pr_mode() {
        let f = Fixture::with_person(None);
        let root = &f.paths.root;
        let commit = f.commit();
        git(root, &["branch", "collab/ann", &commit]).unwrap();
        std::fs::write(f.paths.data.join("check"), "git rev-parse HEAD").unwrap();
        let mut ann = Local::join(f.hub.clone(), &f.paths, "ann").unwrap();
        let go = AtomicBool::new(false);
        let task = RawValue::from_string(r#"{"title":"check the branch","claim":true}"#.into()).unwrap();
        assert!(!ann.call("task", Some(&task), "1", &go).1);
        let done = RawValue::from_string(r#"{"id":1,"note":"branch"}"#.into()).unwrap();
        super::super::tools::CUT_AFTER_DONE_WRITE.with(|cut| cut.set(true));
        let (out, err) = ann.call("done", Some(&done), "2", &go);
        assert!(err && out.contains("Test cut after the task write"), "{out}");

        let db = Database::open(&f.paths.dsn).unwrap();
        let hub = Arc::new(Hub::with_main_flow(Session::new(db).unwrap(), MainFlow::Pr).unwrap());
        f.restarted.borrow_mut().push(hub.clone());
        let (tx, posts) = mpsc::channel();
        hub.set_listener(tx);
        resume_checks(&hub, &root.clone().into(), &f.paths.data.clone().into());
        let post = posts.recv_timeout(Duration::from_secs(8)).unwrap();
        assert!(post.body.contains(PR_MAIN_FLOW) && !post.body.contains("approved"), "{}", post.body);
        assert_eq!(hub.approved_at("ann"), None);
        assert_eq!(hub.ready_at("ann"), None);
    }

    #[test]
    fn a_mode_change_after_restart_needs_new_review() {
        let f = Fixture::with_person(None);
        let root = &f.paths.root;
        let run = |args: &[&str]| git(root, &[&["-c", "user.name=t", "-c", "user.email=t@t"][..], args].concat()).unwrap_or_else(|| panic!("git {args:?}"));
        std::fs::write(root.join("f"), "before\n").unwrap();
        run(&["add", "f"]);
        run(&["commit", "--no-gpg-sign", "-qm", "base file"]);
        let base = run(&["rev-parse", "HEAD"]);
        run(&["switch", "-qc", "collab/ann"]);
        std::fs::write(root.join("f"), "after\n").unwrap();
        run(&["commit", "--no-gpg-sign", "-qam", "edit"]);
        let approved = run(&["rev-parse", "HEAD"]);
        run(&["switch", "-q", "main"]);

        let mut ann = Local::join(f.hub.clone(), &f.paths, "ann").unwrap();
        let go = AtomicBool::new(false);
        let task = RawValue::from_string(r#"{"title":"edit the file","claim":true}"#.into()).unwrap();
        let (out, err) = ann.call("task", Some(&task), "1", &go);
        assert!(!err, "{out}");
        let done = RawValue::from_string(r#"{"id":1,"note":"edit ready"}"#.into()).unwrap();
        let (out, err) = ann.call("done", Some(&done), "2", &go);
        assert!(!err, "{out}");
        assert_eq!(f.status(1), "done");
        drop(ann);

        let (hub, posts) = restart_checks(&f);
        assert_eq!(hub.approved_at("ann").as_deref(), Some(approved.as_str()));
        hub.set_person("person");
        std::fs::write(f.paths.data.join("check"), "true\n").unwrap();
        run(&["switch", "-q", "collab/ann"]);
        run(&["update-index", "--chmod=+x", "f"]);
        run(&["commit", "--no-gpg-sign", "-qm", "make the edited file executable"]);
        let changed = run(&["rev-parse", "HEAD"]);
        run(&["switch", "-qf", "main"]);
        assert_eq!(run(&["rev-parse", "HEAD"]), base);
        assert_eq!(run(&["rev-parse", &format!("{approved}:f")]), run(&["rev-parse", &format!("{changed}:f")]));

        let mut ann = Local::join(hub.clone(), &f.paths, "ann").unwrap();
        let done = RawValue::from_string(r#"{"id":1,"note":"mode changed"}"#.into()).unwrap();
        let (out, err) = ann.call("done", Some(&done), "3", &go);
        assert!(!err && out.contains("@person reviews it"), "{out}");
        let until = Instant::now() + Duration::from_secs(8);
        let pass = loop {
            let post = posts.recv_timeout(until.saturating_duration_since(Instant::now())).expect("missing check result");
            if post.kind == "check" {
                break post;
            }
        };
        assert_eq!(pass.about.step.as_deref(), Some("check.pass"), "{}", pass.body);
        assert_eq!(hub.write(|s| s.task(1)).unwrap().unwrap().0, "review");
        assert_eq!(hub.done_at(1).as_deref(), Some(changed.as_str()));
        assert_eq!(hub.approved_at("ann").as_deref(), Some(approved.as_str()));
    }

    #[test]
    fn a_pr_done_without_a_check_does_not_approve_the_local_branch() {
        for with_approval in [false, true] {
            let f = Fixture::with_person(None);
            let root = &f.paths.root;
            let branch = f.commit();
            assert!(git(root, &["branch", "collab/ann", &branch]).is_some());
            if with_approval {
                f.hub.set_approved("ann", &branch).unwrap();
            }
            let head = f.commit();
            assert_ne!(head, branch);
            assert!(git(root, &["remote", "add", "origin", root.to_str().unwrap()]).is_some());
            assert!(git(root, &["update-ref", "refs/pull/7/head", &head]).is_some());
            pr_flow::fake_delivery_pr("main", &branch, &head);

            let mut ann = Local::join(f.hub.clone(), &f.paths, "ann").unwrap();
            let go = AtomicBool::new(false);
            let task = RawValue::from_string(r#"{"title":"finish the task","claim":true}"#.into()).unwrap();
            let (out, err) = ann.call("task", Some(&task), "1", &go);
            assert!(!err, "{out}");
            let done = RawValue::from_string(r#"{"id":1,"pr":7,"note":"finished"}"#.into()).unwrap();
            let (out, err) = ann.call("done", Some(&done), "2", &go);
            assert!(!err, "{out}");
            assert_eq!(f.status(1), "done");
            assert_eq!(f.hub.done_at(1).as_deref(), Some(head.as_str()));
            assert_eq!(f.hub.read(Session::check_offer).unwrap(), Some(crate::store::CheckOffer::Pending(head.clone())));
            assert_eq!(f.hub.write(|s| s.pr(1)).unwrap(), Some(7));
            let prior = with_approval.then_some(branch.as_str());
            assert_eq!(f.hub.approved_at("ann").as_deref(), prior);
            let (hub, _) = restart_checks(&f);
            assert_eq!(hub.approved_at("ann").as_deref(), prior);

            let (out, err) = ann.call("task", Some(&task), "3", &go);
            assert!(!err, "{out}");
            let done = RawValue::from_string(r#"{"id":2,"note":"finished"}"#.into()).unwrap();
            let (out, err) = ann.call("done", Some(&done), "4", &go);
            assert!(!err, "{out}");
            assert_eq!(f.status(2), "done");
            assert_eq!(f.hub.approved_at("ann").as_deref(), Some(branch.as_str()));
        }
    }

    #[test]
    fn a_pr_check_recovers_its_pr_target_even_without_a_done_notice() {
        for person in [None, Some("person")] {
            let f = Fixture::with_person(person);
            let root = &f.paths.root;
            let prior = git(root, &["rev-parse", "HEAD"]).unwrap();
            f.hub.set_approved("ann", &prior).unwrap();
            let head = f.commit();
            assert_ne!(head, prior);
            assert!(git(root, &["remote", "add", "origin", root.to_str().unwrap()]).is_some());
            assert!(git(root, &["update-ref", "refs/pull/7/head", &head]).is_some());
            pr_flow::fake_delivery_pr("main", &prior, &head);
            std::fs::write(f.paths.data.join("check"), format!(r#"test "$(git rev-parse HEAD)" = {head}"#)).unwrap();
            let mut ann = Local::join(f.hub.clone(), &f.paths, "ann").unwrap();
            let go = AtomicBool::new(false);
            let task = RawValue::from_string(r#"{"title":"check the PR","claim":true}"#.into()).unwrap();
            let (out, err) = ann.call("task", Some(&task), "1", &go);
            assert!(!err, "{out}");
            let done = RawValue::from_string(r#"{"id":1,"pr":7,"note":"finished"}"#.into()).unwrap();
            super::super::tools::CUT_AFTER_DONE_WRITE.with(|cut| cut.set(true));
            let (out, err) = ann.call("done", Some(&done), "2", &go);
            assert!(err && out.contains("Test cut after the task write"), "{out}");
            assert!(!f.hub.checking(1));
            assert!(f.hub.write(|s| s.done_notice(1)).unwrap().is_none());

            let (hub, posts) = restart_checks(&f);
            let pass = posts.recv_timeout(Duration::from_secs(8)).unwrap();
            assert_eq!(pass.about.sha.as_deref(), Some(head.as_str()));
            if let Some(reviewer) = person {
                assert_eq!(pass.about.step.as_deref(), Some("check.pass"), "{}", pass.body);
                let mut out = String::new();
                assert!(review(&hub, root, &f.paths.data, reviewer, 1, true, "ok", &[], &[], &[], None, &mut out).unwrap(), "{out}");
            } else {
                assert_eq!(pass.about.step.as_deref(), Some("check.alone"), "{}", pass.body);
            }
            assert_eq!(hub.approved_at("ann").as_deref(), Some(prior.as_str()), "{person:?}: {}", pass.body);
            assert_eq!(hub.write(|s| s.pr(1)).unwrap(), Some(7));
        }
    }

    #[test]
    fn restart_does_not_credit_a_legacy_pass_for_a_different_full_sha() {
        let f = Fixture::new();
        let head = f.commit();
        let old = format!("{}{}", &head[..7], if head.ends_with('0') { "1".repeat(33) } else { "0".repeat(33) });
        f.prepare(1, "ann");
        f.hub.set_done_at(1, &head).unwrap();
        let about = |step| About { sha: Some(old.clone()), whom: Some("person".into()), ..About::of("ann", Some(1), Some(step)) };
        f.hub.notice_to("done", "old delivery", None, about("done.check")).unwrap();
        f.hub.notice_to("check", &format!("✓ task 1's check passed at {} in 0m00s", &old[..7]), None, about("check.pass")).unwrap();
        f.hub.notice_to("done", "new delivery", None, About { sha: Some(head.clone()), ..about("done.check") }).unwrap();
        f.hub.write(|s| s.add_accept(1, "$ false")).unwrap();

        let (hub, posts) = restart_checks(&f);
        let post = posts.recv_timeout(Duration::from_secs(8)).expect("the new delivery must check");
        assert_eq!(post.about.step.as_deref(), Some("review.back"), "{}", post.body);
        assert!(post.body.contains("`false` failed"), "{}", post.body);
        assert!(hub.approved_at("ann").is_none());
    }

    #[test]
    fn a_saved_pass_survives_a_failed_notice_but_not_redelivery_at_the_same_sha() {
        let f = Fixture::new();
        let root = &f.paths.root;
        let head = f.commit();
        assert!(git(root, &["branch", "collab/ann", &head]).is_some());
        let target = f.paths.data.join("check-target");
        std::fs::create_dir_all(&target).unwrap();
        let mut ann = Local::join(f.hub.clone(), &f.paths, "ann").unwrap();
        let go = AtomicBool::new(false);
        let task = RawValue::from_string(r#"{"title":"check","claim":true}"#.into()).unwrap();
        let (out, err) = ann.call("task", Some(&task), "1", &go);
        assert!(!err, "{out}");
        let done = RawValue::from_string(r#"{"id":1,"note":"finished"}"#.into()).unwrap();
        std::fs::write(
            f.paths.data.join("check"),
            r#"touch started; tries=0; while [ "$tries" -lt 400 ]; do test ! -f "$CARGO_TARGET_DIR/release" || exit 0; tries=$((tries + 1)); sleep 0.02; done; exit 1"#,
        ).unwrap();
        let (out, err) = ann.call("done", Some(&done), "2", &go);
        assert!(!err, "{out}");
        f.started(1, &head);
        let edit = RawValue::from_string(r#"{"id":1,"accept":["$ false"]}"#.into()).unwrap();
        let (out, err) = ann.call("task_accept", Some(&edit), "edit", &go);
        assert!(err && out.contains("is review"), "{out}");

        let db = Database::open(&f.paths.dsn).unwrap();
        let next = f.hub.next_msg();
        db.execute("INSERT INTO messages (id, author, kind, body) VALUES ($1, 'test', 'say', 'conflict')", (next,)).unwrap();
        std::fs::write(target.join("release"), "").unwrap();
        // Waiting for the result lock also waits for the failed notice attempt.
        wait_until(|| !f.hub.checking(1));
        drop(f.hub.lock_check_result(|| false).unwrap());
        db.execute("DELETE FROM messages WHERE id = $1", (next,)).unwrap();
        assert!(f.posts.try_iter().all(|p| p.about.step.as_deref() != Some("check.pass")));

        let (hub, posts) = restart_checks(&f);
        assert!(!hub.checking(1), "a saved pass does not depend on its notice");
        assert!(hub.write(|s| check_allows_review(s, &f.paths.data, 1, Some(&head), false)).unwrap());
        let first = hub.write(|s| s.delivery(1)).unwrap().unwrap().0;
        hub.set_person("person");
        let mut out = String::new();
        assert!(review(&hub, root, &f.paths.data, "person", 1, false, "add check", &["$ false"], &[], &[], None, &mut out).unwrap(), "{out}");
        let mut ann = Local::join(hub.clone(), &f.paths, "ann").unwrap();
        let next = hub.next_msg();
        db.execute("INSERT INTO messages (id, author, kind, body) VALUES ($1, 'test', 'say', 'conflict')", (next,)).unwrap();
        let (out, err) = ann.call("done", Some(&done), "3", &go);
        assert!(err, "{out}");
        assert!(!hub.checking(1));
        assert!(!hub.pass_delivery(1, first, &head, Some("ann")).unwrap());
        db.execute("DELETE FROM messages WHERE id = $1", (next,)).unwrap();
        let mut out = String::new();
        assert!(!review(&hub, root, &f.paths.data, "person", 1, true, "approve", &[], &[], &[], None, &mut out).unwrap());
        assert!(out.contains("has not passed for this delivery"), "{out}");
        drop(posts);

        let (hub, posts) = restart_checks(&f);
        let back = loop {
            let p = posts.recv_timeout(Duration::from_secs(8)).unwrap();
            if p.body.contains("`false` failed") {
                break p;
            }
        };
        assert_eq!(back.about.step.as_deref(), Some("review.back"), "{}", back.body);
        assert!(hub.approved_at("ann").is_none());
    }

    #[test]
    fn no_commit_with_commands_requires_a_head() {
        let f = Fixture::with_person(None);
        let root = &f.paths.root;
        assert!(git(root, &["symbolic-ref", "HEAD", "refs/heads/unborn"]).is_some());
        let mut ann = Local::join(f.hub.clone(), &f.paths, "ann").unwrap();
        let call = |ann: &mut Local, name, args: &str| ann.call(name, Some(&RawValue::from_string(args.to_owned()).unwrap()), "1", &AtomicBool::new(false)).0;
        call(&mut ann, "task", r#"{"title":"run a check","claim":true,"accept":["$ false"]}"#);
        assert_eq!(f.status(1), "claimed");
        let refused = call(&mut ann, "done", r#"{"id":1,"no_commit":true,"note":"finished"}"#);
        assert_eq!(f.status(1), "claimed", "{refused}");
        assert!(refused.contains("main checkout has no commit"), "{refused}");

        call(&mut ann, "task", r#"{"title":"report a result","claim":true}"#);
        let accepted = call(&mut ann, "done", r#"{"id":2,"no_commit":true,"note":"finished"}"#);
        assert_eq!(f.status(2), "done", "{accepted}");

        drop(ann);
        let (hub, posts) = restart_checks(&f);
        assert!(!hub.checking(1));
        hub.drain_work();
        assert!(posts.try_recv().is_err());
        assert_eq!(hub.write(|s| s.task(1)).unwrap().unwrap().0, "claimed");
        assert_eq!(hub.write(|s| s.task(2)).unwrap().unwrap().0, "done");
    }

    #[test]
    fn restart_resumes_a_solo_no_commit_check_at_the_delivered_head() {
        let f = Fixture::with_person(None);
        let head = git(&f.paths.root, &["rev-parse", "HEAD"]).unwrap();
        let command = format!(
            r#"$ test "$(git rev-parse HEAD)" = {head} && mkdir -p "$CARGO_TARGET_DIR" && if ! test -f "$CARGO_TARGET_DIR/once"; then touch "$CARGO_TARGET_DIR/once" started; sleep 60; fi"#
        );
        let mut ann = Local::join(f.hub.clone(), &f.paths, "ann").unwrap();
        let task = RawValue::from_string(serde_json::json!({"title":"run a check","claim":true,"accept":[command]}).to_string()).unwrap();
        let go = AtomicBool::new(false);
        let (text, err) = ann.call("task", Some(&task), "1", &go);
        assert!(!err, "{text}");
        let done = RawValue::from_string(r#"{"id":1,"no_commit":true,"note":"finished"}"#.into()).unwrap();
        let (text, err) = ann.call("done", Some(&done), "2", &go);
        assert!(!err, "{text}");
        f.started(1, &head);
        f.hub.stop_work();
        f.hub.drain_work();
        assert_ne!(head, f.commit());

        let (hub, posts) = restart_checks(&f);
        assert!(hub.checking(1), "restart did not queue the interrupted check");
        let passed = posts.recv_timeout(Duration::from_secs(8)).unwrap();
        assert_eq!(passed.about.step.as_deref(), Some("check.alone"), "{}", passed.body);
        assert_eq!(passed.about.sha.as_deref(), Some(head.as_str()));
        assert_eq!(f.status(1), "done");
        assert!(hub.approved_at("ann").is_none());
        let (again, _) = restart_checks(&f);
        assert!(!again.checking(1), "a passed check must not run again");
    }

    #[test]
    fn a_restarted_check_does_not_pass_with_unreadable_criteria() {
        let f = Fixture::new();
        let head = f.commit();
        f.prepare(1, "ann");
        f.hub.write(|s| s.add_accept(1, "$ false")).unwrap();
        f.hub.set_done_at(1, &head).unwrap();
        // The project check alone would pass, but its result cannot replace
        // the unreadable task command.
        std::fs::write(f.paths.data.join("check"), "true").unwrap();
        let db = Database::open(&f.paths.dsn).unwrap();
        db.execute("ALTER TABLE tasks DROP COLUMN accept", ()).unwrap();
        let (hub, posts) = restart_checks(&f);
        let post = posts.recv_timeout(Duration::from_secs(8)).unwrap();
        assert_eq!(post.about.step.as_deref(), Some("review.back"), "{}", post.body);
        assert!(post.body.contains("Could not read acceptance criteria"), "{}", post.body);
        assert_eq!(hub.write(|s| s.task(1)).unwrap().unwrap().0, "claimed");
        assert!(!hub.write(|s| s.passed(1, &head[..7])).unwrap());
    }

    #[test]
    fn a_review_cannot_approve_or_rebase_when_its_criteria_cannot_be_read() {
        let f = Fixture::new();
        let root = &f.paths.root;
        assert!(git(root, &["config", "user.name", "Test"]).is_some());
        assert!(git(root, &["config", "user.email", "test@example.com"]).is_some());
        assert!(git(root, &["switch", "-qc", "collab/ann"]).is_some());
        std::fs::write(root.join("parser"), "content\n").unwrap();
        assert!(git(root, &["add", "parser"]).is_some());
        let head = f.commit();
        assert!(git(root, &["switch", "-q", "main"]).is_some());
        let main = f.commit();
        f.prepare(1, "ann");
        f.hub.write(|s| s.add_accept(1, "$ false")).unwrap();
        f.hub.set_done_at(1, &head).unwrap();
        // Without the criteria, the review cannot record its decision or
        // approve a commit that would otherwise be rebased and merged.
        let db = Database::open(&f.paths.dsn).unwrap();
        db.execute("ALTER TABLE tasks DROP COLUMN accept", ()).unwrap();
        let err = review(&f.hub, root, &f.paths.data, "person", 1, true, "approved", &[], &[], &[], None, &mut String::new()).unwrap_err();
        assert!(err.to_string().contains("Could not read acceptance criteria for task 1"), "{err}");
        assert!(f.posts.try_iter().all(|p| p.about.step.as_deref() != Some("review.approve")));
        assert_eq!(f.status(1), "review");
        assert!(f.hub.approved_at("ann").is_none());
        assert_eq!(git(root, &["rev-parse", "collab/ann"]).unwrap(), head);
        assert_eq!(git(root, &["rev-parse", "HEAD"]).unwrap(), main);
    }
}

#[cfg(windows)]
#[test]
fn a_timed_out_check_kills_its_windows_job() {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::process::Command;
    use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject};

    const PID_FILE: &str = "COLLAB_TEST_CHECK_CHILD_PID_FILE";
    if let Some(pid_file) = std::env::var_os(PID_FILE) {
        let mut child = Command::new("ping.exe").args(["-n", "300", "127.0.0.1"]).spawn().unwrap();
        let pending = Path::new(&pid_file).with_extension("pending");
        std::fs::write(&pending, child.id().to_string()).unwrap();
        std::fs::rename(pending, pid_file).unwrap();
        let _ = child.wait();
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", "runtime::server::tests::a_timed_out_check_kills_its_windows_job"]).env(PID_FILE, &pid_file);
    let limit = Duration::from_secs(5);
    let mut observed = None;
    let (end, text) = run_limited_with_clock(&mut cmd, limit, &|| false, |start| {
        if let Some(pid) = std::fs::read_to_string(&pid_file).ok().and_then(|text| text.parse::<u32>().ok()) {
            // SAFETY: Own the live process handle returned by OpenProcess.
            let raw = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, pid) };
            if !raw.is_null() {
                let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
                if unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) } == WAIT_TIMEOUT {
                    observed = Some((pid, handle));
                    return limit;
                }
            }
        }
        // Test the timeout only once a descendant is known alive. This
        // watchdog is only a bound on a broken fixture, not the check limit.
        if start.elapsed() >= Duration::from_secs(30) { limit } else { Duration::ZERO }
    })
    .unwrap();
    let (pid, handle) = observed.unwrap_or_else(|| panic!("the job's child never became ready: {end:?}: {text}"));
    let ended = unsafe { WaitForSingleObject(handle.as_raw_handle(), 5000) } == WAIT_OBJECT_0;
    if !ended {
        unsafe { TerminateProcess(handle.as_raw_handle(), 1) };
    }
    assert!(matches!(end, End::Late), "{end:?}: {text}");
    assert!(ended, "the job's child {pid} is alive");
}

/// A member in plan mode adds no task until its plan's approval:
/// after `plan_mode`, with its plan in review, sent back and after a
/// restart. Approved, `task` works, and `from` names the plan with no
/// `read` between.
#[test]
fn a_member_in_plan_mode_adds_no_task_until_the_plan_s_approval() {
    use serde_json::{Value, json};

    enum Member {
        Local(Box<Local>),
        Socket(Stream, BufReader<Stream>),
    }
    impl Member {
        fn join(hub: &Arc<Hub>, paths: &Paths, name: &str, hello: Option<&str>) -> Member {
            let Some(mode) = hello else { return Member::Local(Box::new(Local::join(hub.clone(), paths, name).unwrap())) };
            let mut w = ipc::connect(&paths.sock).unwrap();
            ipc::read_timeout(&w, Some(Duration::from_secs(10))).unwrap();
            let r = BufReader::new(ipc::clone(&w).unwrap());
            writeln!(w, "collab-hello {name} {mode}").unwrap();
            Member::Socket(w, r)
        }
        fn call(&mut self, tool: &str, args: Value) -> (String, bool) {
            match self {
                Member::Local(l) => {
                    let args = RawValue::from_string(args.to_string()).unwrap();
                    l.call(tool, Some(&args), "c", &AtomicBool::new(false))
                }
                Member::Socket(w, r) => {
                    let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": args}});
                    writeln!(w, "{call}").unwrap();
                    let mut line = String::new();
                    r.read_line(&mut line).unwrap();
                    let reply: Value = serde_json::from_str(&line).unwrap();
                    let result = &reply["result"];
                    (result["content"][0]["text"].as_str().unwrap().to_owned(), result["isError"] == true)
                }
            }
        }
    }

    let refused = format!("`task` {IN_PLAN_MODE}");
    let adds = [json!({"title": "Split the parser"}), json!({"title": "Split the parser", "claim": true}), json!({"title": "Later", "at": "+1h"})];
    // OpenAI and saved-endpoint members call in collab's process (Local),
    // Antigravity on an acp socket, Claude Code on a managed one: its plan
    // mode before ExitPlanMode is the screen's (a_claude_member_adds_no_task_before_its_plan_s_approval)
    for (name, hello) in [("openai", None), ("endpoint", None), ("gem", Some("acp")), ("carl", Some("managed"))] {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
        let (hub, server) = start(&paths).unwrap();
        hub.set_person("robin");
        let mut m = Member::join(&hub, &paths, name, hello);
        let refuses = |m: &mut Member, when: &str| {
            for args in &adds {
                assert_eq!(m.call("task", args.clone()), (refused.clone(), true), "{name} {when}: {args}");
            }
        };
        if hello != Some("managed") {
            let (text, err) = m.call("plan_mode", json!({}));
            assert!(!err, "{text}");
            refuses(&mut m, "before its plan");
        }
        let plan_id = hub.next_msg();
        plan(&hub, name, "1. split the parser").unwrap();
        refuses(&mut m, "in review");
        hub.write(|s| s.set_plan(plan_id, "plan.back")).unwrap();
        refuses(&mut m, "sent back");
        drop(m);
        server.close().unwrap();
        drop(hub);
        let (hub, server) = start(&paths).unwrap();
        hub.set_person("robin");
        let mut m = Member::join(&hub, &paths, name, hello);
        refuses(&mut m, "after a restart");
        // the approval, as the screen settles it: the marker, then the step
        let _ = std::fs::remove_file(crate::platform::paths::planning_file(&paths.data, name));
        hub.write(|s| s.set_plan(plan_id, "plan.approved")).unwrap();
        let (text, err) = m.call("task", json!({"title": "Split the parser", "from": plan_id}));
        assert!(!err, "{name}: {text}");
        assert_eq!(hub.read(|s| s.task(1)).unwrap().unwrap().2, format!("Split the parser (from #{plan_id})"), "{name}");
        drop(m);
        server.close().unwrap();
    }
}
