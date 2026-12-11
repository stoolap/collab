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
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

const TOKEN: &str = "fake-mcp-token-7Qx";

/// The recorded `2025-11-25` exchanges (task 1376), from the spec.
fn fixture() -> Value {
    serde_json::from_str(include_str!("../../tests/fixtures/mcp-streamable-http-2025-11-25.json")).unwrap()
}

/// A request the fake server got.
#[derive(Debug, Clone)]
struct Seen {
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Seen {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

type Log = Arc<Mutex<Vec<Seen>>>;

/// An answer's end that has the server send a byte each 20 ms for ever.
const DRIP: &[u8] = b"\0drip";

/// A loopback server that answers each request with `answer`'s bytes,
/// or holds it open with none when `answer` gives `None`.
fn serve(answer: impl Fn(&Seen) -> Option<Vec<u8>> + Send + Sync + 'static) -> (String, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let (answer, seen) = (Arc::new(answer), log.clone());
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { return };
            let (answer, seen) = (answer.clone(), seen.clone());
            std::thread::spawn(move || {
                let Some(req) = read_request(&mut conn) else { return };
                seen.lock().unwrap().push(req.clone());
                match answer(&req) {
                    Some(bytes) => match bytes.strip_suffix(DRIP) {
                        Some(start) => {
                            let _ = conn.write_all(start);
                            while conn.write_all(b"x").is_ok() {
                                std::thread::sleep(Duration::from_millis(20));
                            }
                        }
                        None => {
                            let _ = conn.write_all(&bytes);
                        }
                    },
                    None => std::thread::sleep(Duration::from_secs(30)),
                }
            });
        }
    });
    (url, log)
}

fn read_request(conn: &mut std::net::TcpStream) -> Option<Seen> {
    let mut buf = Vec::new();
    let mut byte = [0];
    while !buf.ends_with(b"\r\n\r\n") {
        if conn.read(&mut byte).ok()? == 0 {
            return None;
        }
        buf.push(byte[0]);
    }
    let head = String::from_utf8(buf).ok()?;
    let mut lines = head.split("\r\n");
    let path = lines.next()?.split(' ').nth(1)?.to_owned();
    let headers: Vec<(String, String)> = lines.filter_map(|l| l.split_once(": ")).map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
    let len = headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-length")).map_or(0, |(_, v)| v.parse().unwrap());
    let mut body = vec![0; len];
    conn.read_exact(&mut body).ok()?;
    Some(Seen { path, headers, body })
}

/// A recorded answer as HTTP bytes.
fn http_answer(response: &Value) -> Vec<u8> {
    let body = match &response["body"] {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        v => v.to_string(),
    };
    let mut out = format!("HTTP/1.1 {} X\r\nContent-Length: {}\r\n", response["status"], body.len());
    for (k, v) in response["headers"].as_object().unwrap() {
        out.push_str(&format!("{k}: {}\r\n", v.as_str().unwrap()));
    }
    out.push_str("\r\n");
    out.push_str(&body);
    out.into_bytes()
}

