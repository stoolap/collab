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

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::net::{Ipv4Addr, UdpSocket};
use std::path::Path;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use super::cdp::{Error, EventCommand, Wait};
use super::process::{Executable, Process};
use super::proxy::Proxy;
use super::{CheckFile, Image};

mod guards;
mod interaction;
mod screenshot;
mod site;
use guards::Guards;
use interaction::Interaction;
pub(super) use interaction::Target;
#[cfg(all(test, target_os = "linux"))]
pub(crate) use screenshot::assert_jpeg_reply;

const PROBE: &str = "collab-browser-check.invalid";
const SETTLE: Duration = Duration::from_secs(2);
const GUARD_WINDOW: Duration = Duration::from_millis(100);

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Step {
    Open { url: Option<String>, file: Option<String> },
    Eval { js: String },
    Console {},
    Set { width: Option<u32>, height: Option<u32>, theme: Option<Theme> },
    Read { target: Option<Target> },
    Click { target: Target },
    Type { target: Target, text: String },
    Key { key: String },
    Hover { target: Target },
    Shot { target: Option<Target>, full: Option<bool> },
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Theme {
    Light,
    Dark,
}

/// What `set` changes. It outlives the page: the next browser gets it too.
#[derive(Clone, Copy)]
pub(super) struct View {
    width: u32,
    height: u32,
    theme: Option<Theme>,
}

impl Default for View {
    fn default() -> Self {
        Self { width: 1280, height: 800, theme: None }
    }
}

impl Step {
    pub(super) fn name(&self) -> &'static str {
        match self {
            Self::Open { .. } => "open",
            Self::Eval { .. } => "eval",
            Self::Console {} => "console",
            Self::Set { .. } => "set",
            Self::Read { .. } => "read",
            Self::Click { .. } => "click",
            Self::Type { .. } => "type",
            Self::Key { .. } => "key",
            Self::Hover { .. } => "hover",
            Self::Shot { .. } => "shot",
        }
    }

    pub(super) fn has_numbered_target(&self) -> bool {
        matches!(
            self,
            Self::Read { target: Some(Target::Id(_)) }
                | Self::Click { target: Target::Id(_) }
                | Self::Type { target: Target::Id(_), .. }
                | Self::Hover { target: Target::Id(_) }
                | Self::Shot { target: Some(Target::Id(_)), .. }
        )
    }
}

pub(super) struct Page {
    process: Process,
    pub(super) proxy: Proxy,
    session: String,
    events: Events,
    guards: Guards,
    interaction: Interaction,
    view: View,
    /// The origin of the site start check. Empty in local mode.
    site_check: String,
    #[cfg(test)]
    pub(super) settle_time: Duration,
    #[cfg(test)]
    pub(super) webrtc_time: Duration,
}

impl Page {
    pub(super) fn start(exe: &Executable, tree: &Path, scratch: &Path, check_file: CheckFile, wait: Wait<'_>) -> Result<Self, String> {
        wait.check().map_err(|e| e.to_string())?;
        let proxy = Proxy::start(tree, scratch, Box::new(move |path| check_file(path))).map_err(|e| format!("Cannot start the browser proxy: {e}"))?;
        let process = exe.start(Some(proxy.address()), wait)?;
        Self::attach(process, proxy, wait)?.check_webrtc(exe, wait)
    }

    fn check_webrtc(mut self, exe: &Executable, wait: Wait<'_>) -> Result<Self, String> {
        #[cfg(test)]
        let before = Instant::now();
        exe.check_webrtc(self.process.product.clone(), wait, || self.probe_webrtc(wait))?;
        #[cfg(test)]
        {
            self.webrtc_time = before.elapsed();
        }
        Ok(self)
    }

    pub(super) fn attach(process: Process, proxy: Proxy, wait: Wait<'_>) -> Result<Self, String> {
        Self::attach_mode(process, proxy, wait, None)
    }

