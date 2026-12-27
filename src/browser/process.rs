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

use std::env;
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, TryLockError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;

use super::cdp::{Cdp, Wait};
use crate::mcp::stdio::Killer;
use crate::platform::{capture::Capture, files};

const NAMES: &[&str] =
    &["chromium", "chromium-browser", "google-chrome", "google-chrome-stable", "microsoft-edge", "microsoft-edge-stable", "chrome-headless-shell"];
const WEBRTC: &str = "--force-webrtc-ip-handling-policy=disable_non_proxied_udp";
pub(super) const FLAGS: &[&str] = &[
    "--headless=new",
    "--remote-debugging-pipe",
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-background-networking",
    "--disable-component-update",
    "--disable-crashpad-for-testing",
    "--disable-quic",
    WEBRTC,
    "--host-resolver-rules=MAP * ^NOTFOUND, EXCLUDE 127.0.0.1",
];

pub(super) struct Executable {
    path: PathBuf,
    no_sandbox: AtomicBool,
    webrtc: Mutex<Option<(String, bool)>>,
}

impl Executable {
    pub(super) fn installed() -> Option<&'static Self> {
        Self::installed_for(&|| false)
    }

    pub(super) fn installed_for(stopped: &dyn Fn() -> bool) -> Option<&'static Self> {
        static FOUND: OnceLock<Option<Executable>> = OnceLock::new();
        if FOUND.get().is_none() {
            let found = find(stopped).map(Self::new);
            if stopped() {
                return None;
            }
            let _ = FOUND.set(found);
        }
        FOUND.get()?.as_ref()
    }

    pub(super) fn new(path: PathBuf) -> Self {
        Self { path, no_sandbox: AtomicBool::new(false), webrtc: Mutex::new(None) }
    }

    pub(super) fn check_webrtc(&self, version: String, wait: Wait<'_>, probe: impl FnOnce() -> Result<bool, String>) -> Result<(), String> {
        let mut checked = loop {
            wait.check().map_err(|e| e.to_string())?;
            match self.webrtc.try_lock() {
                Ok(lock) => break lock,
                Err(TryLockError::Poisoned(e)) => break e.into_inner(),
                Err(TryLockError::WouldBlock) => std::thread::park_timeout(Duration::from_millis(10)),
            }
        };
        let safe = match &*checked {
            Some((seen, safe)) if *seen == version => *safe,
            _ => {
                let safe = probe()?;
                *checked = Some((version, safe));
                safe
            }
        };
        if !safe {
            return Err("Chromium did not block direct WebRTC UDP. No page opened.".into());
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn repeat_webrtc_check(&self) {
        *self.webrtc.lock().unwrap() = None;
    }

    pub(super) fn start(&self, proxy: Option<SocketAddr>, wait: Wait<'_>) -> Result<Process, String> {
        self.start_with(proxy, wait, FLAGS.iter().copied())
    }

    pub(super) fn start_with<'a>(&self, proxy: Option<SocketAddr>, wait: Wait<'_>, flags: impl Iterator<Item = &'a str> + Clone) -> Result<Process, String> {
        let sandbox = !self.no_sandbox.load(Ordering::Acquire);
        match Process::start(self, proxy, wait, sandbox, flags.clone()) {
            Err(failure) if sandbox && failure.sandbox_failed => {
                wait.check().map_err(|e| e.to_string())?;
                self.no_sandbox.store(true, Ordering::Release);
                Process::start(self, proxy, wait, false, flags).map_err(|e| e.why)
            }
            result => result.map_err(|e| e.why),
        }
    }
}

fn find(stopped: &dyn Fn() -> bool) -> Option<PathBuf> {
    if let Some(path) = env::var_os("COLLAB_BROWSER") {
        return executable(PathBuf::from(path), stopped);
    }
    let path = env::var_os("PATH").unwrap_or_default();
    for dir in env::split_paths(&path).chain([PathBuf::from("/usr/bin"), PathBuf::from("/usr/local/bin")]) {
        if let Some(path) = NAMES.iter().find_map(|name| executable(dir.join(name), stopped)) {
            return Some(path);
        }
    }
    for path in ["/opt/google/chrome/chrome", "/opt/microsoft/msedge/msedge", "/snap/bin/chromium"] {
        if let Some(path) = executable(PathBuf::from(path), stopped) {
            return Some(path);
        }
    }
    let cache = env::var_os("XDG_CACHE_HOME").map(PathBuf::from).or_else(|| env::home_dir().map(|p| p.join(".cache")))?;
    playwright(&cache.join("ms-playwright"), stopped)
}

fn executable(path: PathBuf, stopped: &dyn Fn() -> bool) -> Option<PathBuf> {
    if stopped() || !files::runnable(&path) {
        return None;
    }
    let path = std::path::absolute(path).ok()?;
    let until = Instant::now() + Duration::from_secs(1);
    let mut cmd = Command::new(&path);
    cmd.arg("--version").stdin(Stdio::null()).stderr(Stdio::null());
    let (output, status) =
        crate::platform::proc::run_command_capped(&mut cmd, &|| stopped() || Instant::now() >= until, Duration::from_millis(5), 256).ok()??;
    let version = std::str::from_utf8(&output.kept).ok()?;
    (status.success() && ["Chromium ", "Google Chrome ", "Microsoft Edge "].iter().any(|brand| version.starts_with(brand))).then_some(path)
}

