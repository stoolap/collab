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

//! A loopback endpoint for the tests: it answers each request in turn as
//! it is told, and gives back what each request held.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;

use serde_json::Value;

/// What the endpoint answers: a status, a content type and a body.
pub struct Reply(pub u16, pub &'static str, pub String);

/// A request the endpoint took: its request line, its headers and its body.
pub struct Took {
    pub line: String,
    pub headers: Vec<String>,
    pub body: String,
}

/// A stream of `events`, then `[DONE]`.
pub fn sse(events: &[Value]) -> Reply {
    let mut body = String::new();
    for e in events {
        body.push_str(&format!("data: {e}\n\n"));
    }
    body.push_str("data: [DONE]\n\n");
    Reply(200, "text/event-stream", body)
}

pub fn json_reply(status: u16, body: &str) -> Reply {
    Reply(status, "application/json", body.to_owned())
}

/// Reads one request from `socket` whole. A socket closed with bytes of
/// the request unread is reset on macOS and Windows, and the client reads
/// the reset in place of the answer.
pub fn take(socket: &TcpStream) -> Took {
    let mut reader = BufReader::new(socket);
    let mut lines = Vec::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let line = line.trim_end().to_owned();
        if line.is_empty() {
            break;
        }
        lines.push(line);
    }
    let length = lines.iter().find_map(|h| h.to_ascii_lowercase().strip_prefix("content-length: ").map(|n| n.parse::<usize>().unwrap())).unwrap_or(0);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let line = lines.remove(0);
    Took { line, headers: lines, body: String::from_utf8(body).unwrap() }
}

/// The endpoint's base URL, what it took, and its thread, which ends
/// after the last reply.
pub fn serve(replies: Vec<Reply>) -> (String, mpsc::Receiver<Took>, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let (tx, rx) = mpsc::channel();
    let server = std::thread::spawn(move || {
        for Reply(status, kind, body) in replies {
            let (mut socket, _) = listener.accept().unwrap();
            let _ = tx.send(take(&socket));
            write!(socket, "HTTP/1.1 {status} Test\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        }
    });
    (url, rx, server)
}