    pub(super) fn new(process: Process, proxy: Proxy, session: String, target: Value) -> Self {
        let guards = Guards::new(target, &process.product);
        Self {
            process,
            proxy,
            session,
            events: Events::default(),
            guards,
            interaction: Interaction::default(),
            view: View::default(),
            site_check: String::new(),
            #[cfg(test)]
            settle_time: Duration::ZERO,
            #[cfg(test)]
            webrtc_time: Duration::ZERO,
        }
    }

    fn attach_mode(mut process: Process, proxy: Proxy, wait: Wait<'_>, site_sandbox: Option<bool>) -> Result<Self, String> {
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
        let mut page = Self::new(process, proxy, session, target);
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
        // Chromium 159 and older silently ignore `mode` and then use legacy
        // interception. That cancels only `<input type=file>`, so there the
        // page must not have the browser-side pickers.
        let legacy = match page.call("Page.setInterceptFileChooserDialog", json!({"enabled":true, "mode":"invalid"}), wait) {
            Err(Error::Rejected(_)) => false,
            Err(error) => return Err(error.to_string()),
            Ok(_) => true,
        };
        if let Some(require_sandbox) = site_sandbox {
            page.check_site_page(require_sandbox, legacy, wait)?;
        } else if legacy && !page.lacks_pickers(wait).map_err(|e| e.to_string())? {
            return Err("Chromium does not support canceling browser file choosers. No page opened.".into());
        }
        let cancel = if legacy { json!({"enabled":true, "cancel":true}) } else { json!({"enabled":true, "mode":"cancel"}) };
        for (method, params) in [
            ("Page.setInterceptFileChooserDialog", cancel),
            ("Page.setLifecycleEventsEnabled", json!({"enabled": true})),
            ("Network.enable", json!({})),
            ("Runtime.enable", json!({})),
        ] {
            page.call(method, params, wait).map_err(|e| e.to_string())?;
        }
        page.metrics(page.view.width, page.view.height, wait).map_err(|e| e.to_string())?;
        Ok(page)
    }

    #[cfg(test)]
    pub(super) fn targets(&mut self, wait: Wait<'_>) -> usize {
        let reply = self.process.cdp.call(None, "Target.getTargets", json!({}), wait, |_| {}).unwrap();
        reply["targetInfos"].as_array().unwrap().iter().filter(|target| target["type"] == "page").count()
    }

    #[cfg(test)]
    pub(super) fn resumes_popups(&self) -> bool {
        self.guards.resume_popups
    }

    #[cfg(test)]
    pub(super) fn pid(&self) -> u32 {
        self.process.pid
    }

