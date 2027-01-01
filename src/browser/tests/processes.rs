//! What the system says about a browser's processes.

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

use super::*;

/// Each process with its command line, without quotes.
fn processes() -> Vec<(u32, String)> {
    #[cfg(unix)]
    let mut cmd = Command::new("ps");
    #[cfg(unix)]
    cmd.args(["-axww", "-o", "pid=,command="]);
    #[cfg(windows)]
    let mut cmd = Command::new("powershell");
    #[cfg(windows)]
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", "Get-CimInstance Win32_Process | ForEach-Object { \"$($_.ProcessId) $($_.CommandLine)\" }"]);
    let out = cmd.stderr(Stdio::null()).output().unwrap();
    assert!(out.status.success());
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let (pid, command) = line.trim_start().split_once(' ')?;
            Some((pid.parse().ok()?, command.replace('"', "")))
        })
        .collect()
}

pub(in crate::browser) fn command_line(pid: u32) -> String {
    processes().into_iter().find(|(id, _)| *id == pid).unwrap().1
}

pub(crate) fn running(pid: u32) -> bool {
    processes().iter().any(|(id, command)| *id == pid && !command.contains("<defunct>"))
}

/// The processes of the browser with this profile.
fn using(profile: &str) -> Vec<(u32, String)> {
    processes().into_iter().filter(|(_, command)| command.contains(profile)).collect()
}

/// Whether they end within 5 s. One look can take seconds on Windows, so
/// the last one starts after that time.
fn gone(profile: &str) -> bool {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let last = Instant::now() >= until;
        if using(profile).is_empty() {
            return true;
        }
        if last {
            return false;
        }
        thread::park_timeout(Duration::from_millis(20));
    }
}

#[test]
fn browser_ends_when_collab_dies() {
    const OWNER: &str = "COLLAB_TEST_BROWSER_OWNER";
    let Some(exe) = Executable::installed() else { return };
    if let Some(root) = std::env::var_os(OWNER) {
        let page = page(exe, Path::new(&root));
        println!("\nprofile={}", page.profile().display());
        loop {
            thread::park();
        }
    }
    // The killed owner cannot delete a folder of its own.
    let root = tempfile::tempdir().unwrap();
    let mut owner = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "browser::tests::processes::browser_ends_when_collab_dies", "--nocapture"])
        .env(OWNER, root.path())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let profile = BufReader::new(owner.stdout.take().unwrap()).lines().map_while(Result::ok).find_map(|line| Some(line.strip_prefix("profile=")?.to_owned()));
    let found = profile.as_deref().map_or(0, |profile| using(profile).len());
    owner.kill().unwrap();
    owner.wait().unwrap();
    let profile = profile.expect("the owner did not start a browser");
    assert!(found > 0, "the browser's processes do not name the profile");
    assert!(gone(&profile), "{:?}", using(&profile));
    let _ = std::fs::remove_dir_all(profile);
}

#[test]
fn browser_leaves_no_process_or_profile_after_its_page_closes() {
    let Some(exe) = Executable::installed() else { return };
    let root = tempfile::tempdir().unwrap();
    let page = page(exe, root.path());
    let profile = page.profile().to_owned();
    let name = profile.to_str().unwrap();
    assert!(!using(name).is_empty());
    // Headless Shell makes no socket.
    #[cfg(unix)]
    let socket = std::fs::read_link(profile.join("SingletonSocket")).ok();
    #[cfg(unix)]
    assert!(socket.is_some() || command_line(page.pid()).contains("chrome-headless-shell"));
    drop(page);
    assert!(gone(name), "{:?}", using(name));
    assert!(!profile.exists());
    #[cfg(unix)]
    if let Some(dir) = socket.as_deref().and_then(Path::parent) {
        assert!(!dir.exists(), "{}", dir.display());
    }
}