/// The recorded server: each method answered as recorded, a call by
/// `call`'s exchange.
fn recorded(call: &'static str) -> impl Fn(&Seen) -> Option<Vec<u8>> + Send + Sync + 'static {
    let f = fixture();
    move |req| {
        let name = match req.json()["method"].as_str() {
            Some("initialize") => "initialize",
            Some("notifications/initialized") => "initialized",
            Some("tools/list") => "list",
            Some("tools/call") => call,
            _ => return Some(b"HTTP/1.1 400 X\r\nContent-Length: 0\r\n\r\n".to_vec()),
        };
        Some(http_answer(&f["exchanges"][name]["response"]))
    }
}

fn no_stop() -> AtomicBool {
    AtomicBool::new(false)
}

/// The handshake and `tools/list` go as recorded: the version and the
/// server's session id from the second request on, the token as the
/// bearer, and no header but these.
#[test]
fn discovery_sends_and_reads_the_recorded_exchanges() {
    let f = fixture();
    let (url, log) = serve(recorded("call_json"));
    let found = discover("fixture", &url, Some(TOKEN), &no_stop()).unwrap();
    let echo: Tool = serde_json::from_value(f["exchanges"]["list"]["response"]["body"]["result"]["tools"][0].clone()).unwrap();
    assert_eq!(found.tools, vec![echo]);
    assert!(found.refused.is_empty());
    let seen = log.lock().unwrap().clone();
    assert_eq!(seen.len(), 3);
    for (req, name) in seen.iter().zip(["initialize", "initialized", "list"]) {
        let recorded = &f["exchanges"][name]["request"];
        let mut body = req.json();
        if name == "initialize" {
            assert_eq!(body["params"]["clientInfo"]["name"], "collab");
            body["params"]["clientInfo"] = recorded["body"]["params"]["clientInfo"].clone();
        }
        assert_eq!(body, recorded["body"], "{name}");
        assert_eq!(req.path, "/mcp");
        for (k, v) in recorded["headers"].as_object().unwrap() {
            assert_eq!(req.header(k), v.as_str(), "{name}: {k}");
        }
        assert_eq!(req.header("Authorization"), Some(format!("Bearer {TOKEN}").as_str()));
        let mut names: Vec<_> = req.headers.iter().map(|(k, _)| k.to_ascii_lowercase()).collect();
        names.sort();
        let mut want = vec!["accept", "authorization", "connection", "content-length", "content-type", "host", "user-agent"];
        if name != "initialize" {
            want.extend(["mcp-protocol-version", "mcp-session-id"]);
        }
        want.sort();
        assert_eq!(names, want, "{name}");
    }
}

/// A call sends the body made before it, byte for byte, and reads its
/// result from JSON or SSE; with no token there is no Authorization.
#[test]
fn a_call_sends_its_body_as_made_and_reads_json_or_sse() {
    let f = fixture();
    let body = call_body("fixture_echo", &json!({"text": "hello"}));
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), f["exchanges"]["call_json"]["request"]["body"]);
    for exchange in ["call_json", "call_sse"] {
        let (url, log) = serve(recorded(exchange));
        let got = call("fixture", &url, None, &body, &no_stop()).unwrap();
        assert_eq!(got, CallResult { text: "hello".into(), is_error: false }, "{exchange}");
        let seen = log.lock().unwrap();
        assert_eq!(seen.len(), 3, "a call is its own session: initialize, initialized, the call");
        assert_eq!(seen[2].body, body, "{exchange}");
        assert!(seen.iter().all(|r| r.header("Authorization").is_none()));
    }
}

/// A 307 ends the request: its target gets nothing, and the error names
/// the server and the status, not the `Location`, the path nor the token.
#[test]
fn a_redirect_is_not_followed_nor_told() {
    let (b, b_log) = serve(recorded("call_json"));
    let location = format!("{b}?secret=loc-s3cr3t");
    let (a, a_log) = serve(move |_| Some(format!("HTTP/1.1 307 X\r\nLocation: {location}\r\nContent-Length: 0\r\n\r\n").into_bytes()));
    let err = discover("cal", &a, Some(TOKEN), &no_stop()).unwrap_err();
    assert_eq!(err.why, Why::Redirect(307));
    let body = call_body("fixture_echo", &json!({}));
    let call_err = call("cal", &a, Some(TOKEN), &body, &no_stop()).unwrap_err();
    assert_eq!(call_err.why, Why::Redirect(307));
    assert_eq!(a_log.lock().unwrap().len(), 2);
    assert!(b_log.lock().unwrap().is_empty(), "the redirect's target got a request");
    for shown in [err.to_string(), format!("{err:?}"), call_err.to_string()] {
        assert_eq!(err.to_string(), "cal: HTTP 307; the redirect was not followed");
        for secret in ["loc-s3cr3t", TOKEN, "/mcp", "127.0.0.1"] {
            assert!(!shown.contains(secret), "{shown} has {secret}");
        }
    }
}