    /// Does not wait: the next call to the page gets the crash.
    #[cfg(test)]
    pub(super) fn crash(&mut self, wait: Wait<'_>) {
        self.process.cdp.send(Some(&self.session), "Page.crash", json!({}), wait).unwrap();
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
        let (mode, check) = if self.proxy.is_site() { ("site", format!("http://{PROBE}:80")) } else { ("local", format!("{PROBE}:80")) };
        if !self.proxy.take_blocked().iter().any(|(to, _)| *to == check) {
            let why = match &reply {
                Ok(nav) => nav["errorText"].as_str().unwrap_or("The proxy did not see the test request."),
                Err(error) => return Err(format!("Chromium did not use the {mode} proxy: {error}. No page opened.")),
            };
            return Err(format!("Chromium did not use the {mode} proxy: {why}. No page opened."));
        }
        self.call("Page.navigate", json!({"url": "about:blank"}), wait).map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Pages have the pickers only in a secure context, so `about:blank`
    /// cannot show whether Chromium turned them off.
    pub(super) fn lacks_pickers(&mut self, wait: Wait<'_>) -> Result<bool, Error> {
        let origin = self.proxy.file_origin().ok_or_else(|| Error::Rejected("The site browser has no file server.".into()))?;
        self.navigate(&origin, wait)?;
        let lacks =
            self.evaluate("isSecureContext && !['showOpenFilePicker', 'showSaveFilePicker', 'showDirectoryPicker'].some(name => name in window)", wait)?;
        self.navigate("about:blank", wait)?;
        Ok(lacks == true)
    }

    pub(super) fn probe_webrtc(&mut self, wait: Wait<'_>) -> Result<bool, String> {
        let socket = (|| {
            let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
            socket.set_nonblocking(true)?;
            Ok::<_, io::Error>(socket)
        })()
        .map_err(|e| format!("Cannot observe Chromium's WebRTC traffic: {e}"))?;
        let stun = socket.local_addr().map_err(|e| e.to_string())?;
        // Windows reports a packet that is longer than the buffer as an error.
        let attempted = || !matches!(socket.peek_from(&mut [0]), Err(e) if e.kind() == io::ErrorKind::WouldBlock);
        let stopped = || (wait.stopped)() || attempted();
        // Without a network, the first connection can wait for ever: Chromium
        // tells it nothing when its first list of networks comes late and is
        // empty (blink's ipc_network_manager.cc). A later connection makes
        // Chromium tell all of them. The first must still complete.
        let js = format!(
            "(async () => {{
                let udp = false;
                const all = [];
                const gather = async complete => {{
                    const pc = new RTCPeerConnection({{iceServers:[{{urls:'stun:{stun}'}}]}});
                    all.push(pc);
                    pc.onicecandidate = e => {{ if (e.candidate?.protocol === 'udp') udp = true; }};
                    pc.onicegatheringstatechange = () => {{ if (pc.iceGatheringState === 'complete') complete?.(); }};
                    pc.createDataChannel('check');
                    await pc.setLocalDescription(await pc.createOffer());
                }};
                const again = setInterval(() => gather(), 100);
                await new Promise((complete, failed) => gather(complete).catch(failed));
                clearInterval(again);
                all.forEach(pc => pc.close());
                return !udp;
            }})()"
        );
        let probe = Wait { stopped: &stopped, ..wait };
        // Chromium answers a navigation before it replaces the document, and
        // never answers a script that waits in the replaced one. So the check
        // loads its own page first.
        let mut check = || {
            let nav = self.navigate("about:blank", wait)?;
            if !self.wait_loaded(&nav, wait)? {
                return Err(Error::Rejected("The empty page did not load in time".into()));
            }
            self.evaluate(&js, probe)
        };
        let mut result = check();
        // On macOS the page can crash here: Chrome for Testing 149 did so in 3
        // of 163 starts. A navigation gives it a new process, and the whole
        // check runs again there, once.
        let crashed = result.as_ref().is_err_and(Error::page_crashed);
        if crashed {
            result = check();
        }
        if attempted() {
            return Ok(false);
        }
        let after = if crashed { " after a page crash" } else { "" };
        let clean = result.map_err(|e| format!("Cannot verify Chromium's WebRTC policy{after}: {e}. No page opened."))?;
        Ok(clean == true)
    }

    pub(super) fn step(&mut self, step: Step, wait: Wait<'_>) -> Result<(String, Option<Image>), Error> {
        let text = match step {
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
            Step::Read { target } => self.outline(target.as_ref(), wait),
            Step::Click { target } => self.act(interaction::Action::Click(target), wait),
            Step::Type { target, text } => self.act(interaction::Action::Type(target, text), wait),
            Step::Key { key } => self.act(interaction::Action::Key(key), wait),
            Step::Hover { target } => self.act(interaction::Action::Hover(target), wait),
            Step::Shot { target, full } => {
                let capture = self.capture(target.as_ref(), full.unwrap_or(false), wait)?;
                return Ok((capture.text, Some(capture.image)));
            }
            Step::Console {} => {
                // The runtime sends console events on this session. A round
                // trip reads the events still in the pipe before we answer.
                self.call("Runtime.getIsolateId", json!({}), wait)?;
                let text = self.events.console.drain(..).collect::<Vec<_>>().join("\n");
                Ok(if text.is_empty() { "No new console messages.".into() } else { text })
            }
            Step::Set { width, height, theme } => {
                let (w, h) = (width.unwrap_or(self.view.width), height.unwrap_or(self.view.height));
                if !(1..=4096).contains(&w) || !(1..=4096).contains(&h) {
                    return Err(Error::Rejected("Use a viewport width and height from 1 to 4096 pixels.".into()));
                }
                if width.is_some() || height.is_some() {
                    self.metrics(w, h, wait)?;
                }
                let mut text = format!("Viewport: {w} × {h}.");
                if let Some(theme) = theme {
                    let theme = self.theme(theme, wait)?;
                    text.push_str(&format!(" Theme: {theme}."));
                }
                Ok(text)
            }
        }?;
        Ok((text, None))
    }

    fn metrics(&mut self, w: u32, h: u32, wait: Wait<'_>) -> Result<(), Error> {
        self.call("Emulation.setDeviceMetricsOverride", json!({"width":w, "height":h, "deviceScaleFactor":1, "mobile":false}), wait)?;
        (self.view.width, self.view.height) = (w, h);
        Ok(())
    }

    fn theme(&mut self, theme: Theme, wait: Wait<'_>) -> Result<&'static str, Error> {
        let name = match theme {
            Theme::Light => "light",
            Theme::Dark => "dark",
        };
        self.call("Emulation.setEmulatedMedia", json!({"features": [{"name": "prefers-color-scheme", "value": name}]}), wait)?;
        self.view.theme = Some(theme);
        Ok(name)
    }

    pub(super) fn view(&self) -> View {
        self.view
    }

    /// Gives a new page the view of the one before it.
    pub(super) fn restore_view(&mut self, view: View, wait: Wait<'_>) -> Result<(), Error> {
        if (view.width, view.height) != (self.view.width, self.view.height) {
            self.metrics(view.width, view.height, wait)?;
        }
        if let Some(theme) = view.theme {
            self.theme(theme, wait)?;
        }
        Ok(())
    }

    fn open(&mut self, url: &str, wait: Wait<'_>) -> Result<String, Error> {
        self.interact("before", None, None, wait).map_err(interaction::before_send)?;
        self.events.reset_notices();
        let nav = self.navigate(url, wait)?;
        self.after_effect(&nav, wait)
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

    /// Waits until the document of `nav` is loaded and no request is open.
    /// Returns false if that takes longer than `limit`.
    fn wait_loaded(&mut self, nav: &Value, limit: Wait<'_>) -> Result<bool, Error> {
        let loader = nav["loaderId"].as_str();
        while loader.is_some_and(|id| !self.events.loaded.iter().any(|loaded| loaded == id)) || !self.events.pending.is_empty() {
            match self.process.cdp.receive(limit) {
                Ok(event) => self.handle_event(event, limit)?,
                Err(e) if e.kind() == io::ErrorKind::TimedOut => return Ok(false),
                Err(why) => return Err(Error::Transport { why, sent: true }),
            }
        }
        Ok(true)
    }

    /// Waits until `limit` for the page to load and stop changing. Returns the
    /// reason if it does not.
    pub(super) fn settle(&mut self, nav: &Value, limit: Wait<'_>) -> Result<Option<String>, Error> {
        loop {
            if !self.wait_loaded(nav, limit)? {
                return Ok(Some(self.unsettled()));
            }
            let started = self.events.started;
            match self.interact("stable", None, None, limit) {
                Ok(quiet) if quiet == false && self.events.pending.is_empty() => return Ok(Some("The page keeps changing.".into())),
                Ok(_) if self.events.started == started => return Ok(None),
                Ok(_) => {} // A new request started during the quiet window.
                Err(Error::Transport { why, .. }) if why.kind() == io::ErrorKind::TimedOut => return Ok(Some(self.unsettled())),
                Err(Error::Transport { why, .. }) => return Err(Error::Transport { why, sent: true }),
                Err(Error::Rejected(_)) => return Ok(Some(self.unsettled())),
            }
        }
    }

    fn unsettled(&self) -> String {
        match self.events.pending.len() {
            0 => "The page did not settle in time.".into(),
            1 => "Still loading: 1 request.".into(),
            n => format!("Still loading: {n} requests."),
        }
    }

    fn evaluate(&mut self, js: &str, wait: Wait<'_>) -> Result<Value, Error> {
        evaluate_reply(self.call("Runtime.evaluate", json!({"expression":js, "returnByValue":true, "awaitPromise":true}), wait)?)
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
        self.process.cdp.handle_event(&self.session, event, wait, handler)
    }

    fn handle<'a>(session: &'a str, events: &'a mut Events, guards: &'a mut Guards) -> impl FnMut(Value) -> Option<EventCommand> + 'a {
        move |event| {
            let action = guards.keep(session, &event);
            events.keep(session, event);
            action
        }
    }
}

