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
use std::sync::{Arc, Mutex, PoisonError, TryLockError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;

use super::cdp::{Cdp, Wait};
mod site_args;
use crate::mcp::stdio::Killer;
use crate::platform::{browser, capture::Capture, files};

#[cfg(unix)]
const NAMES: &[&str] =
    &["chromium", "chromium-browser", "google-chrome", "google-chrome-stable", "microsoft-edge", "microsoft-edge-stable", "chrome-headless-shell"];
pub(super) const WEBRTC: &str = "--force-webrtc-ip-handling-policy=disable_non_proxied_udp";
pub(super) const PICKERS: &str = "--disable-blink-features=FileSystemAccessLocal";
/// Requests that Chromium makes itself. In a step result, each would look
/// like one that the page made. In order: the time, form predictions, a
/// connection to the search engine, its AI mode, in 159 the spelling
/// dictionary, which the profile turns off too, and in Google Chrome the key
/// for live Safe Browsing lookups. Then those of Microsoft Edge, found by
/// trying the names in 159: its experiments, an offer beside a password field,
/// and the shopping settings. An unknown name is ignored, but a second
/// `--disable-features` replaces the first.
pub(super) const OWN_REQUESTS: &str = "--disable-features=NetworkTimeServiceQuerying,AutofillServerCommunication,PreconnectToSearch,AimEnabled,OnDemandSpellcheckInitialization,SafeBrowsingHashPrefixRealTimeLookups,msUXConfigService,msEdgePasswordIris,msEdgeShoppingCohorts";
/// Before 156, Chrome registers each profile for messages about company
/// policies, also when no company manages it. The first step is a request to
/// `android.clients.google.com` 2 to 3 seconds after the start, and no feature
/// turns it off. With this address the step fails without a connection.
pub(super) const CHECK_IN: &str = "--gcm-checkin-url=data:,";
/// Google Chrome asks `optimizationguide-pa.googleapis.com` for its on-device
/// prediction models 10 seconds after the start. No feature turns it off.
pub(super) const MODELS: &str = "--disable-optimization-guide-model-downloads-for-benchmarking";
pub(super) const SITE_SANDBOX: &str = "Chromium's sandbox does not work on this system. Sites stay closed; local pages work.";
const SITE_SANDBOX_HELP: &str = "Ask the person to install Google Chrome or Chromium and open the site again, or to restart Collab with COLLAB_BROWSER set to a browser whose sandbox works.";
const INSIDE_SANDBOX: &str = "Collab runs inside a sandbox, so it cannot check Chromium's sandbox. Sites stay closed; local pages work.";
pub(super) const FLAGS: &[&str] = &[
    "--headless=new",
    "--remote-debugging-pipe",
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-background-networking",
    "--disable-component-update",
    // On Linux, a Chromium with debug checks ends each child process that has
    // no crash handler, so there the handler runs and writes to the profile.
    #[cfg(not(target_os = "linux"))]
    "--disable-crashpad-for-testing",
    "--disable-quic",
    // Chromium 159 and older cannot cancel the pickers that a page opens
    // with `showOpenFilePicker` and its siblings.
    PICKERS,
    OWN_REQUESTS,
    CHECK_IN,
    MODELS,
    // Google Chrome asks Google at each start which accounts are signed in.
    // From 159 on, this keeps it from asking while the profile has no Google
    // cookie.
    "--enable-features=SkipListAccountsWithoutGaiaCookies",
    // Without this, Chrome can ask the person for their Keychain.
    #[cfg(target_os = "macos")]
    "--use-mock-keychain",
    WEBRTC,
    "--host-resolver-rules=MAP * ^NOTFOUND, EXCLUDE 127.0.0.1",
];

pub(super) struct Executable {
    path: PathBuf,
    search_again: AtomicBool,
    no_sandbox: AtomicBool,
    webrtc: Mutex<Option<(String, bool)>>,
    #[cfg(test)]
    left_out: Option<&'static str>,
}

impl Executable {
    /// A test keeps its browser until its process ends.
    #[cfg(test)]
    pub(super) fn installed() -> Option<&'static Self> {
        Self::installed_for(&|| false).map(|exe| &**Box::leak(Box::new(exe)))
    }

    pub(super) fn installed_for(stopped: &dyn Fn() -> bool) -> Option<Arc<Self>> {
        static FOUND: Mutex<Option<Arc<Executable>>> = Mutex::new(None);
        Self::known_or(&FOUND, stopped, || find(stopped))
    }

    /// The browser in `found`. Without one, or after a sandbox refusal, it
    /// searches: the person can install a browser while Collab runs.
    fn known_or(found: &Mutex<Option<Arc<Self>>>, stopped: &dyn Fn() -> bool, find: impl FnOnce() -> Option<PathBuf>) -> Option<Arc<Self>> {
        let known = found.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if known.as_ref().is_some_and(|exe| !exe.search_again.load(Ordering::Acquire)) {
            return known;
        }
        // The search runs programs, so it does not hold the lock.
        let path = find();
        if stopped() {
            return None;
        }
        let mut found = found.lock().unwrap_or_else(PoisonError::into_inner);
        match (path, &*found) {
            (Some(path), Some(exe)) if exe.path == path => exe.search_again.store(false, Ordering::Release),
            (path, _) => *found = path.map(|path| Arc::new(Self::new(path))),
        }
        found.clone()
    }

    /// Why no site opens with this browser. The next call searches again.
    pub(super) fn sandbox_refused(&self) -> String {
        self.search_again.store(true, Ordering::Release);
        format!("{SITE_SANDBOX} Collab tried {}. {SITE_SANDBOX_HELP}", self.path.display())
    }

    pub(super) fn new(path: PathBuf) -> Self {
        Self {
            path,
            search_again: AtomicBool::new(false),
            no_sandbox: AtomicBool::new(false),
            webrtc: Mutex::new(None),
            #[cfg(test)]
            left_out: None,
        }
    }

    /// The same browser, but each start leaves out `flag`.
    #[cfg(test)]
    pub(super) fn without(&self, flag: &'static str) -> Self {
        Self { left_out: Some(flag), ..Self::new(self.path.clone()) }
    }

    #[cfg(not(test))]
    fn flags(&self) -> impl Iterator<Item = &'static str> + Clone {
        FLAGS.iter().copied()
    }

    #[cfg(test)]
    fn flags(&self) -> impl Iterator<Item = &'static str> + Clone {
        FLAGS.iter().copied().filter(|flag| Some(*flag) != self.left_out)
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
        self.start_with(proxy, wait, self.flags())
    }

    pub(super) fn start_site(&self, proxy: SocketAddr, wait: Wait<'_>, #[cfg(test)] allow_without_sandbox: bool) -> Result<Process, String> {
        if !browser::SITE_SUPPORTED {
            return Err(SITE_SANDBOX.into());
        }
        if browser::inside_a_sandbox(std::process::id()) {
            return Err(INSIDE_SANDBOX.into());
        }
        #[cfg(not(test))]
        let allow_without_sandbox = false;
        Process::start(self, Some(proxy), wait, !allow_without_sandbox, true, self.flags())
            .map_err(|failure| if failure.sandbox_failed { SITE_SANDBOX.into() } else { failure.why })
    }

    pub(super) fn start_with<'a>(&self, proxy: Option<SocketAddr>, wait: Wait<'_>, flags: impl Iterator<Item = &'a str> + Clone) -> Result<Process, String> {
        let sandbox = !self.no_sandbox.load(Ordering::Acquire);
        match Process::start(self, proxy, wait, sandbox, false, flags.clone()) {
            Err(failure) if sandbox && failure.sandbox_failed => {
                wait.check().map_err(|e| e.to_string())?;
                self.no_sandbox.store(true, Ordering::Release);
                Process::start(self, proxy, wait, false, false, flags).map_err(|e| e.why)
            }
            result => result.map_err(|e| e.why),
        }
    }
}

