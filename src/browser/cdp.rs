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

//! The two ends of Chromium's DevTools pipe. Chromium reads fd 3 and
//! writes fd 4. Each JSON message ends with a zero byte.

use std::io::{self, BufRead, BufReader, PipeReader, PipeWriter, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::time::Instant;

use serde_json::{Value, json};

const FRAME_MAX: usize = 2 * 1024 * 1024;

#[derive(Debug)]
struct OversizeScreenshot;

impl std::fmt::Display for OversizeScreenshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The screenshot exceeds the DevTools frame limit. Set a smaller viewport or use a smaller target.")
    }
}

impl std::error::Error for OversizeScreenshot {}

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

    fn ready(self, fd: RawFd, events: libc::c_short) -> io::Result<()> {
        loop {
            self.check()?;
            let mut poll = libc::pollfd { fd, events, revents: 0 };
            let ms = self.until.saturating_duration_since(Instant::now()).as_millis().clamp(1, 10) as i32;
            // SAFETY: poll points to one initialized descriptor entry.
            match unsafe { libc::poll(&mut poll, 1, ms) } {
                n if n > 0 => return self.check(),
                0 => {}
                _ => {
                    let error = io::Error::last_os_error();
                    if error.kind() != io::ErrorKind::Interrupted {
                        return Err(error);
                    }
                }
            }
        }
    }
}

#[derive(Debug)]
pub(super) enum Error {
    Transport { why: io::Error, sent: bool },
    Rejected(String),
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
}

pub(super) struct Cdp {
    from_chrome: BufReader<PipeReader>,
    to_chrome: PipeWriter,
    frame: Vec<u8>,
    next: u64,
}

