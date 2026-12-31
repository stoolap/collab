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

//! Messages on Chromium's DevTools pipe. Each JSON message ends with a
//! zero byte.

use std::io;
use std::process::{Child, Command};
use std::time::Instant;

use serde_json::{Value, json};

use super::pipe::Pipe;

const FRAME_MAX: usize = 2 * 1024 * 1024;

#[derive(Debug)]
struct OversizeScreenshot;

impl std::fmt::Display for OversizeScreenshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The screenshot exceeds the DevTools frame limit. Set a smaller viewport or use a smaller target.")
    }
}

impl std::error::Error for OversizeScreenshot {}

/// The page's process ended. Chromium then never answers a call to the page.
#[derive(Debug)]
struct PageCrashed;

impl std::fmt::Display for PageCrashed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The page crashed.")
    }
}

impl std::error::Error for PageCrashed {}

#[derive(Clone, Copy)]
pub(super) struct Wait<'a> {
    pub(super) until: Instant,
    pub(super) stopped: &'a dyn Fn() -> bool,
}

impl Wait<'_> {
    pub(super) fn check(self) -> io::Result<()> {
        if (self.stopped)() {
            Err(io::Error::new(io::ErrorKind::Interrupted, "The person stopped the call."))
        } else if Instant::now() >= self.until {
            Err(io::Error::new(io::ErrorKind::TimedOut, "Chromium did not answer in time."))
        } else {
            Ok(())
        }
    }
}

#[derive(Debug)]
pub(super) enum Error {
    Transport { why: io::Error, sent: bool },
    Rejected(String),
}

impl Error {
    pub(super) fn page_crashed(&self) -> bool {
        matches!(self, Self::Transport { why, .. } if why.get_ref().is_some_and(|e| e.is::<PageCrashed>()))
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport { why, .. } => why.fmt(f),
            Self::Rejected(why) => why.fmt(f),
        }
    }
}

pub(super) struct EventCommand {
    pub(super) session: Option<String>,
    pub(super) method: &'static str,
    pub(super) params: Value,
    /// Sent after the answer to this command, also when that is an error.
    pub(super) then: Option<Box<EventCommand>>,
}

pub(super) struct Cdp {
    pipe: Pipe,
    frame: Vec<u8>,
    next: u64,
}

impl Cdp {
    fn new(pipe: Pipe) -> Self {
        Self { pipe, frame: Vec::new(), next: 1 }
    }

    pub(super) fn spawn(cmd: Command) -> io::Result<(Self, Child)> {
        let (pipe, child) = Pipe::spawn(cmd)?;
        Ok((Self::new(pipe), child))
    }

    pub(super) fn call(&mut self, session: Option<&str>, method: &str, params: Value, wait: Wait<'_>, mut event: impl FnMut(Value)) -> Result<Value, Error> {
        self.call_with_events(session, method, params, wait, |message| {
            event(message);
            None
        })
    }

    pub(super) fn call_with_events(
        &mut self,
        session: Option<&str>,
        method: &str,
        params: Value,
        wait: Wait<'_>,
        event: impl FnMut(Value) -> Option<EventCommand>,
    ) -> Result<Value, Error> {
        let id = self.send(session, method, params, wait)?;
        self.dispatch(session, Some((id, method)), None, wait, event)
    }

    pub(super) fn handle_event(
        &mut self,
        session: &str,
        message: Value,
        wait: Wait<'_>,
        event: impl FnMut(Value) -> Option<EventCommand>,
    ) -> Result<(), Error> {
        self.dispatch(Some(session), None, Some(message), wait, event).map(|_| ())
    }

    pub(super) fn send(&mut self, session: Option<&str>, method: &str, params: Value, wait: Wait<'_>) -> Result<u64, Error> {
        let id = self.next;
        self.next += 1;
        let mut request = json!({"id": id, "method": method, "params": params});
        if let Some(session) = session {
            request["sessionId"] = session.into();
        }
        let mut wire = request.to_string().into_bytes();
        wire.push(0);
        self.pipe.write(&wire, wait).map_err(|(why, sent)| Error::Transport { why, sent })?;
        Ok(id)
    }

