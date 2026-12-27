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

use std::collections::{BTreeSet, VecDeque};
use std::io;
use std::net::{Ipv4Addr, UdpSocket};
use std::path::Path;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use super::CheckFile;
use super::cdp::{Error, EventCommand, Wait};
use super::process::{Executable, Process};
use super::proxy::Proxy;

mod guards;
use guards::Guards;

const PROBE: &str = "collab-browser-check.invalid";
const SETTLE: Duration = Duration::from_secs(2);
const GUARD_WINDOW: Duration = Duration::from_millis(100);

const STABLE: &str = "new Promise(resolve => {\
    let timer;\
    const observer = new MutationObserver(reset);\
    function reset() {\
        clearTimeout(timer);\
        timer = setTimeout(() => { observer.disconnect(); resolve(true); }, 100);\
    }\
    observer.observe(document, {subtree:true, childList:true, attributes:true, characterData:true});\
    reset();\
})";

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Step {
    Open { url: Option<String>, file: Option<String> },
    Eval { js: String },
    Console {},
    Set { width: Option<u32>, height: Option<u32>, theme: Option<Theme> },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Theme {
    Light,
    Dark,
}

impl Step {
    pub(super) fn name(&self) -> &'static str {
        match self {
            Self::Open { .. } => "open",
            Self::Eval { .. } => "eval",
            Self::Console {} => "console",
            Self::Set { .. } => "set",
        }
    }
}

pub(super) struct Page {
    process: Process,
    pub(super) proxy: Proxy,
    session: String,
    events: Events,
    guards: Guards,
    width: u32,
    height: u32,
    #[cfg(test)]
    pub(super) webrtc_time: Duration,
}

impl Page {
    pub(super) fn start(exe: &Executable, tree: &Path, scratch: &Path, check_file: CheckFile, wait: Wait<'_>) -> Result<Self, String> {
        wait.check().map_err(|e| e.to_string())?;
        let proxy = Proxy::start(tree, scratch, check_file).map_err(|e| format!("Cannot start the browser proxy: {e}"))?;
        let process = exe.start(Some(proxy.address()), wait)?;
        let mut page = Self::attach(process, proxy, wait)?;
        #[cfg(test)]
        let before = Instant::now();
        exe.check_webrtc(page.process.product.clone(), wait, || page.probe_webrtc(wait))?;
        #[cfg(test)]
        {
            page.webrtc_time = before.elapsed();
        }
        Ok(page)
    }

    pub(super) fn attach(mut process: Process, proxy: Proxy, wait: Wait<'_>) -> Result<Self, String> {
        let call = |process: &mut Process, method, params| process.cdp.call(None, method, params, wait, |_| {}).map_err(|e| e.to_string());
        call(&mut process, "Browser.setDownloadBehavior", json!({"behavior":"deny", "eventsEnabled":true}))?;
        let mut targets = call(&mut process, "Target.getTargets", json!({}))?;
        let target = targets["targetInfos"].as_array_mut().and_then(|targets| targets.iter_mut().find(|t| t["type"] == "page"));
        let target = if let Some(target) = target {
            target["targetId"].take()
        } else {
            call(&mut process, "Target.createTarget", json!({"url": "about:blank"}))?["targetId"].take()
        };
        let attached = call(&mut process, "Target.attachToTarget", json!({"targetId": target, "flatten": true}))?;
        let session = attached["sessionId"].as_str().ok_or("Chromium did not attach to the page.")?.into();
        let mut page = Self {
            process,
            proxy,
            session,
            events: Events::default(),
            guards: Guards::new(target),
            width: 1280,
            height: 800,
            #[cfg(test)]
            webrtc_time: Duration::ZERO,
        };
        page.check_proxy(wait)?;
        page.call_in(
            false,
            "Target.setAutoAttach",
            json!({
                "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true,
                "filter": [{"type":"page", "exclude":false}, {"exclude":true}]
            }),
            wait,
        )
        .map_err(|e| e.to_string())?;
        page.call("Page.enable", json!({}), wait).map_err(|e| e.to_string())?;
        // Older CDP agents silently ignore unknown fields and then use legacy
        // interception, which does not cancel browser-side file pickers.
        match page.call("Page.setInterceptFileChooserDialog", json!({"enabled":true, "mode":"invalid"}), wait) {
            Err(Error::Rejected(_)) => {}
            Err(error) => return Err(error.to_string()),
            Ok(_) => return Err("Chromium does not support canceling browser file choosers. No page opened.".into()),
        }
        for (method, params) in [
            ("Page.setInterceptFileChooserDialog", json!({"enabled":true, "mode":"cancel"})),
            ("Page.setLifecycleEventsEnabled", json!({"enabled": true})),
            ("Network.enable", json!({})),
            ("Runtime.enable", json!({})),
        ] {
            page.call(method, params, wait).map_err(|e| e.to_string())?;
        }
        page.metrics(page.width, page.height, wait).map_err(|e| e.to_string())?;
        Ok(page)
    }