fn find(stopped: &dyn Fn() -> bool) -> Option<PathBuf> {
    if let Some(path) = env::var_os("COLLAB_BROWSER") {
        return executable(PathBuf::from(path), stopped);
    }
    installed().find_map(|path| executable(path, stopped)).or_else(|| playwright(&cache()?.join("ms-playwright"), stopped))
}

/// Where a browser's own installer or a package puts it.
#[cfg(unix)]
fn installed() -> impl Iterator<Item = PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    let dirs = env::split_paths(&path).chain(["/usr/bin", "/usr/local/bin"].map(PathBuf::from)).collect::<Vec<_>>();
    let named = dirs.into_iter().flat_map(|dir| NAMES.iter().map(move |name| dir.join(name)));
    #[cfg(not(target_os = "macos"))]
    return named.chain(["/opt/google/chrome/chrome", "/opt/microsoft/msedge/msedge", "/snap/bin/chromium"].map(PathBuf::from));
    #[cfg(target_os = "macos")]
    named.chain(
        [Some("/Applications".into()), env::home_dir().map(|home| home.join("Applications"))]
            .into_iter()
            .flatten()
            .flat_map(|dir| ["Chromium", "Google Chrome", "Microsoft Edge"].map(|name| dir.join(format!("{name}.app/Contents/MacOS/{name}")))),
    )
}

