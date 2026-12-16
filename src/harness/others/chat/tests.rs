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
use crate::harness::others::fake::{Reply, Took, json_reply, serve, sse, take};
use std::io::Write;
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::mpsc;

const KEY: &str = "fake-chat-key-0123456789";

/// The fake endpoint, as an Endpoint.
fn fake(replies: Vec<Reply>) -> (Endpoint, mpsc::Receiver<Took>, std::thread::JoinHandle<()>) {
    let (url, took, server) = serve(replies);
    (endpoint_at(&url), took, server)
}

/// The next body the endpoint took.
fn sent(took: &mpsc::Receiver<Took>) -> Value {
    serde_json::from_str(&took.recv().unwrap().body).unwrap()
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
        Event::Status(s) => heard.push(format!("status:{s}")),
        Event::Call { id, name, call, .. } => heard.push(format!("call:{id} {name} {:?} {}", call.path(), call.lines())),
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
    let sent = sent(&took);
    assert_eq!(sent["stream_options"], json!({"include_usage": true}));
    let answer = got.unwrap();
    // each call's card opens once it has its id and name; its arguments
    // show only by their path and lines, none here
    assert_eq!(heard, ["thinking:look first", "text:Listing ", "text:files.", "call:c1 shell None 0", "call:c2 read None 0"]);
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
    let (got, heard) = ask(&e, &|id| id == "call_1" || id == "call_3");
    server.join().unwrap();
    let answer = got.unwrap();
    let ids: Vec<(&str, &str)> = answer.calls.iter().map(|c| (c.id.as_str(), c.args.as_str())).collect();
    assert_eq!(ids, [("call_1_2", "{}"), ("call_1_3", "{}"), ("call_3_2", "{}")]);
    // no card opens by an id the finished call does not keep
    assert!(heard.is_empty(), "{heard:?}");
    assert_eq!(answer.usage, None);
    let message: Value = serde_json::from_str(answer.message.get()).unwrap();
    assert_eq!(message["content"], Value::Null);
}

#[test]
fn an_added_file_previews_its_source_only_if_its_id_arrives_first() {
    for late in [false, true] {
        let first = r#"{"patch":"*** Begin Patch\n*** Add File: f.txt\n+hello "#;
        let second = r#"world\n*** End Patch"}"#;
        let call = |function: Value, id: Option<&str>| json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":id,"function":function}]}}]});
        let (e, _, server) = fake(vec![sse(&[
            call(json!({"name":"apply_patch","arguments":first}), (!late).then_some("c1")),
            call(json!({"arguments":second}), late.then_some("c1")),
        ])]);
        let mut source = String::new();
        let answer = stream(&e, body().as_bytes(), true, &none, &AtomicBool::new(false), Duration::from_secs(5), |e| {
            if let Event::Call { id, name, call, first } = e {
                let crate::runtime::agents::AgentEvent::Preview(crate::runtime::agents::Preview::Call { text, .. }) = call.preview(id, name.into(), first)
                else {
                    unreachable!()
                };
                source.push_str(&text.text);
            }
        })
        .unwrap();
        server.join().unwrap();
        assert_eq!(answer.calls[0].args, format!("{first}{second}"));
        assert_eq!(source, if late { "" } else { "hello world\n" });
    }
}

#[test]
fn an_updated_file_previews_its_signed_lines() {
    let first = r#"{"patch":"*** Begin Patch\n*** Update File: f.txt\n@@\n-old\n+ne"#;
    let second = r#"w\n*** End Patch"}"#;
    let call = |function: Value| json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":function}]}}]});
    let (e, _, server) = fake(vec![sse(&[call(json!({"name":"apply_patch","arguments":first})), call(json!({"arguments":second}))])]);
    let mut source = String::new();
    stream(&e, body().as_bytes(), true, &none, &AtomicBool::new(false), Duration::from_secs(5), |e| {
        if let Event::Call { id, name, call, first } = e {
            let shown = crate::harness::native::run::shown_name(name, call);
            let crate::runtime::agents::AgentEvent::Preview(crate::runtime::agents::Preview::Call { tool, text, .. }) = call.preview(id, shown, first) else {
                unreachable!()
            };
            assert!(first || tool == "Edit", "{tool}");
            source.push_str(&text.text);
        }
    })
    .unwrap();
    server.join().unwrap();
    assert_eq!(source, "-old\n+new\n");
}

#[test]
fn a_card_opens_only_by_the_id_its_finished_call_keeps() {
    let call = |n: usize, id: &str, name: &str| json!({"index":n,"id":id,"type":"function","function":{"name":name,"arguments":"{}"}});
    let (e, _took, server) = fake(vec![sse(&[
        // a call id an earlier turn used, one this answer repeats, a new one
        json!({"choices":[{"index":0,"delta":{"tool_calls":[call(0, "old", "read")]}}]}),
        json!({"choices":[{"index":0,"delta":{"tool_calls":[call(1, "c1", "read")]}}]}),
        json!({"choices":[{"index":0,"delta":{"tool_calls":[call(2, "c1", "read")]}}]}),
        json!({"choices":[{"index":0,"delta":{"tool_calls":[call(3, "c2", "read")]}}]}),
        json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}),
    ])]);
    let (got, heard) = ask(&e, &|id| id == "old");
    server.join().unwrap();
    let ids: Vec<String> = got.unwrap().calls.into_iter().map(|c| c.id).collect();
    assert_eq!(ids, ["old_2", "c1", "c1_2", "c2"]);
    assert_eq!(heard, ["call:c1 read None 0", "call:c2 read None 0"]);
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
    assert!(sent(&took).get("stream_options").is_some());
    let again = sent(&took);
    assert!(again.get("stream_options").is_none());
    assert_eq!(again["stream"], true);
}