    #[cfg(test)]
    pub(super) fn pid(&self) -> u32 {
        self.process.pid
    }

    #[cfg(test)]
    pub(super) fn profile(&self) -> &Path {
        self.process.profile()
    }

    pub(super) fn take_guard_notices(&mut self) -> Vec<String> {
        self.guards.take()
    }

    pub(super) fn drain_guard_events(&mut self, wait: Wait<'_>, await_events: bool) -> Result<(), Error> {
        // A renderer reply can precede a popup or a download event from the
        // browser process. Wait only after an eval that could start one.
        let wait = Wait { until: wait.until.min(Instant::now() + GUARD_WINDOW), ..wait };
        loop {
            let event = if await_events { self.process.cdp.receive(wait) } else { self.process.cdp.receive_ready(wait) };
            match event {
                Ok(event) => self.handle_event(event, wait)?,
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => return Ok(()),
                Err(why) => return Err(Error::Transport { why, sent: false }),
            }
        }
    }

    fn check_proxy(&mut self, wait: Wait<'_>) -> Result<(), String> {
        let reply = self.call("Page.navigate", json!({"url": format!("http://{PROBE}/")}), wait);
        wait.check().map_err(|e| e.to_string())?;
        let check = format!("{PROBE}:80");
        if !self.proxy.take_blocked().iter().any(|(to, _)| *to == check) {
            let why = match &reply {
                Ok(nav) => nav["errorText"].as_str().unwrap_or("The proxy did not see the test request."),
                Err(error) => return Err(format!("Chromium did not use the local proxy: {error}. No page opened.")),
            };
            return Err(format!("Chromium did not use the local proxy: {why}. No page opened."));
        }
        self.call("Page.navigate", json!({"url": "about:blank"}), wait).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub(super) fn probe_webrtc(&mut self, wait: Wait<'_>) -> Result<bool, String> {
        let timeout = wait.until.min(Instant::now() + Duration::from_secs(2));
        let socket = (|| {
            let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
            socket.set_nonblocking(true)?;
            Ok::<_, io::Error>(socket)
        })()
        .map_err(|e| format!("Cannot observe Chromium's WebRTC traffic: {e}"))?;
        let stun = socket.local_addr().map_err(|e| e.to_string())?;
        let attempted = || socket.peek_from(&mut [0]).is_ok();
        let stopped = || (wait.stopped)() || attempted();
        let js = format!(
            "(async () => {{
                const pc = new RTCPeerConnection({{iceServers:[{{urls:'stun:{stun}'}}]}});
                let udp = false;
                pc.onicecandidate = e => {{ if (e.candidate?.protocol === 'udp') udp = true; }};
                const complete = new Promise(resolve => {{
                    pc.onicegatheringstatechange = () => {{ if (pc.iceGatheringState === 'complete') resolve(); }};
                }});
                pc.createDataChannel('check');
                await pc.setLocalDescription(await pc.createOffer());
                if (pc.iceGatheringState !== 'complete') await complete;
                pc.close();
                return !udp;
            }})()"
        );
        let result = self.evaluate(&js, Wait { until: timeout, stopped: &stopped });
        if attempted() {
            return Ok(false);
        }
        let clean = result.map_err(|e| format!("Cannot verify Chromium's WebRTC policy: {e}. No page opened."))?;
        Ok(clean == true)
    }

    pub(super) fn step(&mut self, step: Step, wait: Wait<'_>) -> Result<String, Error> {
        match step {
            Step::Open { url, file } => {
                let url = match (url, file) {
                    (Some(url), None) if url.starts_with("http://") || url.starts_with("https://") => url,
                    (Some(_), None) => return Err(Error::Rejected("Use an HTTP or HTTPS address. For a local file, use `file`.".into())),
                    (None, Some(file)) => self.proxy.file_url(Path::new(&file)).map_err(Error::Rejected)?,
                    _ => return Err(Error::Rejected("Give one `url` or one `file`.".into())),
                };
                self.open(&url, wait)
            }
            Step::Eval { js } => self.evaluate(&js, wait).map(|v| display(&v)),
            Step::Console {} => {
                // The runtime sends console events on this session. A round
                // trip reads the events still in the pipe before we answer.
                self.call("Runtime.getIsolateId", json!({}), wait)?;
                let text = self.events.console.drain(..).collect::<Vec<_>>().join("\n");
                Ok(if text.is_empty() { "No new console messages.".into() } else { text })
            }
            Step::Set { width, height, theme } => {
                let (w, h) = (width.unwrap_or(self.width), height.unwrap_or(self.height));
                if !(1..=4096).contains(&w) || !(1..=4096).contains(&h) {
                    return Err(Error::Rejected("Use a viewport width and height from 1 to 4096 pixels.".into()));
                }
                if width.is_some() || height.is_some() {
                    self.metrics(w, h, wait)?;
                }
                let mut text = format!("Viewport: {w} × {h}.");
                if let Some(theme) = theme {
                    let theme = match theme {
                        Theme::Light => "light",
                        Theme::Dark => "dark",
                    };
                    self.call("Emulation.setEmulatedMedia", json!({"features": [{"name": "prefers-color-scheme", "value": theme}]}), wait)?;
                    text.push_str(&format!(" Theme: {theme}."));
                }
                Ok(text)
            }
        }
    }

    fn metrics(&mut self, w: u32, h: u32, wait: Wait<'_>) -> Result<(), Error> {
        self.call("Emulation.setDeviceMetricsOverride", json!({"width":w, "height":h, "deviceScaleFactor":1, "mobile":false}), wait)?;
        (self.width, self.height) = (w, h);
        Ok(())
    }

    fn open(&mut self, url: &str, wait: Wait<'_>) -> Result<String, Error> {
        let nav = self.navigate(url, wait)?;
        let settled = self.settle(&nav, wait)?;
        let page = self.evaluate("[location.href, document.title]", wait)?;
        let (url, title) = (page[0].as_str().unwrap_or(url), page[1].as_str().unwrap_or_default());
        Ok(format!("{url}\n{title}{}", if settled { "" } else { "\nThe page did not settle in time." }))
    }

    pub(super) fn navigate(&mut self, url: &str, wait: Wait<'_>) -> Result<Value, Error> {
        self.events.loaded.clear();
        self.events.pending.clear();
        let nav = self.call("Page.navigate", json!({"url":url}), wait)?;
        if nav["isDownload"] == true {
            return Err(Error::Rejected("The page attempted a download. Browser downloads are not allowed.".into()));
        }
        if let Some(error) = nav["errorText"].as_str() {
            return Err(Error::Rejected(format!("Chromium could not open the page: {error}.")));
        }
        Ok(nav)
    }

    pub(super) fn settle(&mut self, nav: &Value, wait: Wait<'_>) -> Result<bool, Error> {
        let limit = Wait { until: wait.until.min(Instant::now() + SETTLE), ..wait };
        let loader = nav["loaderId"].as_str();
        loop {
            while loader.is_some_and(|id| !self.events.loaded.iter().any(|loaded| loaded == id)) || !self.events.pending.is_empty() {
                match self.process.cdp.receive(limit) {
                    Ok(event) => self.handle_event(event, limit)?,
                    Err(e) if e.kind() == io::ErrorKind::TimedOut => return Ok(false),
                    Err(why) => return Err(Error::Transport { why, sent: true }),
                }
            }
            let started = self.events.started;
            match self.evaluate(STABLE, limit) {
                Ok(_) if self.events.started == started => return Ok(true),
                Ok(_) => {} // A new request started during the quiet window.
                Err(Error::Transport { why, .. }) if why.kind() == io::ErrorKind::TimedOut => return Ok(false),
                Err(Error::Transport { why, .. }) => return Err(Error::Transport { why, sent: true }),
                Err(Error::Rejected(_)) => return Ok(false),
            }
        }
    }

    fn evaluate(&mut self, js: &str, wait: Wait<'_>) -> Result<Value, Error> {
        let mut reply = self.call("Runtime.evaluate", json!({"expression":js, "returnByValue":true, "awaitPromise":true}), wait)?;
        if let Some(ex) = reply.get("exceptionDetails") {
            let why = ex["exception"]["description"].as_str().or(ex["text"].as_str()).unwrap_or("JavaScript failed.");
            return Err(Error::Rejected(why.into()));
        }
        let result = &mut reply["result"];
        Ok(if result.get("value").is_some() { result["value"].take() } else { result["description"].as_str().unwrap_or("undefined").into() })
    }

    pub(super) fn call(&mut self, method: &str, params: Value, wait: Wait<'_>) -> Result<Value, Error> {
        self.call_in(true, method, params, wait)
    }

    fn call_in(&mut self, page: bool, method: &str, params: Value, wait: Wait<'_>) -> Result<Value, Error> {
        let session = self.session.as_str();
        let handler = Self::handle(session, &mut self.events, &mut self.guards);
        self.process.cdp.call_with_events(page.then_some(session), method, params, wait, handler)
    }

    fn handle_event(&mut self, event: Value, wait: Wait<'_>) -> Result<(), Error> {
        let handler = Self::handle(&self.session, &mut self.events, &mut self.guards);
        self.process.cdp.handle_event(event, wait, handler)
    }

    fn handle<'a>(session: &'a str, events: &'a mut Events, guards: &'a mut Guards) -> impl FnMut(Value) -> Option<EventCommand> + 'a {
        move |event| {
            let action = guards.keep(session, &event);
            events.keep(session, event);
            action
        }
    }
}