fn playwright(cache: &Path, stopped: &dyn Fn() -> bool) -> Option<PathBuf> {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "linux64",
        "aarch64" => "linux-arm64",
        _ => return None,
    };
    let mut browsers = cache
        .read_dir()
        .ok()?
        .take_while(|_| !stopped())
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name();
            let (family, build) = name.to_str()?.rsplit_once('-')?;
            let (file, full) = match family {
                "chromium" => (format!("chrome-{arch}/chrome"), true),
                "chromium_headless_shell" => (format!("chrome-headless-shell-{arch}/chrome-headless-shell"), false),
                _ => return None,
            };
            let revision = build.parse::<u32>().ok()?;
            Some(((revision, full), entry.path().join(file)))
        })
        .collect::<Vec<_>>();
    browsers.sort_unstable_by_key(|(rank, _)| std::cmp::Reverse(*rank));
    browsers.into_iter().find_map(|(_, path)| executable(path, stopped))
}

pub(super) struct Process {
    pub(super) cdp: Cdp,
    pub(super) product: String,
    killer: Killer,
    stderr: Option<Capture>,
    // Drop the profile only after the process ends.
    _profile: TempDir,
    #[cfg(test)]
    pub(super) pid: u32,
}

struct Failure {
    why: String,
    sandbox_failed: bool,
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self { why: format!("Cannot start Chromium: {error}"), sandbox_failed: false }
    }
}

impl Process {
    fn start<'a>(
        exe: &Executable,
        proxy: Option<SocketAddr>,
        wait: Wait<'_>,
        sandbox: bool,
        flags: impl Iterator<Item = &'a str> + Clone,
    ) -> Result<Self, Failure> {
        wait.check()?;
        let profile = files::private_temp_dir().prefix("collab-browser-").tempdir()?;
        // DoH uses LOAD_BYPASS_PROXY. Chromium uses this Local State setting;
        // the standalone Headless Shell's network service defaults to off.
        std::fs::write(profile.path().join("Local State"), br#"{"dns_over_https":{"mode":"off"}}"#)?;
        // Full Chromium gets the WebRTC policy from the profile, not the
        // force-policy switch alone (chrome/browser/renderer_preferences_util.cc).
        if flags.clone().any(|flag| flag == WEBRTC) {
            let default = profile.path().join("Default");
            std::fs::create_dir(&default)?;
            std::fs::write(default.join("Preferences"), br#"{"webrtc":{"ip_handling_policy":"disable_non_proxied_udp"}}"#)?;
        }
        let mut dir = std::ffi::OsString::from("--user-data-dir=");
        dir.push(profile.path());
        let mut cmd = Command::new(&exe.path);
        cmd.args(flags).arg(dir).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        if let Some(proxy) = proxy {
            cmd.arg(format!("--proxy-server=http://{proxy}")).arg("--proxy-bypass-list=<-loopback>");
        } else {
            cmd.arg("--no-proxy-server");
        }
        if !sandbox {
            cmd.arg("--no-sandbox");
        }
        cmd.arg("about:blank");
        wait.check()?;
        let (cdp, mut child) = Cdp::spawn(cmd)?;
        #[cfg(test)]
        let pid = child.id();
        let stderr = child.stderr.take();
        let mut process = Self {
            cdp,
            product: String::new(),
            killer: Killer::new(child),
            stderr: None,
            _profile: profile,
            #[cfg(test)]
            pid,
        };
        process.stderr = stderr.map(|pipe| Capture::start(pipe, 8192)).transpose()?;
        match process.cdp.call(None, "Browser.getVersion", json!({}), wait, |_| {}) {
            Ok(mut reply) => match reply["product"].take() {
                Value::String(product) if chromium(&product) => {
                    process.product = product;
                    Ok(process)
                }
                _ => Err(Failure { why: "The executable did not identify itself as Chromium.".into(), sandbox_failed: false }),
            },
            Err(error) => {
                let out = process.end();
                let sandbox_failed =
                    ["No usable sandbox", "The SUID sandbox helper binary", "Running as root without --no-sandbox", "Failed to move to new namespace"]
                        .iter()
                        .any(|why| out.contains(why));
                let mut why = format!("Cannot start Chromium: {error}");
                if let Some(line) = out.lines().find(|line| line.contains("FATAL")) {
                    why.push(' ');
                    why.push_str(line);
                }
                Err(Failure { why, sandbox_failed })
            }
        }
    }

    fn end(&mut self) -> String {
        self.killer.kill();
        self.stderr.take().and_then(|reader| reader.finish().ok()).map_or_else(String::new, |out| String::from_utf8_lossy(&out.kept).into_owned())
    }

    #[cfg(test)]
    pub(super) fn profile(&self) -> &Path {
        self._profile.path()
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.end();
    }
}

fn chromium(product: &str) -> bool {
    ["Chrome/", "Chromium/", "HeadlessChrome/", "Edg/"].iter().any(|prefix| product.starts_with(prefix))
}