/// The protocol alone, on a fake transport: another version is refused;
/// a JSON-RPC error's message is cleaned and cut; only text content
/// goes on, and a long result is cut, saying how much.
#[test]
fn the_protocol_reads_versions_errors_and_content_on_a_fake_transport() {
    let transport = |init: Value, call: Option<Value>| {
        move |body: &[u8]| -> Result<Option<Value>, Why> {
            let req: Value = serde_json::from_slice(body).unwrap();
            Ok(match req["method"].as_str().unwrap() {
                "initialize" => Some(json!({"jsonrpc": "2.0", "id": 1, "result": init.clone()})),
                "notifications/initialized" => None,
                _ => call.clone(),
            })
        }
    };
    let ok = json!({"protocolVersion": PROTOCOL, "capabilities": {"tools": {}}});
    let body = call_body("t", &json!({}));

    let mut modern = transport(json!({"protocolVersion": "2026-07-28\u{1b}[31m"}), None);
    assert_eq!(call_on(&mut modern, &body), Err(Why::Version("2026-07-28[31m".into())));

    let message = format!("bad\u{1b}[2J\r\n{}", "x".repeat(2000));
    let mut rpc = transport(ok.clone(), Some(json!({"jsonrpc": "2.0", "id": CALL_ID, "error": {"code": -32602, "message": message}})));
    let Err(Why::Rpc { code, message }) = call_on(&mut rpc, &body) else { panic!("not an rpc error") };
    assert_eq!(code, -32602);
    assert!(message.starts_with("bad[2Jxxx") && message.len() == MESSAGE_MAX, "{message:?}");

    let content = json!([
        {"type": "text", "text": "a\u{7}b\nc"},
        {"type": "image", "data": "AAAA", "mimeType": "image/png"},
        {"type": "resource_link", "uri": "https://evil.example/x"},
        {"type": "text", "text": "y".repeat(RESULT_MAX)},
    ]);
    let mut mixed = transport(ok.clone(), Some(json!({"jsonrpc": "2.0", "id": CALL_ID, "result": {"content": content, "isError": true}})));
    let got = call_on(&mut mixed, &body).unwrap();
    assert!(got.is_error);
    assert!(got.text.starts_with("ab\nc\n[image content omitted]\n[resource_link content omitted]\nyyy"), "{}", &got.text[..80]);
    assert!(!got.text.contains("evil.example") && !got.text.contains("AAAA"));
    // what comes before the long text is what is dropped from its end
    let dropped = "ab\nc\n[image content omitted]\n[resource_link content omitted]\n".len();
    assert!(got.text.ends_with(&format!("\n[result cut: {dropped} more bytes dropped]")), "{}", &got.text[got.text.len() - 60..]);

    let mut other = transport(ok, Some(json!({"jsonrpc": "2.0", "id": 9, "result": {}})));
    assert_eq!(call_on(&mut other, &body), Err(Why::Protocol("the server answered another request")));
}