fn evaluate_reply(mut reply: Value) -> Result<Value, Error> {
    if let Some(ex) = reply.get("exceptionDetails") {
        let why = ex["exception"]["description"].as_str().or(ex["text"].as_str()).unwrap_or("JavaScript failed.");
        return Err(Error::Rejected(why.into()));
    }
    let result = &mut reply["result"];
    Ok(if result.get("value").is_some() { result["value"].take() } else { result["description"].as_str().unwrap_or("undefined").into() })
}

fn display(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), str::to_owned)
}

#[derive(Default)]
struct Events {
    console: VecDeque<String>,
    console_errors: VecDeque<String>,
    failed_requests: VecDeque<String>,
    contexts: BTreeMap<u64, String>,
    loaded: VecDeque<String>,
    pending: BTreeMap<String, String>,
    started: u64,
}

impl Events {
    fn reset_notices(&mut self) {
        self.console_errors.clear();
        self.failed_requests.clear();
    }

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
                    let url = match p.get_mut("request").and_then(|r| r.get_mut("url")).map(Value::take) {
                        Some(Value::String(url)) => url,
                        _ => String::new(),
                    };
                    self.pending.insert(id, url);
                    self.started += 1;
                }
            }
            Some("Network.loadingFinished" | "Network.loadingFailed") => {
                if let Some(id) = p["requestId"].as_str()
                    && let Some(url) = self.pending.remove(id)
                    && method == "Network.loadingFailed"
                {
                    let why = p["errorText"].as_str().unwrap_or("Chromium did not give a reason");
                    push(&mut self.failed_requests, format!("Failed request: {}: {}", short(&url), short(why)));
                }
            }
            Some("Network.responseReceived") => {
                let response = &p["response"];
                if let Some(status) = response["status"].as_u64().filter(|status| *status >= 400)
                    && let Some(url) = response["url"].as_str()
                {
                    push(&mut self.failed_requests, format!("Failed request: {}: HTTP {status}", short(url)));
                }
            }
            Some("Runtime.executionContextCreated") => {
                let c = &p["context"];
                if c["name"] == interaction::WORLD
                    && let (Some(id), Some(unique)) = (c["id"].as_u64(), c["uniqueId"].as_str())
                {
                    self.contexts.insert(id, unique.into());
                }
            }
            Some("Runtime.executionContextsCleared") => self.contexts.clear(),
            Some("Runtime.executionContextDestroyed") => {
                if let Some(id) = p["executionContextId"].as_u64() {
                    self.contexts.remove(&id);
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
                if p["type"] == "error" {
                    push(&mut self.console_errors, format!("Console: {line}"));
                }
                push(&mut self.console, line);
            }
            Some("Runtime.exceptionThrown") => {
                let d = &p["exceptionDetails"];
                let why = d["exception"]["description"].as_str().or(d["text"].as_str()).unwrap_or("JavaScript failed.");
                push(&mut self.console_errors, format!("Console: {}", short(why)));
            }
            _ => {}
        }
    }
}

fn short(text: &str) -> String {
    text[..text.floor_char_boundary(384)].replace(['\r', '\n'], " ")
}

fn push(lines: &mut VecDeque<String>, line: String) {
    if lines.len() == 40 {
        lines.pop_front();
    }
    lines.push_back(line);
}
