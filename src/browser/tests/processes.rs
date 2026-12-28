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

fn gone(profile: &str) -> bool {
    let until = Instant::now() + Duration::from_secs(5);
    while !using(profile).is_empty() {
        if Instant::now() >= until {
            return false;
        }
        thread::park_timeout(Duration::from_millis(20));
    }
    true
}

#[test]
fn browser_ends_when_collab_dies() {
    const OWNER: &str = "COLLAB_TEST_BROWSER_OWNER";
    let Some(exe) = Executable::installed() else { return };
    if std::env::var_os(OWNER).is_some() {
        let root = tempfile::tempdir().unwrap();
        let page = page(exe, root.path());
        println!("\nprofile={}", page.profile().display());
        loop {
            thread::park();
        }
    }
    let mut owner = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "browser::tests::processes::browser_ends_when_collab_dies", "--nocapture"])
        .env(OWNER, "1")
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
    drop(page);
    assert!(gone(name), "{:?}", using(name));
    assert!(!profile.exists());
}

/// By default they go to a folder of the person's own browser.
#[cfg(target_os = "linux")]
#[test]
fn browser_keeps_crash_files_in_its_profile() {
    let Some(exe) = Executable::installed() else { return };
    let root = tempfile::tempdir().unwrap();
    let page = page(exe, root.path());
    // Headless Shell starts no crash handler.
    if command_line(page.pid()).contains("chrome-headless-shell") {
        return;
    }
    let database = format!("--database={}/Crash Reports", page.profile().display());
    let handlers = using(&database);
    assert!(handlers.iter().any(|(_, command)| command.contains("crashpad_handler")), "{:?}", using(page.profile().to_str().unwrap()));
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