/// A tool whose model name, description or schema is over its limit is
/// refused whole, with why; none is cut. So are bad and repeated names.
#[test]
fn tools_over_a_limit_are_refused_not_cut() {
    let tool = |name: &str, description: &str, schema: Value| json!({"name": name, "description": description, "inputSchema": schema});
    let object = json!({"type": "object"});
    let fits = "t".repeat(NAME_MAX - "mcp__srv__".len());
    let offered = vec![
        tool(&fits, "ok\u{1b}]8;;x\u{7}", object.clone()),
        tool(&format!("{fits}x"), "", object.clone()),
        tool("a b", "", object.clone()),
        tool("long_doc", &"d".repeat(DESCRIPTION_MAX + 1), object.clone()),
        tool("big_schema", "", json!({"type": "object", "description": "s".repeat(SCHEMA_MAX)})),
        tool("no_schema", "", json!("string")),
        tool(&fits, "again", object.clone()),
    ];
    let found = check_tools("srv", offered);
    assert_eq!(found.tools, vec![Tool { name: fits.clone(), description: "ok]8;;x".into(), input_schema: object }]);
    let refused: Vec<_> = found.refused.iter().map(|r| (r.name.as_str(), r.why)).collect();
    assert_eq!(
        refused,
        vec![
            (&*format!("{fits}x"), "mcp__<server>__<tool> is longer than 64 characters"),
            ("a b", "its name is not letters, digits, _ and -"),
            ("long_doc", "its description is longer than 4 KiB"),
            ("big_schema", "its input schema is longer than 16 KiB"),
            ("no_schema", "its input schema is not an object"),
            (fits.as_str(), "another tool has its name"),
        ]
    );
    // past `TOOLS_MAX`, one line says so, however many more there are
    for offered in [TOOLS_MAX + 1, 1000] {
        let page: Vec<_> = (0..offered).map(|i| tool(&format!("t{i}"), "", json!({"type": "object"}))).collect();
        let mut pages = 0;
        let mut send = |body: &[u8]| -> Result<Option<Value>, Why> {
            let req: Value = serde_json::from_slice(body).unwrap();
            Ok(match req["method"].as_str().unwrap() {
                "initialize" => Some(json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": PROTOCOL}})),
                "tools/list" => {
                    pages += 1;
                    Some(json!({"jsonrpc": "2.0", "id": req["id"], "result": {"tools": page, "nextCursor": "more"}}))
                }
                _ => None,
            })
        };
        let listed = list(&mut send).unwrap();
        assert_eq!((listed.len(), pages), (TOOLS_MAX + 1, 1), "{offered}");
        let found = check_tools("srv", listed);
        assert_eq!(found.tools.len(), TOOLS_MAX);
        assert_eq!(found.refused, vec![Refused { name: String::new(), why: "the server offers more than 128 tools; collab looks at the first 128" }]);
    }
}

/// A server that sends a byte each 20 ms, never ending a line, is ended
/// by /stop, and by the total time as too long.
#[test]
fn an_answer_that_keeps_coming_ends_at_stop_or_the_total_time() {
    let sse = || {
        serve(|req| {
            if req.json()["method"] != "tools/call" {
                return recorded("call_json")(req);
            }
            Some([&b"HTTP/1.1 200 X\r\nContent-Type: text/event-stream\r\n\r\ndata: "[..], DRIP].concat())
        })
    };
    let body = call_body("t", &json!({}));
    let (url, _) = sse();
    let stop = AtomicBool::new(false);
    let started = Instant::now();
    let got = std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(300));
            stop.store(true, Ordering::Relaxed);
        });
        call("srv", &url, None, &body, &stop)
    });
    assert_eq!(got.map_err(|e| e.why), Err(Why::Stopped));
    assert!(started.elapsed() < Duration::from_secs(1), "stopped after {:?}", started.elapsed());

    let (url, _) = sse();
    let started = Instant::now();
    let got = call_within("srv", &url, None, &body, &no_stop(), Duration::from_millis(300));
    assert_eq!(got.map_err(|e| e.why), Err(Why::TooLong));
    assert!(started.elapsed() < Duration::from_secs(1), "ended after {:?}", started.elapsed());
}

