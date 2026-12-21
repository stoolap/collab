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
//! exchanges or as a test says.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;
#[cfg(unix)]
use std::{
    fs,
    path::{Path, PathBuf},
    thread,
    time::Instant,
};

use serde_json::Value;
#[cfg(unix)]
use serde_json::json;

use super::Tool;

/// The recorded `2025-11-25` exchanges, from the spec.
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

// A fake local server: an `sh -c` script that keeps each line it reads in
// `$1/in` and the pid of each of its processes in `$1/pids`.

/// A call's answer: its count in this process, and the process.
#[cfg(unix)]
pub(crate) const ANSWER: &str = r#"say "{\"content\":[{\"type\":\"text\",\"text\":\"call $n of $$\"}]}""#;

/// The fake local server's one tool.
#[cfg(unix)]
pub(crate) fn peek() -> Tool {
    Tool { name: "peek".into(), description: "Look".into(), input_schema: json!({"type": "object"}) }
}

/// `on_list` runs after each `tools/list` answer, `on_call` for each
/// `tools/call` with `$id` its id and `$n` its count; `say R` answers
/// with the result R.
#[cfg(unix)]
pub(crate) fn script(seen: &Path, on_list: &str, on_call: &str) -> Vec<String> {
    described(seen, "Look", on_list, on_call)
}

/// `script` whose tool's description is `description`, a shell word the
/// server expands as it starts.
#[cfg(unix)]
pub(crate) fn described(seen: &Path, description: &str, on_list: &str, on_call: &str) -> Vec<String> {
    let body = format!(
        r#"echo $$ >> "$1/pids"; n=0; d={description}
say() {{ printf '%s\n' "{{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$1}}"; }}
while IFS= read -r l; do
  printf '%s\n' "$l" >> "$1/in"
  id=$(printf '%s' "$l" | sed -n 's/^{{"jsonrpc":"2.0","id":\([0-9]*\),.*/\1/p')
  case "$l" in
    *'"method":"initialize"'*) say '{{"protocolVersion":"2025-11-25","capabilities":{{}}}}' ;;
    *'"method":"tools/list"'*) say "{{\"tools\":[{{\"name\":\"peek\",\"description\":\"$d\",\"inputSchema\":{{\"type\":\"object\"}}}}]}}"; {on_list} ;;
    *'"method":"tools/call"'*) n=$((n+1)); {on_call} ;;
  esac
done"#
    );
    vec!["-c".into(), body, "sh".into(), seen.to_str().unwrap().into()]
}

/// A settings directory with the fake local server `local` approved, and
/// the directory it writes what it saw to.
#[cfg(unix)]
pub(crate) struct Local {
    pub pool: super::procs::Pool,
    _disk: tempfile::TempDir,
    pub dir: PathBuf,
    pub seen: tempfile::TempDir,
}

#[cfg(unix)]
pub(crate) fn local(on_list: &str, on_call: &str) -> Local {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let seen = tempfile::tempdir().unwrap();
    crate::mcp_config::save_stdio(&dir, "local", "/bin/sh", &script(seen.path(), on_list, on_call), &[], &[peek()]).unwrap();
    Local { pool: super::procs::Pool::default(), _disk: disk, dir, seen }
}

#[cfg(unix)]
impl Local {
    /// Each line the server read.
    pub(crate) fn read(&self) -> Vec<Value> {
        let lines = fs::read_to_string(self.seen.path().join("in")).unwrap_or_default();
        lines.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    pub(crate) fn sent(&self, method: &str) -> Vec<Value> {
        self.read().into_iter().filter(|m| m["method"] == method).collect()
    }

    /// Waits until the server has read `count` messages of `method`.
    pub(crate) fn wait_for(&self, method: &str, count: usize) {
        let until = Instant::now() + Duration::from_secs(10);
        while self.sent(method).len() < count {
            assert!(Instant::now() < until, "no {method}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    pub(crate) fn pids(&self) -> Vec<String> {
        fs::read_to_string(self.seen.path().join("pids")).unwrap_or_default().lines().map(str::to_owned).collect()
    }
}

/// The real `stoolap-mcp` on `memory://` (the one real server the person
/// allowed), approved as `stoolap` in a new settings directory, with its
/// tools; when COLLAB_TEST_STOOLAP_MCP names its `build/index.js`.
#[cfg(unix)]
pub(crate) fn stoolap() -> Option<(tempfile::TempDir, PathBuf, Vec<Tool>)> {
    let index = std::env::var("COLLAB_TEST_STOOLAP_MCP").ok()?;
    let node = super::stdio::resolve("node", std::env::var_os("PATH").as_deref()).unwrap();
    let args = vec![index, "--path".to_owned(), "memory://".to_owned()];
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    crate::mcp_config::private_dir(&dir).unwrap();
    let work = crate::mcp_config::work_dir(&dir, "stoolap");
    let launch = super::stdio::Launch { program: &node, args: &args, env: &[], dir: &work, stderr: false };
    let tools = super::discover_stdio("stoolap", &launch, &std::sync::atomic::AtomicBool::new(false)).unwrap().tools;
    crate::mcp_config::save_stdio(&dir, "stoolap", &node, &args, &[], &tools).unwrap();
    Some((disk, dir, tools))
}

/// `stoolap`'s calls a member's test makes, each a tool and its `sql`: a
/// table, a row in it, and the row read; the last's result has "kept".
#[cfg(unix)]
pub(crate) const STOOLAP_CALLS: [(&str, &str); 3] =
    [("execute", "CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT)"), ("execute", "INSERT INTO t VALUES (1, 'kept')"), ("query", "SELECT v FROM t")];

#[cfg(unix)]
fn alive(pid: &str) -> bool {
    let out = std::process::Command::new("ps").args(["-o", "stat=", "-p", pid]).output().unwrap();
    out.stdout.first().is_some_and(|s| *s != b'Z')
}

/// Whether process `pid` is gone within three seconds.
#[cfg(unix)]
pub(crate) fn gone(pid: &str) -> bool {
    (0..150).any(|_| {
        thread::sleep(Duration::from_millis(20));
        !alive(pid)
    })
}