    fn dispatch(
        &mut self,
        session: Option<&str>,
        primary: Option<(u64, &str)>,
        mut first: Option<Value>,
        wait: Wait<'_>,
        mut event: impl FnMut(Value) -> Option<EventCommand>,
    ) -> Result<Value, Error> {
        let mut reply = None;
        let mut pending: Vec<(u64, &str, Option<Box<EventCommand>>)> = Vec::new();
        let mut guard_error = None;
        let screenshot = primary.and_then(|(id, method)| (method == "Page.captureScreenshot").then_some(id));
        while first.is_some() || (primary.is_some() && reply.is_none()) || !pending.is_empty() {
            let frame = first.take().map_or_else(|| self.read_message(wait, true, screenshot), Ok);
            let mut message = match frame {
                Ok(message) => message,
                Err(why) if why.get_ref().is_some_and(|e| e.is::<OversizeScreenshot>()) => {
                    reply = Some(Err(Error::Rejected(why.to_string())));
                    continue;
                }
                Err(why) => {
                    let why = match primary {
                        Some((_, method)) if why.kind() == io::ErrorKind::TimedOut => {
                            io::Error::new(why.kind(), format!("Chromium did not answer {method} in time."))
                        }
                        _ => why,
                    };
                    return Err(Error::Transport { why, sent: true });
                }
            };
            let mut action = None;
            if let Some(id) = message["id"].as_u64() {
                if let Some((_, method)) = primary.filter(|(wanted, _)| *wanted == id) {
                    reply = Some(result(method, &mut message));
                } else if let Some(index) = pending.iter().position(|(wanted, ..)| *wanted == id) {
                    let (_, method, then) = pending.swap_remove(index);
                    // The page can close its popup before the guard does.
                    let gone = method == "Target.closeTarget" && message["error"]["message"] == "No target with given id found";
                    if let Some(then) = then {
                        action = Some(*then);
                    } else if !gone && let Err(error) = result(method, &mut message) {
                        guard_error = Some(error);
                    }
                }
            } else if message["method"].is_string() {
                if message["method"] == "Inspector.targetCrashed" && session.is_some_and(|session| message["sessionId"] == session) {
                    return Err(Error::Transport { why: io::Error::other(PageCrashed), sent: true });
                }
                action = event(message);
            }
            if let Some(action) = action {
                let sent = self.send(action.session.as_deref(), action.method, action.params, wait);
                let id = sent.map_err(|e| match e {
                    Error::Transport { why, .. } => Error::Transport { why, sent: true },
                    e => e,
                })?;
                pending.push((id, action.method, action.then));
            }
        }
        if let Some(error) = guard_error {
            return Err(Error::Transport { why: io::Error::other(error.to_string()), sent: true });
        }
        reply.unwrap_or(Ok(Value::Null))
    }

    pub(super) fn receive(&mut self, wait: Wait<'_>) -> io::Result<Value> {
        self.read_message(wait, true, None)
    }

    pub(super) fn receive_ready(&mut self, wait: Wait<'_>) -> io::Result<Value> {
        self.read_message(wait, false, None)
    }

    fn read_message(&mut self, wait: Wait<'_>, block: bool, screenshot: Option<u64>) -> io::Result<Value> {
        let mut discard = false;
        loop {
            wait.check()?;
            let chunk = self.pipe.fill(wait, block)?;
            if chunk.is_empty() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Chromium closed the DevTools pipe."));
            }
            let end = chunk.iter().position(|b| *b == 0);
            let n = end.unwrap_or(chunk.len());
            if !discard && self.frame.len() + n > FRAME_MAX {
                if screenshot.is_none() || response_id(&self.frame) != screenshot {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "Chromium's reply was cut at the DevTools limit."));
                }
                self.frame.clear();
                discard = true;
            }
            if !discard {
                self.frame.extend_from_slice(&chunk[..n]);
            }
            self.pipe.consume(n + usize::from(end.is_some()));
            if end.is_some() {
                if discard {
                    return Err(io::Error::other(OversizeScreenshot));
                }
                let message = serde_json::from_slice(&self.frame);
                self.frame.clear();
                return message.map_err(io::Error::other);
            }
        }
    }
}

