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

//! Whether Claude Code is installed and signed in, and how its login pays.

use std::io::{self, Read, Seek};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::runtime::member::AgentEvent;
use crate::store::Paid;

/// What `claude auth status` says, run as `cmd` (Claude Code's program, its
/// directory and environment set), at most 8 KB of it; None when the
/// program is not there. Past `deadline` or on `stop` it is ended.
pub(crate) fn auth_status(mut cmd: Command, deadline: Instant, stop: &AtomicBool) -> io::Result<Option<String>> {
    // stopped before it starts: no command runs
    if stop.load(Ordering::Relaxed) {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "Claude status check stopped"));
    }
    // A file cannot block waiting for an inherited stdout pipe to close.
    let mut stdout = tempfile::tempfile()?;
    cmd.args(["auth", "status"]).stdin(Stdio::null()).stderr(Stdio::null()).stdout(stdout.try_clone()?);
    let mut child = match crate::platform::proc::spawn_tied(&mut cmd) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    let pid = child.id();
    let result = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if stop.load(Ordering::Relaxed) || left.is_zero() {
            break Err(io::Error::new(io::ErrorKind::Interrupted, "Claude status check stopped"));
        }
        match child.try_wait() {
            // Signed-out status can have a nonzero exit code and valid JSON.
            Ok(Some(_)) => break Ok(()),
            Ok(None) => std::thread::sleep(left.min(Duration::from_millis(10))),
            Err(e) => break Err(e),
        }
    };
    let _ = crate::platform::proc::kill_group(pid);
    let _ = child.wait();
    crate::platform::proc::ended(pid);
    result?;
    stdout.rewind()?;
    let mut text = String::new();
    stdout.take(8192).read_to_string(&mut text)?;
    Ok(Some(text))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaudeStatus {
    Ready,
    Missing,
    SignInRequired,
    Unknown,
}

/// Local Claude Code status. Run on a worker, not the UI thread. Set `stop`
/// and join the worker when leaving setup so no child is left behind.
pub fn probe_claude(stop: &AtomicBool) -> ClaudeStatus {
    let key = std::env::var_os("ANTHROPIC_API_KEY").is_some_and(|k| !k.is_empty());
    probe(&crate::platform::paths::claude(), key, Duration::from_secs(2), stop)
}

pub(crate) fn probe(exe: &Path, key: bool, timeout: Duration, stop: &AtomicBool) -> ClaudeStatus {
    if stop.load(Ordering::Relaxed) {
        return ClaudeStatus::Unknown;
    }
    match auth_status(Command::new(exe), Instant::now() + timeout, stop) {
        Ok(Some(status)) => signed(Some(&status), key),
        Ok(None) => ClaudeStatus::Missing,
        Err(_) => ClaudeStatus::Unknown,
    }
}

/// An installed Claude Code's status by `claude auth status`'s output;
/// `key`: ANTHROPIC_API_KEY is set, which it runs on signed out.
pub(crate) fn signed(auth: Option<&str>, key: bool) -> ClaudeStatus {
    match (claude_auth(auth), key) {
        (Some((true, _)), _) | (_, true) => ClaudeStatus::Ready,
        (Some((false, _)), false) => ClaudeStatus::SignInRequired,
        (None, false) => ClaudeStatus::Unknown,
    }
}

pub(crate) fn claude_auth(auth: Option<&str>) -> Option<(bool, Option<String>)> {
    let json: serde_json::Value = serde_json::from_str(auth?).ok()?;
    Some((json["loggedIn"].as_bool()?, json["authMethod"].as_str().map(str::to_owned)))
}

/// How long `claude auth status` may take before its answer is unknown;
/// it took 39 ms locally (Claude Code 2.1.340).
const LOGIN_WAIT: Duration = Duration::from_secs(5);

/// How Claude Code pays with an init's "none" key source, from `claude auth
/// status --json`. Claude Code 2.1.340 as recorded: a subscription's login
/// is `authMethod` "claude.ai" and names its `subscriptionType`; a Console
/// (API) OAuth login is "oauth_token" and names none. Only `loggedIn`,
/// `authMethod`, `apiProvider` and `subscriptionType` are read: the output
/// also names the account. Anything else, a pairing not recorded too, is
/// Unknown.
pub(crate) fn login(out: &[u8]) -> Paid {
    let Ok(v) = serde_json::from_slice::<Value>(out) else { return Paid::Unknown };
    if v["loggedIn"] != true || v["apiProvider"] != "firstParty" {
        return Paid::Unknown;
    }
    let plan = matches!(&v["subscriptionType"], Value::String(s) if !s.is_empty());
    match (v["authMethod"].as_str(), &v["subscriptionType"]) {
        (Some("claude.ai" | "oauth_token"), _) if plan => Paid::Plan,
        (Some("oauth_token"), Value::Null) => Paid::Api,
        _ => Paid::Unknown,
    }
}

/// Runs `cmd auth status` beside a member's new process, once for the
/// process: its answer comes on `tx` as AgentEvent::Login with `ended`, the
/// process's flag. The member's stream does not wait for it; it is Unknown
/// until then. After LOGIN_WAIT, or once `ended` is set (the process is
/// stopped or killed), the command is ended and nothing is sent.
pub(super) fn ask_login(cmd: Command, name: &str, ix: usize, tx: &Sender<(usize, AgentEvent)>, ended: Arc<AtomicBool>) -> io::Result<()> {
    let tx = tx.clone();
    thread::Builder::new().name(format!("login-{name}")).spawn(move || {
        let deadline = std::time::Instant::now() + LOGIN_WAIT;
        let out = auth_status(cmd, deadline, &ended);
        if ended.load(Ordering::Relaxed) {
            return;
        }
        let paid = out.ok().flatten().map_or(Paid::Unknown, |o| login(o.as_bytes()));
        let _ = tx.send((ix, AgentEvent::Login(paid, ended)));
    })?;
    Ok(())
}