impl Cdp {
    fn new(from_chrome: PipeReader, to_chrome: PipeWriter) -> io::Result<Self> {
        for fd in [from_chrome.as_raw_fd(), to_chrome.as_raw_fd()] {
            // SAFETY: both descriptors belong to the parent ends of new pipes.
            if unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(Self { from_chrome: BufReader::new(from_chrome), to_chrome, frame: Vec::new(), next: 1 })
    }

    pub(super) fn spawn(mut cmd: Command) -> io::Result<(Self, Child)> {
        let (chrome_in, to_chrome) = io::pipe()?;
        let (from_chrome, chrome_out) = io::pipe()?;
        let pipe = Self::new(from_chrome, to_chrome)?;
        // Sources above 4 prevent a dup2 from overwriting the other source,
        // even when the process had an unused descriptor 3 or 4.
        let (input, output) = (above_target(chrome_in.as_raw_fd())?, above_target(chrome_out.as_raw_fd())?);
        // SAFETY: this only duplicates the inherited pipe ends and reads errno.
        // The sources close on exec. dup2 clears that flag on the targets.
        unsafe {
            cmd.pre_exec(move || {
                if libc::dup2(input.as_raw_fd(), 3) < 0 || libc::dup2(output.as_raw_fd(), 4) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = crate::platform::proc::spawn_group(&mut cmd)?;
        Ok((pipe, child))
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
        self.dispatch(Some((id, method)), None, wait, event)
    }

    pub(super) fn handle_event(&mut self, message: Value, wait: Wait<'_>, event: impl FnMut(Value) -> Option<EventCommand>) -> Result<(), Error> {
        self.dispatch(None, Some(message), wait, event).map(|_| ())
    }

    fn send(&mut self, session: Option<&str>, method: &str, params: Value, wait: Wait<'_>) -> Result<u64, Error> {
        let id = self.next;
        self.next += 1;
        let mut request = json!({"id": id, "method": method, "params": params});
        if let Some(session) = session {
            request["sessionId"] = session.into();
        }
        let mut wire = request.to_string().into_bytes();
        wire.push(0);
        let mut remaining = wire.as_slice();
        while !remaining.is_empty() {
            let transport = |why| Error::Transport { why, sent: remaining.len() < wire.len() };
            wait.ready(self.to_chrome.as_raw_fd(), libc::POLLOUT).map_err(transport)?;
            match self.to_chrome.write(remaining) {
                Ok(0) => return Err(transport(io::ErrorKind::WriteZero.into())),
                Ok(n) => remaining = &remaining[n..],
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {}
                Err(e) => return Err(transport(e)),
            }
        }
        Ok(id)
    }

    fn dispatch(
        &mut self,
        primary: Option<(u64, &str)>,
        mut first: Option<Value>,
        wait: Wait<'_>,
        mut event: impl FnMut(Value) -> Option<EventCommand>,
    ) -> Result<Value, Error> {
        let mut reply = None;
        let mut pending = Vec::new();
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
                Err(why) => return Err(Error::Transport { why, sent: true }),
            };
            if let Some(id) = message["id"].as_u64() {
                if let Some((_, method)) = primary.filter(|(wanted, _)| *wanted == id) {
                    reply = Some(result(method, &mut message));
                } else if let Some(index) = pending.iter().position(|(wanted, _)| *wanted == id) {
                    let (_, method) = pending.swap_remove(index);
                    if let Err(error) = result(method, &mut message) {
                        guard_error = Some(error);
                    }
                }
            } else if message["method"].is_string()
                && let Some(action) = event(message)
            {
                let sent = self.send(action.session.as_deref(), action.method, action.params, wait);
                let id = sent.map_err(|e| match e {
                    Error::Transport { why, .. } => Error::Transport { why, sent: true },
                    e => e,
                })?;
                pending.push((id, action.method));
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
            if block && self.from_chrome.buffer().is_empty() {
                wait.ready(self.from_chrome.get_ref().as_raw_fd(), libc::POLLIN)?;
            }
            let chunk = match self.from_chrome.fill_buf() {
                Ok([]) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Chromium closed the DevTools pipe.")),
                Ok(chunk) => chunk,
                Err(e) if e.kind() == io::ErrorKind::Interrupted || (block && e.kind() == io::ErrorKind::WouldBlock) => continue,
                Err(e) => return Err(e),
            };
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
            self.from_chrome.consume(n + usize::from(end.is_some()));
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

fn above_target(fd: RawFd) -> io::Result<OwnedFd> {
    // SAFETY: fcntl duplicates a live descriptor, or returns -1.
    let fd = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 5) };
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        // SAFETY: the duplicate has no other owner.
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let mut cdp = Cdp::new(from_chrome, to_chrome).unwrap();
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
        let mut cdp = Cdp::new(from_chrome, to_chrome).unwrap();
        let wait = Wait { until: Instant::now() + Duration::from_secs(2), stopped: &|| false };
        let result = cdp.call_with_events(Some("PAGE"), "Runtime.evaluate", json!({}), wait, |event| {
            assert_eq!(event["method"], "Page.javascriptDialogOpening");
            Some(EventCommand { session: Some("PAGE".into()), method: "Page.handleJavaScriptDialog", params: json!({"accept":false}) })
        });
        assert_eq!(result.unwrap()["value"], 42);
        fake.join().unwrap();
    }

    #[test]
    fn browser_cdp_nonblocking_drain_keeps_a_partial_event_and_honors_stop() {
        let (_chrome_in, to_chrome) = io::pipe().unwrap();
        let (from_chrome, mut chrome_out) = io::pipe().unwrap();
        let mut cdp = Cdp::new(from_chrome, to_chrome).unwrap();
        let wait = Wait { until: Instant::now() + Duration::from_secs(2), stopped: &|| false };
        chrome_out.write_all(b"{\"method\":\"Page.windowOpen").unwrap();
        assert_eq!(cdp.receive_ready(wait).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        chrome_out.write_all(b"\"}\0").unwrap();
        let stopped = Wait { stopped: &|| true, ..wait };
        assert_eq!(cdp.receive_ready(stopped).unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert_eq!(cdp.receive_ready(wait).unwrap()["method"], "Page.windowOpen");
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
        let mut cdp = Cdp::new(from_chrome, to_chrome).unwrap();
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
            let mut cdp = Cdp::new(from_chrome, to_chrome).unwrap();
            let wait = Wait { until: Instant::now() + Duration::from_secs(3), stopped: &|| stopped.load(Ordering::Acquire) };
            let shot = cdp.call(Some("PAGE"), "Page.captureScreenshot", json!({}), wait, |_| {});
            assert!(matches!(shot, Err(Error::Transport { sent: true, why }) if why.kind() == io::ErrorKind::Interrupted));
        });
    }

    #[test]
    fn browser_cdp_distinguishes_a_stop_before_and_after_sending() {
        let (chrome_in, to_chrome) = io::pipe().unwrap();
        let (from_chrome, _chrome_out) = io::pipe().unwrap();
        let mut cdp = Cdp::new(from_chrome, to_chrome).unwrap();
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
