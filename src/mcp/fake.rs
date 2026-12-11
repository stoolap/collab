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

//! A fake MCP server on loopback for tests, answering as the recorded
//! exchanges (task 1376) or as a test says.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;

use super::Tool;

/// The recorded `2025-11-25` exchanges (task 1376), from the spec.
pub(crate) fn fixture() -> Value {
    serde_json::from_str(include_str!("../../tests/fixtures/mcp-streamable-http-2025-11-25.json")).unwrap()
}

/// A request the fake server got.
#[derive(Debug, Clone)]
pub(crate) struct Seen {
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Seen {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    pub(crate) fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

pub(crate) type Log = Arc<Mutex<Vec<Seen>>>;

/// An answer's end that has the server send a byte each 20 ms for ever.
pub(crate) const DRIP: &[u8] = b"\0drip";

/// A loopback server that answers each request with `answer`'s bytes,
/// or holds it open with none when `answer` gives `None`.
pub(crate) fn serve(answer: impl Fn(&Seen) -> Option<Vec<u8>> + Send + Sync + 'static) -> (String, Log) {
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
pub(crate) fn http_answer(response: &Value) -> Vec<u8> {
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
pub(crate) fn recorded(call: &'static str) -> impl Fn(&Seen) -> Option<Vec<u8>> + Send + Sync + 'static {
    let f = fixture();
    move |req| {
        let name = match req.json()["method"].as_str() {
            Some("initialize") => "initialize",
            Some("notifications/initialized") => "initialized",
            Some("tools/list") => "list",
            Some("tools/call") => call,
            _ => return Some(b"HTTP/1.1 400 X\r\nContent-Length: 0\r\n\r\n".to_vec()),
        };
        let mut response = f["exchanges"][name]["response"].clone();
        // the list before a call has another id than discovery's
        if name == "list" {
            response["body"]["id"] = req.json()["id"].clone();
        }
        Some(http_answer(&response))
    }
}

/// The recorded server's one tool, as `discover` gives it.
pub(crate) fn echo() -> Tool {
    serde_json::from_value(fixture()["exchanges"]["list"]["response"]["body"]["result"]["tools"][0].clone()).unwrap()
}
