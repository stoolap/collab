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
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::mpsc;

const KEY: &str = "fake-chat-key-0123456789";

/// What a fake endpoint answers: a status, a content type and a body.
struct Reply(u16, &'static str, String);

fn sse(events: &[Value]) -> Reply {
    let mut body = String::new();
    for e in events {
        body.push_str(&format!("data: {e}\n\n"));
    }
    body.push_str("data: [DONE]\n\n");
    Reply(200, "text/event-stream", body)
}

fn json_reply(status: u16, body: &str) -> Reply {
    Reply(status, "application/json", body.to_owned())
}

/// A loopback endpoint that answers each request in turn and sends the
/// bodies it took back.
fn fake(replies: Vec<Reply>) -> (Endpoint, mpsc::Receiver<Value>, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let (tx, rx) = mpsc::channel();
    let server = std::thread::spawn(move || {
        for Reply(status, kind, body) in replies {
            let (mut socket, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
                    length = n.trim().parse().unwrap();
                }
            }
            let mut took = vec![0; length];
            reader.read_exact(&mut took).unwrap();
            tx.send(serde_json::from_slice(&took).unwrap()).unwrap();
            write!(socket, "HTTP/1.1 {status} Test\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        }
    });
    (endpoint_at(&url), rx, server)
}

fn endpoint_at(url: &str) -> Endpoint {
    Endpoint { name: "e".into(), url: url.into(), key: endpoint::Key::parse(KEY.into()).unwrap(), models: Vec::new() }
}

fn body() -> String {
    format!(r#"{{"model":"m","messages":[{{"role":"user","content":"hi"}}],"tools":[],"stream":true{USAGE}"#)
}

fn none(_: &str) -> bool {
    false
}

fn ask(endpoint: &Endpoint, taken: &dyn Fn(&str) -> bool) -> (Result<Answer, Failure>, Vec<String>) {
    let mut heard = Vec::new();
    let got = stream(endpoint, body().as_bytes(), true, taken, &AtomicBool::new(false), Duration::from_secs(5), |e| match e {
        Event::Text(t) => heard.push(format!("text:{t}")),
        Event::Thinking(t) => heard.push(format!("thinking:{t}")),
        Event::Progress => {}
    });
    (got, heard)
}

#[test]
fn a_stream_gives_its_text_and_its_tool_calls_as_one_standard_message() {
    let args = r#"{"command":"ls -la"}"#;
    let (first, rest) = args.split_at(9);
    let (e, took, server) = fake(vec![sse(&[
        json!({"choices":[{"index":0,"delta":{"reasoning_content":"look first","content":"Listing "}}]}),
        json!({"choices":[{"index":0,"delta":{"content":"files."}}]}),
        json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"c1","type":"function","function":{"name":"shell","arguments":first}}]}}]}),
        json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":rest}}]}}]}),
        json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":1,"id":"c2","type":"function","function":{"name":"read","arguments":"{not json"}}]}}]}),
        json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}),
        json!({"choices":[],"usage":{"prompt_tokens":420,"completion_tokens":45,"prompt_tokens_details":{"cached_tokens":400}}}),
    ])]);
    let (got, heard) = ask(&e, &none);
    server.join().unwrap();
    let sent = took.recv().unwrap();
    assert_eq!(sent["stream_options"], json!({"include_usage": true}));
    let answer = got.unwrap();
    assert_eq!(heard, ["thinking:look first", "text:Listing ", "text:files."]);
    assert_eq!(answer.text, "Listing files.");
    assert_eq!(
        answer.calls,
        [Call { id: "c1".into(), name: "shell".into(), args: args.into() }, Call { id: "c2".into(), name: "read".into(), args: "{not json".into() }]
    );
    assert_eq!(answer.usage, Some(Usage { input: 420, output: 45, cached: 400 }));
    // the standard fields only: the reasoning is not sent back
    let message: Value = serde_json::from_str(answer.message.get()).unwrap();
    assert_eq!(
        message,
        json!({"role": "assistant", "content": "Listing files.", "tool_calls": [
            {"id": "c1", "type": "function", "function": {"name": "shell", "arguments": args}},
            {"id": "c2", "type": "function", "function": {"name": "read", "arguments": "{not json"}},
        ]})
    );
}

#[test]
fn a_call_id_the_session_has_or_the_answer_repeats_is_made_new() {
    let call = |id: &str| json!({"index":0,"id":id,"type":"function","function":{"name":"shell","arguments":""}});
    let (e, _took, server) = fake(vec![sse(&[
        json!({"choices":[{"index":0,"delta":{"tool_calls":[call("call_1")]}}]}),
        json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":1,"id":"call_1","type":"function","function":{"name":"read"}}]}}]}),
        json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":2,"type":"function","function":{"name":"post"}}]},"finish_reason":"tool_calls"}]}),
    ])]);
    let (got, _) = ask(&e, &|id| id == "call_1" || id == "call_3");
    server.join().unwrap();
    let answer = got.unwrap();
    let ids: Vec<(&str, &str)> = answer.calls.iter().map(|c| (c.id.as_str(), c.args.as_str())).collect();
    assert_eq!(ids, [("call_1_2", "{}"), ("call_1_3", "{}"), ("call_3_2", "{}")]);
    assert_eq!(answer.usage, None);
    let message: Value = serde_json::from_str(answer.message.get()).unwrap();
    assert_eq!(message["content"], Value::Null);
}