fn response_id(frame: &[u8]) -> Option<u64> {
    // Chromium's crdtp::Response serializes the id before the result.
    let prefix = frame.get(..frame.len().min(32))?.strip_prefix(b"{\"id\":")?;
    let (id, _) = prefix.split_at(prefix.iter().position(|b| *b == b',')?);
    std::str::from_utf8(id).ok()?.parse().ok()
}

fn result(method: &str, message: &mut Value) -> Result<Value, Error> {
    if let Some(why) = message["error"]["message"].as_str() {
        Err(Error::Rejected(format!("Chromium refused {method}: {why}")))
    } else {
        Ok(message["result"].take())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    #[test]
    fn browser_cdp_pairs_a_reply_after_a_split_event() {
        // CDP Runtime.evaluate with a flattened Target session. Runtime events
        // include sessionId, and can arrive before the answer to the request.
        let (chrome_in, to_chrome) = io::pipe().unwrap();
        let (from_chrome, mut chrome_out) = io::pipe().unwrap();
        let fake = std::thread::spawn(move || {
            let mut request = Vec::new();
            BufReader::new(chrome_in).read_until(0, &mut request).unwrap();
            assert_eq!(request.pop(), Some(0));
            assert_eq!(
                serde_json::from_slice::<Value>(&request).unwrap(),
                json!({
                    "id": 1, "method": "Runtime.evaluate", "params": {"expression":"document.title"}, "sessionId": "SESSION"
                })
            );
            chrome_out.write_all(br#"{"method":"Runtime.consoleAPICalled"#).unwrap();
            chrome_out.write_all(b"\",\"params\":{\"type\":\"log\",\"args\":[]},\"sessionId\":\"SESSION\"}\0").unwrap();
            chrome_out.write_all(b"{\"id\":1,\"result\":{\"result\":{\"type\":\"string\",\"value\":\"Fixture\"}},\"sessionId\":\"SESSION\"}\0").unwrap();
        });
        let mut cdp = Cdp::new(Pipe::new(from_chrome, to_chrome).unwrap());
        let until = Instant::now() + Duration::from_secs(2);
        let answer = cdp.call(Some("SESSION"), "Runtime.evaluate", json!({"expression":"document.title"}), Wait { until, stopped: &|| false }, |e| {
            assert_eq!(e["method"], "Runtime.consoleAPICalled");
        });
        assert_eq!(answer.unwrap()["result"]["value"], "Fixture");
        fake.join().unwrap();
    }

    #[test]
    fn browser_cdp_keeps_the_primary_reply_while_acknowledging_a_guard() {
        let (chrome_in, to_chrome) = io::pipe().unwrap();
        let (from_chrome, mut chrome_out) = io::pipe().unwrap();
        let fake = std::thread::spawn(move || {
            let mut reader = BufReader::new(chrome_in);
            let mut read_command = || {
                let mut request = Vec::new();
                reader.read_until(0, &mut request).unwrap();
                assert_eq!(request.pop(), Some(0));
                serde_json::from_slice::<Value>(&request).unwrap()
            };
            assert_eq!(read_command()["method"], "Runtime.evaluate");
            chrome_out.write_all(b"{\"method\":\"Page.javascriptDialogOpening\",\"sessionId\":\"PAGE\"}\0").unwrap();
            assert_eq!(read_command(), json!({"id":2, "method":"Page.handleJavaScriptDialog", "sessionId":"PAGE", "params":{"accept":false}}));
            chrome_out.write_all(b"{\"id\":1,\"result\":{\"value\":42}}\0{\"id\":2,\"result\":{}}\0").unwrap();
        });
        let mut cdp = Cdp::new(Pipe::new(from_chrome, to_chrome).unwrap());
        let wait = Wait { until: Instant::now() + Duration::from_secs(2), stopped: &|| false };
        let result = cdp.call_with_events(Some("PAGE"), "Runtime.evaluate", json!({}), wait, |event| {
            assert_eq!(event["method"], "Page.javascriptDialogOpening");
            Some(EventCommand { session: Some("PAGE".into()), method: "Page.handleJavaScriptDialog", params: json!({"accept":false}), then: None })
        });
        assert_eq!(result.unwrap()["value"], 42);
        fake.join().unwrap();
    }

    #[test]
    fn browser_cdp_ends_a_call_when_its_own_page_crashes() {
        let (_chrome_in, to_chrome) = io::pipe().unwrap();
        let (from_chrome, mut chrome_out) = io::pipe().unwrap();
        let mut cdp = Cdp::new(Pipe::new(from_chrome, to_chrome).unwrap());
        let wait = Wait { until: Instant::now() + Duration::from_secs(2), stopped: &|| false };
        let crash = |session| format!("{{\"method\":\"Inspector.targetCrashed\",\"params\":{{}},\"sessionId\":\"{session}\"}}\0");
        // A popup's crash is only an event.
        chrome_out.write_all(format!("{}{{\"id\":1,\"result\":{{\"value\":42}}}}\0{}", crash("POPUP"), crash("PAGE")).as_bytes()).unwrap();
        let mut events = 0;
        let answer = cdp.call(Some("PAGE"), "Runtime.evaluate", json!({}), wait, |_| events += 1);
        assert_eq!((answer.unwrap()["value"].as_u64(), events), (Some(42), 1));
        let crashed = cdp.call(Some("PAGE"), "Runtime.evaluate", json!({}), wait, |_| {}).unwrap_err();
        assert!(crashed.page_crashed() && matches!(crashed, Error::Transport { sent: true, .. }), "{crashed}");
    }

    #[test]
    fn browser_cdp_nonblocking_drain_keeps_a_partial_event_and_honors_stop() {
        let (_chrome_in, to_chrome) = io::pipe().unwrap();
        let (from_chrome, mut chrome_out) = io::pipe().unwrap();
        let mut cdp = Cdp::new(Pipe::new(from_chrome, to_chrome).unwrap());
        let wait = Wait { until: Instant::now() + Duration::from_secs(2), stopped: &|| false };
        chrome_out.write_all(b"{\"method\":\"Page.windowOpen").unwrap();
        assert_eq!(cdp.receive_ready(wait).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        chrome_out.write_all(b"\"}\0").unwrap();
        let stopped = Wait { stopped: &|| true, ..wait };
        assert_eq!(cdp.receive_ready(stopped).unwrap_err().kind(), io::ErrorKind::Interrupted);
        // On Windows a thread reads the pipe, so the rest can come later.
        let event = loop {
            match cdp.receive_ready(wait) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => std::thread::yield_now(),
                event => break event.unwrap(),
            }
        };
        assert_eq!(event["method"], "Page.windowOpen");
    }

    #[test]
    fn browser_cdp_discards_only_the_oversized_screenshot_reply() {
        let (chrome_in, to_chrome) = io::pipe().unwrap();
        let (from_chrome, mut chrome_out) = io::pipe().unwrap();
        let fake = std::thread::spawn(move || {
            let mut input = BufReader::new(chrome_in);
            let mut request = Vec::new();
            input.read_until(0, &mut request).unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&request[..request.len() - 1]).unwrap()["method"], "Page.captureScreenshot");
            chrome_out.write_all(b"{\"id\":1,\"result\":{\"data\":\"").unwrap();
            for _ in 0..(FRAME_MAX / 4096) {
                chrome_out.write_all(&[b'A'; 4096]).unwrap();
            }
            chrome_out.write_all(b"\"}}\0{\"method\":\"Page.testEvent\"}\0").unwrap();
            request.clear();
            input.read_until(0, &mut request).unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&request[..request.len() - 1]).unwrap()["id"], 2);
            chrome_out.write_all(b"{\"id\":2,\"result\":{\"value\":42}}\0").unwrap();
        });
        let mut cdp = Cdp::new(Pipe::new(from_chrome, to_chrome).unwrap());
        let wait = Wait { until: Instant::now() + Duration::from_secs(3), stopped: &|| false };
        let capture = cdp.call(Some("PAGE"), "Page.captureScreenshot", json!({}), wait, |_| panic!("The next frame was consumed."));
        assert!(matches!(capture, Err(Error::Rejected(why)) if why.contains("smaller target")));
        let after = cdp.call(Some("PAGE"), "Runtime.evaluate", json!({}), wait, |event| assert_eq!(event["method"], "Page.testEvent"));
        assert_eq!(after.unwrap()["value"], 42);
        fake.join().unwrap();
    }

    #[test]
    fn browser_cdp_stops_while_discarding_an_oversized_screenshot_reply() {
        let (chrome_in, to_chrome) = io::pipe().unwrap();
        let (from_chrome, mut chrome_out) = io::pipe().unwrap();
        let stopped = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut request = Vec::new();
                BufReader::new(chrome_in).read_until(0, &mut request).unwrap();
                assert_eq!(serde_json::from_slice::<Value>(&request[..request.len() - 1]).unwrap()["method"], "Page.captureScreenshot");
                chrome_out.write_all(b"{\"id\":1,\"result\":{\"data\":\"").unwrap();
                // Exceed the limit even if the last chunks are still in the pipe.
                for _ in 0..(FRAME_MAX / 4096 + 16) {
                    chrome_out.write_all(&[b'A'; 4096]).unwrap();
                }
                stopped.store(true, Ordering::Release);
            });
            let mut cdp = Cdp::new(Pipe::new(from_chrome, to_chrome).unwrap());
            let wait = Wait { until: Instant::now() + Duration::from_secs(3), stopped: &|| stopped.load(Ordering::Acquire) };
            let shot = cdp.call(Some("PAGE"), "Page.captureScreenshot", json!({}), wait, |_| {});
            assert!(matches!(shot, Err(Error::Transport { sent: true, why }) if why.kind() == io::ErrorKind::Interrupted));
        });
    }

    #[test]
    fn browser_cdp_distinguishes_a_stop_before_and_after_sending() {
        let (chrome_in, to_chrome) = io::pipe().unwrap();
        let (from_chrome, _chrome_out) = io::pipe().unwrap();
        let mut cdp = Cdp::new(Pipe::new(from_chrome, to_chrome).unwrap());
        let until = Instant::now() + Duration::from_secs(2);
        let not_sent = cdp.call(None, "Page.navigate", json!({}), Wait { until, stopped: &|| true }, |_| {});
        assert!(matches!(not_sent, Err(Error::Transport { sent: false, .. })));
        let stopped = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut request = Vec::new();
                BufReader::new(chrome_in).read_until(0, &mut request).unwrap();
                assert_eq!(serde_json::from_slice::<Value>(&request[..request.len() - 1]).unwrap()["id"], 2);
                stopped.store(true, Ordering::Release);
            });
            let sent = cdp.call(None, "Page.navigate", json!({}), Wait { until, stopped: &|| stopped.load(Ordering::Acquire) }, |_| {});
            assert!(matches!(sent, Err(Error::Transport { sent: true, why }) if why.kind() == io::ErrorKind::Interrupted));
        });
    }
}