fn display(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), str::to_owned)
}

#[derive(Default)]
struct Events {
    console: VecDeque<String>,
    loaded: VecDeque<String>,
    pending: BTreeSet<String>,
    started: u64,
}

impl Events {
    fn keep(&mut self, session: &str, mut event: Value) {
        if event["sessionId"] != session {
            return;
        }
        let method = event["method"].take();
        let p = &mut event["params"];
        match method.as_str() {
            Some("Page.lifecycleEvent") if p["name"] == "load" => {
                if let Some(loader) = p["loaderId"].as_str() {
                    push(&mut self.loaded, loader.into());
                }
            }
            Some("Network.requestWillBeSent") => {
                if let Value::String(id) = p["requestId"].take() {
                    self.pending.insert(id);
                    self.started += 1;
                }
            }
            Some("Network.loadingFinished" | "Network.loadingFailed") => {
                if let Some(id) = p["requestId"].as_str() {
                    self.pending.remove(id);
                }
            }
            Some("Runtime.consoleAPICalled") => {
                let mut line = String::from(p["type"].as_str().unwrap_or("log"));
                if let Some(args) = p["args"].as_array() {
                    for v in args {
                        line.push(' ');
                        let text = display(v.get("value").unwrap_or(&v["description"]));
                        let left = 2048usize.saturating_sub(line.len());
                        if text.len() > left {
                            line.push_str(&text[..text.floor_char_boundary(left)]);
                            line.push_str("… [cut]");
                            break;
                        }
                        line.push_str(&text);
                    }
                }
                push(&mut self.console, line);
            }
            _ => {}
        }
    }
}

fn push(lines: &mut VecDeque<String>, line: String) {
    if lines.len() == 40 {
        lines.pop_front();
    }
    lines.push_back(line);
}