#[test]
fn an_endpoint_that_refuses_stream_options_is_asked_again_without_them() {
    let (e, took, server) = fake(vec![
        json_reply(400, r#"{"error":{"message":"Unrecognized request argument supplied: stream_options","param":"stream_options"}}"#),
        sse(&[json!({"choices":[{"index":0,"delta":{"content":"ok"},"finish_reason":"stop"}]})]),
    ]);
    let (got, _) = ask(&e, &none);
    server.join().unwrap();
    assert_eq!(got.unwrap().text, "ok");
    assert!(took.recv().unwrap().get("stream_options").is_some());
    let again = took.recv().unwrap();
    assert!(again.get("stream_options").is_none());
    assert_eq!(again["stream"], true);
}

#[test]
fn a_refusal_says_whether_tools_the_window_or_a_retry_is_the_cause() {
    let cases: Vec<(Reply, Failure)> = vec![
        (json_reply(400, r#"{"error":{"message":"tools are not supported for this model"}}"#), Failure::Tools("tools are not supported for this model".into())),
        (json_reply(400, r#"{"error":{"message":"bad","param":"tools"}}"#), Failure::Tools("bad".into())),
        (
            json_reply(404, r#"{"error":{"message":"No endpoints found that support tool use."}}"#),
            Failure::Tools("No endpoints found that support tool use.".into()),
        ),
        // a call's id or arguments refused is no refusal of the tools
        (
            json_reply(400, r#"{"error":{"message":"tool_call_id call_9 has no tool message"}}"#),
            Failure::Other("e: HTTP 400: tool_call_id call_9 has no tool message".into()),
        ),
        (json_reply(400, r#"{"error":{"message":"This model's maximum context length is 8192 tokens"}}"#), Failure::Full),
        (json_reply(429, r#"{"error":{"message":"rate limited"}}"#), Failure::Again("e: HTTP 429: rate limited".into())),
        (json_reply(503, "upstream busy"), Failure::Again("e: HTTP 503: upstream busy".into())),
        (json_reply(401, &format!(r#"{{"error":{{"message":"invalid key {KEY}"}}}}"#)), Failure::Other("e: HTTP 401: invalid key ••••".into())),
        // in the stream
        (sse(&[json!({"error":{"message":"context_length_exceeded"}})]), Failure::Full),
        (sse(&[json!({"error":{"message":"function calling is not enabled"}})]), Failure::Tools("function calling is not enabled".into())),
        (sse(&[json!({"error":{"message":format!("oops {KEY}")}})]), Failure::Other("e: the endpoint failed during the answer: oops ••••".into())),
        (
            Reply(200, "text/event-stream", "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"cut\"}}]}\n\n".into()),
            Failure::Again("e: the stream ended before the answer did.".into()),
        ),
        (
            sse(&[json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]})]),
            Failure::Other("e: the model said it called a tool but sent no call.".into()),
        ),
    ];
    let (replies, wants): (Vec<_>, Vec<_>) = cases.into_iter().unzip();
    let (e, _took, server) = fake(replies);
    for want in wants {
        assert_eq!(ask(&e, &none).0.err(), Some(want));
    }
    server.join().unwrap();
}

#[test]
fn an_answer_that_is_no_stream_is_read_whole() {
    let (e, _took, server) = fake(vec![json_reply(
        200,
        r#"{"choices":[{"index":0,"message":{"role":"assistant","content":"plain","tool_calls":[{"id":"c1","type":"function","function":{"name":"read","arguments":"{}"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":10,"completion_tokens":2}}"#,
    )]);
    let (got, heard) = ask(&e, &none);
    server.join().unwrap();
    let answer = got.unwrap();
    assert_eq!(heard, ["text:plain"]);
    assert_eq!(answer.calls[0].name, "read");
    assert_eq!(answer.usage, Some(Usage { input: 10, output: 2, cached: 0 }));
}

#[test]
fn stop_ends_the_request_before_it_and_while_it_streams() {
    let e = endpoint_at("http://127.0.0.1:9/v1");
    let stopped = AtomicBool::new(true);
    assert_eq!(stream(&e, body().as_bytes(), true, &none, &stopped, Duration::from_secs(5), |_| {}).err(), Some(Failure::Stopped));

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let e = endpoint_at(&format!("http://{}/v1", listener.local_addr().unwrap()));
    let (started_tx, started_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut head = [0; 256];
        let _ = socket.read(&mut head);
        let first = json!({"choices":[{"index":0,"delta":{"content":"working"}}]});
        write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {first}\n\n").unwrap();
        socket.flush().unwrap();
        let _ = done_rx.recv_timeout(Duration::from_secs(5));
    });
    let stop = Arc::new(AtomicBool::new(false));
    let worker = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            stream(&e, body().as_bytes(), true, &none, &stop, Duration::from_secs(30), |ev| {
                if let Event::Text(_) = ev {
                    let _ = started_tx.send(());
                }
            })
            .err()
        })
    };
    started_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    let at = std::time::Instant::now();
    stop.store(true, Ordering::Relaxed);
    assert_eq!(worker.join().unwrap(), Some(Failure::Stopped));
    assert!(at.elapsed() < Duration::from_secs(1));
    let _ = done_tx.send(());
    server.join().unwrap();
}