#[test]
fn a_refusal_says_whether_tools_the_window_or_a_retry_is_the_cause() {
    let cases: Vec<(Reply, Failure)> = vec![
        (json_reply(400, r#"{"error":{"message":"tools are not supported for this model"}}"#), Failure::Tools("tools are not supported for this model".into())),
        (
            json_reply(422, r#"{"error":{"message":"Unrecognized request argument supplied: tools","param":"tools"}}"#),
            Failure::Tools("Unrecognized request argument supplied: tools".into()),
        ),
        (json_reply(400, r#"{"detail":"Tool use is not enabled"}"#), Failure::Tools("Tool use is not enabled".into())),
        // only a 400 or a 422 says the model takes no tools: a 404 or a 501
        // is the endpoint's, and nothing is saved of it
        (
            json_reply(404, r#"{"error":{"message":"No endpoints found that support tool use."}}"#),
            Failure::Other("e: HTTP 404: No endpoints found that support tool use.".into()),
        ),
        (json_reply(501, r#"{"error":{"message":"tools are not supported"}}"#), Failure::Other("e: HTTP 501: tools are not supported".into())),
        // a tool's schema, a call's id or its arguments refused is no
        // refusal of the tools
        (json_reply(400, r#"{"error":{"message":"bad","param":"tools"}}"#), Failure::Other("e: HTTP 400: bad".into())),
        (
            json_reply(400, r#"{"error":{"message":"Invalid schema: unknown field `strict` is not supported","param":"tools[0].function.parameters"}}"#),
            Failure::Other("e: HTTP 400: Invalid schema: unknown field `strict` is not supported".into()),
        ),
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
        // a refusal of the tools in a 200's stream is no 400 or 422: the
        // endpoint's failure, and nothing is saved of it
        (
            sse(&[json!({"error":{"message":"function calling is not enabled"}})]),
            Failure::Other("e: the endpoint failed during the answer: function calling is not enabled".into()),
        ),
        (
            sse(&[json!({"error":{"code":501,"message":"tools are not supported"}})]),
            Failure::Other("e: the endpoint failed during the answer: tools are not supported".into()),
        ),
        (sse(&[json!({"error":{"message":format!("oops {KEY}")}})]), Failure::Other("e: the endpoint failed during the answer: oops ••••".into())),
        (
            Reply(200, "text/event-stream", "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"cut\"}}]}\n\n".into()),
            Failure::Again("e: the stream ended before the answer did.".into()),
        ),
        (
            sse(&[json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]})]),
            Failure::Other("e: the model said it called a tool but sent no call.".into()),
        ),
        // no text and no call: [DONE] alone, an empty message, or only
        // reasoning and usage
        (Reply(200, "text/event-stream", "data: [DONE]\n\n".into()), Failure::Again("e: the model sent an empty answer.".into())),
        (
            json_reply(200, r#"{"choices":[{"index":0,"message":{"role":"assistant","content":null},"finish_reason":"stop"}]}"#),
            Failure::Again("e: the model sent an empty answer.".into()),
        ),
        (
            sse(&[
                json!({"choices":[{"index":0,"delta":{"reasoning_content":"hmm","content":" "},"finish_reason":"stop"}]}),
                json!({"choices":[],"usage":{"prompt_tokens":5,"completion_tokens":1}}),
            ]),
            Failure::Again("e: the model sent an empty answer.".into()),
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

    // its calls in their order, each whole: the same id twice, or none,
    // is two calls, not one
    let two = |a: &str, b: &str| {
        json!({"choices":[{"index":0,"message":{"role":"assistant","content":null,"tool_calls":[
            {"id":a,"type":"function","function":{"name":"read","arguments":"{\"before\":1}"}},
            {"id":b,"type":"function","function":{"name":"query","arguments":"{\"sql\":\"x\"}"}},
        ]},"finish_reason":"tool_calls"}]})
        .to_string()
    };
    let (e, _took, server) = fake(vec![json_reply(200, &two("same", "same")), json_reply(200, &two("", ""))]);
    for want in [["same", "same_2"], ["call_1", "call_2"]] {
        let answer = ask(&e, &none).0.unwrap();
        let calls: Vec<(&str, &str, &str)> = answer.calls.iter().map(|c| (c.id.as_str(), c.name.as_str(), c.args.as_str())).collect();
        assert_eq!(calls, [(want[0], "read", r#"{"before":1}"#), (want[1], "query", r#"{"sql":"x"}"#)]);
    }
    server.join().unwrap();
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
        take(&socket);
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