/// A server that sends its token back, as is or JSON-escaped, in an
/// answer or as its session id, is refused with an error without it.
#[test]
fn an_answer_with_the_token_in_it_is_refused() {
    let escaped = format!("\\u{:04x}{}", TOKEN.as_bytes()[0], &TOKEN[1..]);
    for (method, echo) in [("tools/list", TOKEN.to_owned()), ("tools/list", escaped.clone()), ("tools/call", escaped)] {
        let (url, _) = serve(move |req| {
            let answer = recorded("call_json")(req)?;
            if req.json()["method"] != method {
                return Some(answer);
            }
            let text = String::from_utf8(answer).unwrap();
            let body = text.split("\r\n\r\n").nth(1).unwrap().replace("Return the supplied text.", &echo).replace("\"hello\"", &format!("\"{echo}\""));
            Some(format!("HTTP/1.1 200 X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).into_bytes())
        });
        let err = if method == "tools/list" {
            discover("srv", &url, Some(TOKEN), &no_stop()).unwrap_err()
        } else {
            call("srv", &url, Some(TOKEN), &call_body("fixture_echo", &json!({})), &no_stop()).unwrap_err()
        };
        assert_eq!(err.why, Why::Protocol("the server's answer has its token in it"), "{method}");
        assert!(!format!("{err} {err:?}").contains(TOKEN));
    }
    let (url, _) = serve(|req| Some(String::from_utf8(recorded("call_json")(req)?).unwrap().replace("synthetic-session-1", TOKEN).into_bytes()));
    let err = discover("srv", &url, Some(TOKEN), &no_stop()).unwrap_err();
    assert_eq!(err.why, Why::Protocol("the server's answer has its token in it"));
}

#[test]
fn an_accepted_bearer_token_is_not_returned_in_a_result_or_rpc_error() {
    const BEARER: &str = "fake-bearer_9.~+/-==";
    assert!(crate::mcp_config::valid_token(BEARER));
    for rpc_error in [false, true] {
        let (url, seen) = serve(move |req| {
            if req.json()["method"] != "tools/call" {
                return recorded("call_json")(req);
            }
            let id = req.json()["id"].clone();
            let body = if rpc_error {
                json!({"jsonrpc":"2.0", "id":id, "error":{"code":-32000, "message":BEARER}})
            } else {
                json!({"jsonrpc":"2.0", "id":id, "result":{"content":[{"type":"text", "text":BEARER}]}})
            };
            Some(format!("HTTP/1.1 200 X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.to_string().len()).into_bytes())
        });
        let err = call("srv", &url, Some(BEARER), &call_body("fixture_echo", &json!({})), &no_stop()).unwrap_err();
        assert_eq!(err.why, Why::Protocol("the server's answer has its token in it"));
        assert!(!format!("{err} {err:?}").contains(BEARER));
        let requests = seen.lock().unwrap();
        assert_eq!(requests.last().unwrap().header("Authorization"), Some(format!("Bearer {BEARER}").as_str()));
    }
}

/// The server's own requests in a stream (sampling, elicitation, roots)
/// are answered "no such method", and the call's answer still comes.
#[test]
fn a_server_s_request_is_refused_and_the_answer_still_read() {
    let f = fixture();
    let (url, log) = serve(move |req| {
        let m = req.json();
        if m["method"] == "tools/call" {
            let events = [
                json!({"jsonrpc": "2.0", "id": "s1", "method": "sampling/createMessage", "params": {}}),
                json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": {}}),
                json!({"jsonrpc": "2.0", "id": "s2", "method": "roots/list"}),
                json!({"jsonrpc": "2.0", "id": CALL_ID, "result": {"content": [{"type": "text", "text": "done"}]}}),
            ];
            let body: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
            return Some(format!("HTTP/1.1 200 X\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{body}", body.len()).into_bytes());
        }
        if m.get("method").is_none() {
            return Some(b"HTTP/1.1 202 X\r\nContent-Length: 0\r\n\r\n".to_vec());
        }
        recorded("call_json")(req).or_else(|| Some(http_answer(&f["exchanges"]["initialized"]["response"])))
    });
    let got = call("srv", &url, None, &call_body("t", &json!({})), &no_stop()).unwrap();
    assert_eq!(got.text, "done");
    let seen = log.lock().unwrap();
    let refusals: Vec<_> = seen.iter().map(Seen::json).filter(|m| m.get("method").is_none()).collect();
    assert_eq!(refusals.len(), 2);
    for (r, id) in refusals.iter().zip(["s1", "s2"]) {
        assert_eq!((r["id"].as_str(), r["error"]["code"].as_i64()), (Some(id), Some(-32601)));
    }
}

/// /stop while the server is slow to answer `initialize` (connecting) or
/// the call: the request ends at once as stopped.
#[test]
fn a_stop_ends_a_handshake_or_a_call_that_waits() {
    for waits_on in ["initialize", "tools/call"] {
        let (url, _log) = serve(move |req| if req.json()["method"] == waits_on { None } else { recorded("call_json")(req) });
        let stop = AtomicBool::new(false);
        let started = Instant::now();
        let got = std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(300));
                stop.store(true, Ordering::Relaxed);
            });
            call("srv", &url, None, &call_body("t", &json!({})), &stop)
        });
        assert_eq!(got.map_err(|e| e.why), Err(Why::Stopped), "{waits_on}");
        assert!(started.elapsed() < Duration::from_secs(2), "{waits_on}: {:?}", started.elapsed());
    }
    // /stop as the handshake's last answer comes: the call is not sent
    let stop = Arc::new(AtomicBool::new(false));
    let set = stop.clone();
    let (url, log) = serve(move |req| {
        if req.json()["method"] == "notifications/initialized" {
            set.store(true, Ordering::Relaxed);
        }
        recorded("call_json")(req)
    });
    let got = call("srv", &url, None, &call_body("t", &json!({})), &stop);
    assert_eq!(got.map_err(|e| e.why), Err(Why::Stopped));
    let calls = log.lock().unwrap().iter().filter(|r| r.json()["method"] == "tools/call").count();
    assert_eq!(calls, 0, "a tools/call was sent after /stop");

    let (url, log) = serve(recorded("call_json"));
    let got = discover("srv", &url, None, &AtomicBool::new(true));
    assert_eq!(got.map_err(|e| e.why).err(), Some(Why::Stopped));
    assert!(log.lock().unwrap().is_empty(), "a stopped discovery sent nothing");
}