/// By default the report goes to a folder of the person's own browser. The
/// handler does not use the tool's proxy, and only Google Chrome gives it an
/// address. The launcher gives the consent that a company policy gives, and a
/// proxy of the test without exceptions, so a connection of the handler ends
/// here.
#[cfg(target_os = "linux")]
#[test]
fn browser_keeps_a_crash_report_in_its_profile_and_sends_nothing() {
    let Some(exe) = Executable::installed() else { return };
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let (http, sent) = (Http::new(), Http::new());
    // The launcher is in `root`, beside `home`.
    let before = format!(
        "export HOME=\"${{0%/*}}/home\" https_proxy=http://{at} HTTPS_PROXY=http://{at}\nunset XDG_CONFIG_HOME no_proxy NO_PROXY\nfor a; do case \"$a\" in --user-data-dir=*) : > \"${{a#*=}}/Consent To Send Stats\";; esac; done",
        at = sent.at
    );
    let exe = crate::browser::process::launcher(exe, root.path(), &before, "");
    let mut page = page(&exe, root.path());
    // Headless Shell starts no crash handler.
    if command_line(page.pid()).contains("chrome-headless-shell") {
        return;
    }
    let profile = page.profile().to_owned();
    let reports = profile.join("Crash Reports");
    let handler = using(&format!("--database={}", reports.display())).into_iter().find(|(_, command)| command.contains("crashpad_handler"));
    let (_, handler) = handler.unwrap_or_else(|| panic!("{:?}", using(profile.to_str().unwrap())));
    page.step(Step::Open { url: Some(format!("http://{}/", http.at)), file: None }, wait()).unwrap();
    // The page has ended, so no reply comes.
    let _ = page.call("Page.crash", json!({}), Wait { until: Instant::now() + Duration::from_millis(200), stopped: &|| false });
    // With an address, a report leaves `pending` after the handler has sent it
    // or has decided not to.
    let done = reports.join(if handler.contains("--url=") { "completed" } else { "pending" });
    let dumps = |dir: &Path| std::fs::read_dir(dir).is_ok_and(|mut files| files.any(|file| file.unwrap().path().extension().is_some_and(|e| e == "dmp")));
    let until = Instant::now() + Duration::from_secs(8);
    while !dumps(&done) {
        assert!(Instant::now() < until, "no report in {}: {handler}", done.display());
        thread::park_timeout(Duration::from_millis(20));
    }
    assert_eq!(sent.connections(), 0, "the crash handler opened a connection: {handler}");
    assert!(!["google-chrome", "chromium"].iter().any(|name| home.join(".config").join(name).join("Crash Reports").exists()));
    drop(page);
    assert!(gone(profile.to_str().unwrap()), "{:?}", using(profile.to_str().unwrap()));
    assert!(!profile.exists());
}

/// The kernel reads the limit of the page's process when it crashes. Only
/// Chromium's own limit changes, not that of Collab.
#[cfg(target_os = "linux")]
#[test]
fn browser_page_that_crashes_has_a_core_limit_that_stops_the_dump() {
    let Some(exe) = Executable::installed() else { return };
    let (soft, hard) = core_limits(std::process::id());
    let expected = (if hard == "0" { "0" } else { "1" }.to_owned(), hard.clone());
    let root = tempfile::tempdir().unwrap();
    let mut page = page(exe, root.path());
    assert_eq!(core_limits(page.pid()), expected);
    let renderers = using(page.profile().to_str().unwrap()).into_iter().filter(|(_, command)| command.contains("--type=renderer")).collect::<Vec<_>>();
    assert!(!renderers.is_empty());
    for (pid, command) in &renderers {
        assert_eq!(core_limits(*pid), expected, "{command}");
    }
    assert_eq!(core_limits(std::process::id()), (soft, hard));
    page.crash(wait());
    let error = page.call("Runtime.evaluate", json!({"expression": "1"}), wait()).unwrap_err();
    assert_eq!(error.to_string(), "The page crashed.");
    assert!(renderers.iter().any(|(pid, _)| !running(*pid)), "{renderers:?}");
}

/// Windows locks an account after some failed sign-ins, and then the
/// person's own password does not open it.
#[cfg(windows)]
#[test]
fn browser_start_does_not_try_the_persons_windows_password() {
    let Some(exe) = Executable::installed() else { return };
    let failed = || {
        let script = "([ADSI]\"WinNT://$env:COMPUTERNAME/$env:USERNAME,user\").BadPasswordAttempts.Value";
        let out = Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", script]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().parse::<u32>().ok()
    };
    let root = tempfile::tempdir().unwrap();
    let Some(before) = failed() else {
        // Only a local account has this count.
        eprintln!("browser_start_does_not_try_the_persons_windows_password did not run: no count of failed sign-ins.");
        return;
    };
    let page = page(exe, root.path());
    // Chrome tried 2 seconds after its start.
    thread::sleep(Duration::from_secs(8));
    drop(page);
    // Windows can reset the count in the meantime.
    assert!(failed().is_some_and(|now| now <= before), "Chromium tried to sign in to the Windows account");
}

#[test]
fn browser_starts_only_with_a_new_profile_that_collab_makes() {
    // The program does not exist, so a start would fail in another way.
    let exe = Executable::new("chromium-fixture".into());
    for flag in ["--user-data-dir=/home/person/.config/google-chrome", "/user-data-dir=C:\\Person"] {
        let Err(why) = exe.start_with(None, wait(), FLAGS.iter().copied().chain([flag])) else { panic!("{flag} started") };
        assert_eq!(why, "Chromium can only use a new profile that Collab makes.");
    }
}
