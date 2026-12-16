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

//! Temporary: delete this file when the service gives the plan's usage on
//! its official path (responses.rs: today's answers have none).
//!
//! The plan's limits for /spend, asked of an installed `codex` with its own
//! sign-in: the only place collab starts the `codex` program. No member
//! runs on it. Its limits count only when its account is collab's.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::runtime::agents::Limit;

/// The plan's limits in app-server's `rateLimits`: its primary and
/// secondary windows, each reached once any is.
fn limits(r: &Value) -> Vec<Limit> {
    let reached = !r["rateLimitReachedType"].is_null();
    let windows: Vec<&Value> = ["primary", "secondary"].iter().map(|k| &r[*k]).filter(|w| w.is_object()).collect();
    let full = |w: &Value| w["usedPercent"].as_f64().unwrap_or(0.0) >= 100.0;
    // a limit reached names no window: the full one is, the other still has
    // room; with none full (credits, a workspace's limit), each is
    let any_full = windows.iter().any(|w| full(w));
    windows
        .into_iter()
        .map(|w| Limit {
            name: window_name(w["windowDurationMins"].as_u64().unwrap_or(0)),
            used: w["usedPercent"].as_f64().unwrap_or(0.0) / 100.0,
            resets: w["resetsAt"].as_i64().unwrap_or(0),
            status: if reached && (full(w) || !any_full) { "rejected" } else { "allowed" }.into(),
        })
        .collect()
}

/// A window by its length, as Claude Code's are named, with "codex_"
/// before it: the codex program's account, kept apart from Claude's and
/// from an OpenAI member's ("openai_").
fn window_name(mins: u64) -> String {
    match mins {
        300 => "codex_five_hour".into(),
        10080 => "codex_seven_day".into(),
        m => format!("codex_{m}_minutes"),
    }
}

/// Whether app-server's `account/read` answer is the ChatGPT account
/// signed in to collab as `email`. An API key account, or an email that
/// is empty on either side, is not.
fn same_account(r: &Value, email: &str) -> bool {
    let account = &r["account"];
    let email = email.trim();
    account["type"] == "chatgpt" && !email.is_empty() && account["email"].as_str().is_some_and(|e| e.trim().to_lowercase() == email.to_lowercase())
}

/// How often a wait for app-server's answer looks at `stop`.
const POLL: Duration = Duration::from_millis(50);

/// The most app-server may write in one read; past it the read fails.
const MAX_OUTPUT: u64 = 1024 * 1024;

/// The plan's limits now, asked of a `codex app-server` of its own, for
/// /spend; None when its account is not the ChatGPT account `email`.
/// It opens no thread, so it uses none of the plan. The whole read ends
/// at `wait` or when `stop` is set (Interrupted), and the program is
/// stopped on every path. `codex` is its program: "codex", or a test's.
/// No error says what the program wrote, as that can name its account.
pub fn read_limits(codex: &str, email: &str, stop: &AtomicBool, wait: Duration) -> io::Result<Option<Vec<Limit>>> {
    let mut server = AppServer::start(codex, stop, Instant::now() + wait)?;
    let client = json!({"name": "collab", "title": "collab", "version": env!("CARGO_PKG_VERSION")});
    server.ask(1, "initialize", json!({"clientInfo": client}))?;
    server.send(&json!({"jsonrpc": "2.0", "method": "initialized"}))?;
    if !same_account(&server.ask(2, "account/read", json!({}))?, email) {
        return Ok(None);
    }
    let r = server.ask(3, "account/rateLimits/read", Value::Null)?;
    match r["rateLimits"].is_object() {
        true => Ok(Some(limits(&r["rateLimits"]))),
        false => Err(io::Error::other("no rate limits")),
    }
}

/// A `codex app-server` started for one read, which ends at `end` or
/// when `stop` is set; dropped, it is killed and reaped.
struct AppServer<'a> {
    child: Child,
    stdin: ChildStdin,
    lines: mpsc::Receiver<String>,
    stop: &'a AtomicBool,
    end: Instant,
}

impl<'a> AppServer<'a> {
    fn start(codex: &str, stop: &'a AtomicBool, end: Instant) -> io::Result<Self> {
        if stop.load(Ordering::Acquire) {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        let mut child =
            Command::new(codex).args(["app-server", "--listen", "stdio://"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
        let (Some(stdin), Some(out)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other("no pipes"));
        };
        // bounded: a program that writes without end fills neither memory
        // nor the queue the wait reads
        let (tx, lines) = mpsc::sync_channel(16);
        std::thread::spawn(move || {
            for line in BufReader::new(out.take(MAX_OUTPUT)).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Self { child, stdin, lines, stop, end })
    }

    fn send(&mut self, msg: &Value) -> io::Result<()> {
        writeln!(self.stdin, "{msg}")
    }

    /// `method`'s result, or an error by `end` or at `stop`.
    fn ask(&mut self, id: u64, method: &str, params: Value) -> io::Result<Value> {
        let mut msg = json!({"jsonrpc": "2.0", "id": id, "method": method});
        if !params.is_null() {
            msg["params"] = params;
        }
        self.send(&msg)?;
        let no_answer = || io::Error::other(format!("codex app-server gave no answer to {method}"));
        loop {
            if self.stop.load(Ordering::Acquire) {
                return Err(io::Error::from(io::ErrorKind::Interrupted));
            }
            // checked each pass: a queue that is never empty does not
            // keep the read past its end
            let left = self.end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(no_answer());
            }
            let line = match self.lines.recv_timeout(left.min(POLL)) {
                Ok(line) => line,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(no_answer()),
            };
            let Ok(mut m) = serde_json::from_str::<Value>(&line) else { continue };
            if m["id"] == id {
                return match m["result"].is_object() {
                    true => Ok(m["result"].take()),
                    false => Err(io::Error::other(format!("codex app-server refused {method}"))),
                };
            }
        }
    }
}

impl Drop for AppServer<'_> {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests;