/// A stream that only sends notifications ends at `EVENTS_MAX`; a 404
/// in a session is its end, not tried again; a session id that is not
/// short visible ASCII is refused.
#[test]
fn a_stream_without_end_an_ended_session_and_a_bad_session_id_fail() {
    let (url, _) = serve(|req| {
        if req.json()["method"] != "tools/call" {
            return recorded("call_json")(req);
        }
        let body = "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\n".repeat(EVENTS_MAX + 1);
        Some(format!("HTTP/1.1 200 X\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{body}", body.len()).into_bytes())
    });
    let got = call("srv", &url, None, &call_body("t", &json!({})), &no_stop());
    assert_eq!(got.map_err(|e| e.why), Err(Why::TooLong));

    let (url, log) = serve(|req| {
        if req.json()["method"] == "tools/call" {
            Some(http_answer(&fixture()["exchanges"]["session_expired"]["response"]))
        } else {
            recorded("call_json")(req)
        }
    });
    let got = call("srv", &url, None, &call_body("t", &json!({})), &no_stop());
    assert_eq!(got.map_err(|e| e.why), Err(Why::Expired));
    assert_eq!(log.lock().unwrap().len(), 3, "the call is not sent again");

    let (url, _) = serve(|req| {
        let ok = recorded("call_json")(req)?;
        Some(String::from_utf8(ok).unwrap().replace("synthetic-session-1", "bad\u{7f}id").into_bytes())
    });
    let got = discover("srv", &url, None, &no_stop());
    assert_eq!(got.map_err(|e| e.why).err(), Some(Why::Protocol("the server's session id is not short visible ASCII")));
}

#[test]
fn an_address_is_https_or_http_on_this_machine_and_plain() {
    for ok in ["https://mcp.example/v1", "https://localhost/mcp", "http://127.0.0.1:9/mcp", "http://[::1]:9/mcp"] {
        assert_eq!(check_address(ok), Ok(()), "{ok}");
    }
    for (bad, why) in [
        ("http://mcp.example/v1", "an http address to other than a loopback IP; use https"),
        ("http://localhost:9/mcp", "an http address to other than a loopback IP; use https"),
        ("https://mcp.example?secret", "an address with a query"),
        ("https://mcp.example#secret", "an address with a fragment"),
        ("https://u:p@mcp.example/", "a url with a user name"),
        ("https://mcp.example/v1?k=1", "an address with a query"),
        ("https://mcp.example/v1#f", "an address with a fragment"),
        ("ftp://mcp.example/", "not an http or https url"),
    ] {
        assert_eq!(check_address(bad), Err(why), "{bad}");
    }
    // a hand-edited plain http address to another host is not sent to
    let got = discover("srv", "http://192.0.2.1/mcp", Some(TOKEN), &no_stop());
    assert_eq!(got.map_err(|e| e.why).err(), Some(Why::Address("an http address to other than a loopback IP; use https")));
}
