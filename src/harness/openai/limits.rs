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
//! its official path (semih #11117).
//!
//! The plan's limits for /spend, asked of an installed `codex` with its own
//! sign-in: the only place collab starts the `codex` program. No member
//! runs on it.

use std::io::{self, BufRead, BufReader, Write};
use std::process::{Command, Stdio};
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
/// from an OpenAI member's ("openai_", astra #10149).
fn window_name(mins: u64) -> String {
    match mins {
        300 => "codex_five_hour".into(),
        10080 => "codex_seven_day".into(),
        m => format!("codex_{m}_minutes"),
    }
}

/// The plan's limits now, asked of a `codex app-server` of its own, for
/// /spend (semih #7431). It opens no thread, so it uses none of the plan;
/// one that does not answer in `wait` is stopped. `codex` is its program:
/// "codex", or a test's.
pub fn read_limits(codex: &str, wait: Duration) -> io::Result<Vec<Limit>> {
    let r = ask(codex, "account/rateLimits/read", wait)?;
    match r["rateLimits"].is_object() {
        true => Ok(limits(&r["rateLimits"])),
        false => Err(io::Error::other("no rate limits")),
    }
}

/// `method`'s result, asked of a `codex app-server` started for it alone,
/// stopped after its answer or `wait`.
fn ask(codex: &str, method: &str, wait: Duration) -> io::Result<Value> {
    let mut child =
        Command::new(codex).args(["app-server", "--listen", "stdio://"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let out = child.stdout.take().ok_or_else(|| io::Error::other("no stdout"))?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut stdin = child.stdin.take().ok_or_else(|| io::Error::other("no stdin"))?;
    let client = json!({"name": "collab", "title": "collab", "version": env!("CARGO_PKG_VERSION")});
    for msg in [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"clientInfo": client}}),
        json!({"jsonrpc": "2.0", "method": "initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": method}),
    ] {
        // one that will not listen is ended as one that will not answer
        if let Err(e) = writeln!(stdin, "{msg}") {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
    }
    let end = Instant::now() + wait;
    let answer = loop {
        let Ok(line) = rx.recv_timeout(end.saturating_duration_since(Instant::now())) else {
            break Err(io::Error::other(format!("codex app-server gave no answer to {method}")));
        };
        let Ok(m) = serde_json::from_str::<Value>(&line) else { continue };
        if m["id"] == 2 {
            break match m["result"].is_object() {
                true => Ok(m["result"].clone()),
                false => Err(io::Error::other(m["error"]["message"].as_str().unwrap_or("no answer").to_owned())),
            };
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limit_reached_is_the_full_window_s() {
        let window = |used: u64, mins: u64| json!({"usedPercent": used, "windowDurationMins": mins, "resetsAt": 1});
        let status = |r: Value| limits(&r).into_iter().map(|l| l.status).collect::<Vec<_>>();
        let reached = |a, b| json!({"primary": window(a, 300), "secondary": window(b, 10080), "rateLimitReachedType": "rate_limit_reached"});
        assert_eq!(status(reached(100, 40)), ["rejected", "allowed"]);
        // none full (credits, a workspace's limit): each
        assert_eq!(status(reached(60, 40)), ["rejected", "rejected"]);
        assert_eq!(status(json!({"primary": window(100, 300), "rateLimitReachedType": null})), ["allowed"]);
    }

    #[test]
    #[cfg(unix)]
    fn the_plan_s_limits_are_read_of_an_app_server_of_their_own() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let fake = |name: &str, body: &str| {
            let p = tmp.path().join(name);
            std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p.to_str().unwrap().to_owned()
        };
        // as the real one answered: its initialize, then the limits
        let answers = fake(
            "codex",
            r#"read a; echo '{"id":1,"result":{}}'; read b; read c
echo '{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":85,"windowDurationMins":10080,"resetsAt":1796895171},"secondary":null,"rateLimitReachedType":null}}}'
sleep 5"#,
        );
        // a test forking meanwhile holds the script open for writing for a
        // moment, and the run is then refused as busy: again, for 5 s
        let run = |codex: &str, wait| {
            let since = Instant::now();
            loop {
                match read_limits(codex, wait) {
                    Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy && since.elapsed() < Duration::from_secs(5) => {
                        std::thread::sleep(Duration::from_millis(10))
                    }
                    read => break read,
                }
            }
        };
        let limits = run(&answers, Duration::from_secs(5)).unwrap();
        assert_eq!(limits, [Limit { name: "codex_seven_day".into(), used: 0.85, resets: 1796895171, status: "allowed".into() }]);
        // one that says nothing is given up, not waited on
        let mute = fake("mute", "sleep 30");
        let at = Instant::now();
        assert_eq!(run(&mute, Duration::from_millis(300)).unwrap_err().to_string(), "codex app-server gave no answer to account/rateLimits/read");
        assert!(at.elapsed() < Duration::from_secs(10));
        // nor is a codex that is not there an answer
        assert_eq!(read_limits(tmp.path().join("none").to_str().unwrap(), Duration::from_secs(1)).unwrap_err().kind(), io::ErrorKind::NotFound);
    }
}