/// Each place of Chrome comes before Edge, which Windows always has.
#[cfg(windows)]
pub(super) fn installed() -> impl Iterator<Item = PathBuf> {
    [r"Google\Chrome\Application\chrome.exe", r"Microsoft\Edge\Application\msedge.exe"]
        .into_iter()
        .flat_map(|file| ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"].into_iter().filter_map(env::var_os).map(move |dir| Path::new(&dir).join(file)))
}

fn cache() -> Option<PathBuf> {
    if cfg!(windows) {
        env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        env::home_dir().map(|home| home.join("Library/Caches"))
    } else {
        env::var_os("XDG_CACHE_HOME").map(PathBuf::from).or_else(|| env::home_dir().map(|home| home.join(".cache")))
    }
}

/// Chrome on Windows prints no version: `--version` can open a window in
/// the person's profile. `Browser.getVersion` checks the brand at the start.
#[cfg(windows)]
fn executable(path: PathBuf, stopped: &dyn Fn() -> bool) -> Option<PathBuf> {
    if stopped() || !files::runnable(&path) || profile_policy() {
        return None;
    }
    std::path::absolute(path).ok()
}

/// Whether a policy names the profile folder. It wins over `--user-data-dir`,
/// so Chromium would open the person's profile.
#[cfg(windows)]
fn profile_policy() -> bool {
    use windows_registry::{CURRENT_USER, LOCAL_MACHINE};
    [r"Software\Policies\Google\Chrome", r"Software\Policies\Microsoft\Edge", r"Software\Policies\Chromium"]
        .iter()
        .any(|key| [LOCAL_MACHINE, CURRENT_USER].iter().any(|root| root.open(key).is_ok_and(|key| key.get_string("UserDataDir").is_ok())))
}

#[cfg(unix)]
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
    let (system, full, shell) = match (env::consts::OS, env::consts::ARCH) {
        ("linux", "x86_64") => ("linux64", "chrome", "chrome-headless-shell"),
        ("linux", "aarch64") => ("linux-arm64", "chrome", "chrome-headless-shell"),
        ("macos", arch) => {
            let system = if arch == "aarch64" { "mac-arm64" } else { "mac-x64" };
            (system, "Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing", "chrome-headless-shell")
        }
        // Playwright has no Arm build for Windows. Windows runs this one.
        ("windows", _) => ("win64", "chrome.exe", "chrome-headless-shell.exe"),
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
                "chromium" => (format!("chrome-{system}/{full}"), true),
                "chromium_headless_shell" => (format!("chrome-headless-shell-{system}/{shell}"), false),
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
        site: bool,
        flags: impl Iterator<Item = &'a str> + Clone,
    ) -> Result<Self, Failure> {
        wait.check()?;
        if flags.clone().any(|flag| flag.contains("user-data-dir")) {
            return Err(Failure { why: "Chromium can only use a new profile that Collab makes.".into(), sandbox_failed: false });
        }
        let profile = files::private_temp_dir().prefix("collab-browser-").tempdir()?;
        // DoH uses LOAD_BYPASS_PROXY. Chromium uses this Local State setting;
        // the standalone Headless Shell's network service defaults to off.
        // With a new profile on Windows, Chromium tries to sign in to the
        // person's account with an empty password (password_manager_util_win.cc).
        // Some starts in a short time lock the account. Chromium does not try
        // when the state has a check that is newer than the password.
        let mut state = json!({
            "dns_over_https": {"mode": "off"},
            "password_manager": {"os_password_last_changed": i64::MAX.to_string()}
        });
        if site {
            state["auth"] = json!({"schemes": ""});
        }
        std::fs::write(profile.path().join("Local State"), state.to_string())?;
        // Full Chromium gets the WebRTC policy from the profile, not the
        // force-policy switch alone (chrome/browser/renderer_preferences_util.cc).
        let mut prefs = json!({});
        if flags.clone().any(|flag| flag == WEBRTC) {
            prefs["webrtc"] = json!({"ip_handling_policy":"disable_non_proxied_udp"});
        }
        if flags.clone().any(|flag| flag == OWN_REQUESTS) {
            // The other three are Edge's: it sends typed text to a service
            // that predicts the next words, and asks which sites are shops
            // and, on Windows, whether each address is safe.
            prefs["browser"] = json!({"enable_spellchecking":false, "enable_text_prediction_v2":false});
            prefs["edge_shopping_assistant_enabled"] = json!(false);
            prefs["smartscreen"] = json!({"enabled":false});
        }
        let default = profile.path().join("Default");
        std::fs::create_dir(&default)?;
        std::fs::write(default.join("Preferences"), prefs.to_string())?;
        let mut dir = std::ffi::OsString::from("--user-data-dir=");
        dir.push(profile.path());
        let mut cmd = Command::new(&exe.path);
        cmd.args(flags).arg(dir).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        // The default is a folder of the person's own browser. The handler does
        // not use the proxy. A company policy can make Google Chrome send its
        // crash reports, but not when it runs unattended, as the second name says.
        #[cfg(target_os = "linux")]
        cmd.env("BREAKPAD_DUMP_LOCATION", profile.path().join("Crash Reports")).env("CHROME_HEADLESS", "1");
        if site {
            // HTTPS proxy tunnels must not pool connections across origins.
            cmd.args(["--disable-http2", "--enable-automation"]);
        }
        if let Some(proxy) = proxy {
            cmd.arg(format!("--proxy-server=http://{proxy}")).arg("--proxy-bypass-list=<-loopback>");
        } else {
            cmd.arg("--no-proxy-server");
        }
        if !sandbox {
            cmd.arg("--no-sandbox");
        }
        cmd.arg("about:blank");
        let site_args = site.then(|| cmd.get_args().map(std::ffi::OsStr::to_owned).collect::<Vec<_>>());
        wait.check()?;
        let (cdp, mut child) = Cdp::spawn(cmd)?;
        let pid = child.id();
        let stderr = child.stderr.take();
        let mut process = Self { cdp, product: String::new(), killer: Killer::new(child), stderr: None, _profile: profile, pid };
        process.stderr = stderr.map(|pipe| Capture::start(pipe, 8192)).transpose()?;
        match process.cdp.call(None, "Browser.getVersion", json!({}), wait, |_| {}) {
            Ok(mut reply) => match reply["product"].take() {
                Value::String(product) if chromium(&product) => {
                    if let Some(args) = site_args {
                        site_args::check(&mut process.cdp, &args, wait).map_err(|why| Failure { why, sandbox_failed: false })?;
                    }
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

    pub(super) fn profile(&self) -> &Path {
        self._profile.path()
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.end();
        browser::remove_socket_folder(self._profile.path(), &env::temp_dir());
        // Windows keeps a file until the last ended process lets it go.
        #[cfg(windows)]
        {
            let until = Instant::now() + Duration::from_secs(3);
            while std::fs::remove_dir_all(self._profile.path()).is_err_and(|e| e.kind() != io::ErrorKind::NotFound) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

fn chromium(product: &str) -> bool {
    ["Chrome/", "Chromium/", "HeadlessChrome/", "Edg/"].iter().any(|prefix| product.starts_with(prefix))
}

#[test]
fn browser_search_runs_again_after_no_result_or_a_sandbox_refusal() {
    let found = Mutex::new(None);
    let search = |result: Option<&str>| Executable::known_or(&found, &|| false, || result.map(PathBuf::from));
    let known = || Executable::known_or(&found, &|| false, || panic!("searched for a known browser"));
    assert!(search(None).is_none());
    let first = search(Some("first")).unwrap();
    assert!(Arc::ptr_eq(&known().unwrap(), &first));

    let why = first.sandbox_refused();
    assert!(why.starts_with(SITE_SANDBOX) && why.contains("Collab tried first.") && why.contains("COLLAB_BROWSER"), "{why}");
    // A stopped search decides nothing.
    assert!(Executable::known_or(&found, &|| true, || None).is_none());
    // The same browser again: one search for each refusal.
    assert!(Arc::ptr_eq(&search(Some("first")).unwrap(), &first));
    assert!(Arc::ptr_eq(&known().unwrap(), &first));

    // The refused browser was removed, then another one was installed.
    first.sandbox_refused();
    assert!(search(None).is_none());
    let second = search(Some("second")).unwrap();
    assert_eq!(second.path, Path::new("second"));
    assert!(Arc::ptr_eq(&known().unwrap(), &second));

    // A replaced browser goes with its last call.
    second.sandbox_refused();
    search(Some("third")).unwrap();
    let replaced = Arc::downgrade(&second);
    drop(second);
    assert!(replaced.upgrade().is_none());
}

/// It runs itself again in a sandbox. No browser starts there.
#[cfg(all(test, target_os = "macos"))]
#[test]
fn browser_site_stays_closed_when_collab_is_in_a_sandbox() {
    const CHILD: &str = "COLLAB_TEST_IN_SANDBOX";
    if env::var_os(CHILD).is_some() {
        assert!(browser::inside_a_sandbox(std::process::id()));
        let wait = Wait { until: Instant::now() + Duration::from_secs(8), stopped: &|| false };
        let started = Executable::new("/usr/bin/false".into()).start_site(([127, 0, 0, 1], 1).into(), wait, false);
        assert_eq!(started.err().as_deref(), Some(INSIDE_SANDBOX));
        println!("refused in the sandbox");
        return;
    }
    let output = Command::new("/usr/bin/sandbox-exec")
        .args(["-p", "(version 1)(allow default)(deny nvram*)"])
        .arg(env::current_exe().unwrap())
        .args(["--exact", "browser::process::browser_site_stays_closed_when_collab_is_in_a_sandbox", "--nocapture"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(output.status.success() && String::from_utf8_lossy(&output.stdout).contains("refused in the sandbox"), "{output:?}");
}

/// A browser end that takes one `method` call, gives `reply` and ends.
#[cfg(all(test, unix))]
pub(super) fn fake_reply(method: &str, mut reply: Value) -> (Cdp, std::process::Child) {
    reply["id"] = 1.into();
    let mut cmd = Command::new("bash");
    cmd.args(["-c", r#"IFS= read -r -d '' request <&3; [[ $request == *"$1"* ]] && printf '%s\0' "$2" >&4"#, "fake", method]).arg(reply.to_string());
    Cdp::spawn(cmd).unwrap()
}

/// A script in `dir` that runs `before`, then becomes the browser with `flags`.
#[cfg(all(test, unix))]
pub(super) fn launcher(exe: &Executable, dir: &Path, before: &str, flags: &str) -> Executable {
    use std::os::unix::fs::PermissionsExt;
    let launcher = dir.join("launch");
    // On macOS Chromium finds its framework from its own path, not from a link.
    let path = exe.path.to_str().unwrap().replace('\'', r"'\''");
    std::fs::write(&launcher, format!("#!/bin/sh\n{before}\nexec '{path}' {flags} \"$@\"\n")).unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700)).unwrap();
    Executable::new(launcher)
}

#[cfg(all(test, unix))]
#[test]
fn browser_site_refuses_a_launcher_that_adds_no_sandbox() {
    let Some(exe) = Executable::installed() else { return };
    let root = tempfile::tempdir().unwrap();
    let exe = launcher(exe, root.path(), "", "--no-sandbox");
    let result = exe.start_site(([127, 0, 0, 1], 1).into(), super::tests::start_wait(), false);
    assert_eq!(result.err().as_deref(), Some(site_args::ADDED_NO_SANDBOX));
}
