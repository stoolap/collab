//! SIGTERM to a group with no terminal while a member of it works.

use std::io::{BufRead as _, BufReader};
use std::net::TcpListener;
use std::sync::Mutex;

use serde_json::{Value, json};

use super::*;

/// Its handler is there once the start stage runs.
pub(super) fn terminate() {
    // SAFETY: the process handles this signal.
    assert_eq!(unsafe { libc::raise(libc::SIGTERM) }, 0);
}

/// What each request to the fake provider held.
type Requests = Arc<Mutex<Vec<Vec<Value>>>>;

/// ann runs on a provider that answers with the next of `calls`, and after
/// them with a text. Call it before the test starts a thread.
fn ann_runs(kite: &Kite, calls: Vec<Value>) -> Requests {
    crate::platform::paths::make_dir(&kite.paths.data).unwrap();
    fs::write(kite.paths.data.join("models"), "ann openai/gpt-test -\n").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    // SAFETY: no other thread of this process reads the environment yet.
    unsafe {
        std::env::set_var("COLLAB_OPENAI_URL", format!("http://{}/v1", listener.local_addr().unwrap()));
        std::env::set_var("COLLAB_OPENAI_TOKEN", "fixture-token");
    }
    agents::FAKE_OPENAI.set(()).unwrap();
    let requests = Requests::default();
    let seen = requests.clone();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = BufReader::new(stream.unwrap());
            let (mut first, mut size) = (String::new(), 0);
            stream.read_line(&mut first).unwrap();
            loop {
                let mut line = String::new();
                if stream.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
                if let Some(length) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    size = length.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; size];
            stream.read_exact(&mut body).unwrap();
            let (kind, answer) = if first.starts_with("POST ") {
                let mut body: Value = serde_json::from_slice(&body).unwrap();
                let Value::Array(items) = body["input"].take() else { panic!("{body}") };
                let mut item = match calls.get(outputs(&items).len()) {
                    Some(call) => call.clone(),
                    None => json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "Finished."}]}),
                };
                if item["type"] == "function_call" {
                    item["call_id"] = format!("call{}", outputs(&items).len()).into();
                }
                seen.lock().unwrap().push(items);
                let done = json!({"type": "response.completed", "response": {"usage": {"input_tokens": 100, "output_tokens": 5}}});
                let text = json!({"type": "response.output_text.delta", "delta": item["content"][0]["text"].as_str().unwrap_or_default()});
                let item = json!({"type": "response.output_item.done", "item": item});
                ("text/event-stream", format!("data: {text}\n\ndata: {item}\n\ndata: {done}\n\n"))
            } else {
                let model = json!({"slug": "gpt-test", "display_name": "Test", "visibility": "list", "context_window": 123456, "shell_type": "shell_command"});
                ("application/json", json!({ "models": [model] }).to_string())
            };
            let head = format!("HTTP/1.1 200 OK\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", answer.len());
            // The group may stop during the answer.
            let _ = stream.get_mut().write_all((head + &answer).as_bytes());
        }
    });
    requests
}

fn call(name: &str, arguments: Value) -> Value {
    json!({"type": "function_call", "name": name, "arguments": arguments.to_string()})
}

fn outputs(items: &[Value]) -> Vec<&Value> {
    items.iter().filter(|item| item["type"] == "function_call_output").collect()
}

impl Kite {
    fn serve_the_group(&self) -> Served {
        let served = self.serve();
        self.wait_for_the_group();
        served
    }

    fn say(&self, text: &str) {
        let said = self.ask(&format!("say {}\n{text}", text.len()));
        assert!(said.starts_with('#'), "{said}");
    }

    /// The process that wrote its id to `name`.
    fn pid(&self, name: &str) -> i32 {
        let file = self.dir.join("open").join(name);
        until(name, || fs::read_to_string(&file).is_ok_and(|pid| pid.ends_with('\n')));
        fs::read_to_string(&file).unwrap().trim().parse().unwrap()
    }
}

fn gone(pid: i32) {
    // SAFETY: signal zero only checks whether the process exists.
    until("the process ends", || unsafe { libc::kill(pid, 0) } == -1);
}

#[test]
fn sigterm_ends_a_turn_as_quit_does_and_the_next_start_goes_on() {
    let kite = Kite::new();
    kite.open(GIT);
    kite.open(PAGE);
    let open = kite.dir.join("open").display().to_string();
    let requests = ann_runs(
        &kite,
        vec![
            call("shell", json!({"command": format!("echo ran >> '{open}/effect'; echo first-result")})),
            call("shell", json!({"command": format!("echo $$ >> '{open}/tool'; exec sleep 60")})),
        ],
    );
    let served = kite.serve_the_group();
    kite.say("@ann go");
    let tool = kite.pid("tool");
    terminate();
    served.end().unwrap();
    gone(tool);
    assert!(!kite.paths.sock.exists());
    let before = requests.lock().unwrap().len();
    assert_eq!(before, 2);

    let served = kite.serve_the_group();
    let mut tab = kite.pair();
    // the state of the card of a call that a stop cut
    tab.shows("\"cancelled\"");
    kite.say("@ann go on");
    until("the turn goes on", || requests.lock().unwrap().len() > before);
    let last = requests.lock().unwrap().last().unwrap().clone();
    let outputs = outputs(&last);
    assert_eq!(outputs.iter().map(|item| &item["call_id"]).collect::<Vec<_>>(), ["call0", "call1"], "{last:?}");
    assert!(outputs[0].to_string().contains("first-result"), "{last:?}");
    tab.shows("Finished.");
    for (file, lines) in [("effect", "ran\n".to_owned()), ("tool", format!("{tool}\n"))] {
        assert_eq!(fs::read_to_string(kite.dir.join("open").join(file)).unwrap(), lines, "neither command ran again");
    }
    served.stop().unwrap();
}

#[test]
fn sigterm_ends_a_running_check_and_the_next_start_runs_it_again() {
    let kite = Kite::new();
    kite.open(GIT);
    kite.open(PAGE);
    ann_runs(
        &kite,
        vec![
            call("task", json!({"title": "parser", "claim": true})),
            call("shell", json!({"command": "git commit --no-gpg-sign --allow-empty -qm parser"})),
            call("done", json!({"id": 1, "note": "The parser."})),
        ],
    );
    fs::write(kite.paths.data.join("check"), format!("echo $$ > '{}/open/check'; exec sleep 60\n", kite.dir.display())).unwrap();
    let served = kite.serve_the_group();
    kite.say("@ann go");
    let check = kite.pid("check");
    terminate();
    served.end().unwrap();
    gone(check);

    kite.close("check");
    let served = kite.serve_the_group();
    let check = kite.pid("check");
    served.stop().unwrap();
    gone(check);
}
