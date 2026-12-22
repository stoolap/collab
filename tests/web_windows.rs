//! Exercise the Windows console and real Edge with the embedded page.
#![cfg(all(windows, feature = "embedded-web"))]

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::io::AsRawHandle as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use collab::platform::{paths::Paths, proc};
use windows_sys::Win32::System::Console::{
    AllocConsole, CTRL_C_EVENT, FreeConsole, GenerateConsoleCtrlEvent, INPUT_RECORD, INPUT_RECORD_0, KEY_EVENT, KEY_EVENT_RECORD, KEY_EVENT_RECORD_0,
    SetConsoleCtrlHandler, WriteConsoleInputW,
};

struct Console;

impl Console {
    fn isolated() -> Self {
        // SAFETY: Nextest runs this test in its own process. Only its new console receives Ctrl+C.
        unsafe { FreeConsole() };
        assert_ne!(unsafe { AllocConsole() }, 0, "AllocConsole: {}", io::Error::last_os_error());
        // SAFETY: clear any inherited Ctrl+C ignore setting before spawning the server.
        assert_ne!(unsafe { SetConsoleCtrlHandler(None, 0) }, 0, "SetConsoleCtrlHandler: {}", io::Error::last_os_error());
        Self
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        // SAFETY: detach this test from the private console it allocated.
        unsafe { FreeConsole() };
    }
}

struct GroupChild(Child);

impl Drop for GroupChild {
    fn drop(&mut self) {
        let _ = proc::kill_group(self.0.id());
        let _ = self.0.wait();
        proc::ended(self.0.id());
    }
}

fn until<T>(label: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "Timed out: {label}");
        thread::sleep(Duration::from_millis(25));
    }
}

fn enter(input: &File) {
    let events = [1, 0].map(|down| INPUT_RECORD {
        EventType: KEY_EVENT as u16,
        Event: INPUT_RECORD_0 {
            KeyEvent: KEY_EVENT_RECORD {
                bKeyDown: down,
                wRepeatCount: 1,
                wVirtualKeyCode: 13,
                uChar: KEY_EVENT_RECORD_0 { UnicodeChar: u16::from(b'\r') },
                ..Default::default()
            },
        },
    });
    let mut written = 0;
    // SAFETY: input is an open console file; events and written remain valid across the call.
    assert_ne!(unsafe { WriteConsoleInputW(input.as_raw_handle(), events.as_ptr(), events.len() as u32, &mut written) }, 0);
    assert_eq!(written, events.len() as u32);
}

fn collab(repo: &Path, home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_collab"));
    command.env_clear().current_dir(repo);
    for name in ["PATH", "SYSTEMROOT", "TEMP", "TMP"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("COLLAB_HOME", home)
        .env("COLLAB_NO_UPDATE", "1")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_CONFIG_GLOBAL", "NUL")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("COLLAB_OPENAI_URL", "http://127.0.0.1:1/v1")
        .env("COLLAB_OPENAI_TOKEN", "fake-token");
    command
}

#[test]
#[ignore = "requires the embedded page and Edge; run with Nextest in Windows CI"]
fn enter_renews_the_code_and_ctrl_c_stops_the_browser_group() {
    const MEMBER: &str = "fixture-member";
    let scratch = tempfile::tempdir().unwrap();
    let repo = scratch.path().join("repo");
    let home = scratch.path().join("home");
    fs::create_dir(&repo).unwrap();
    fs::create_dir(&home).unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&repo)
            .env("GIT_CONFIG_GLOBAL", "NUL")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_ALLOW_PROTOCOL", "file")
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    git(&["init", "-q"]);
    git(&["config", "--local", "user.name", "Fixture"]);
    git(&["config", "--local", "user.email", "fixture@invalid"]);
    git(&["commit", "--allow-empty", "-qm", "Web fixture"]);
    // SAFETY: this test is isolated by Nextest. Its children receive the same private home explicitly.
    unsafe { std::env::set_var("COLLAB_HOME", &home) };
    let paths = Paths::for_dir(&repo).unwrap();
    paths.make_data().unwrap();
    paths.keep_members(&[MEMBER.into()]).unwrap();
    paths.keep_picks([(MEMBER, Some("openai/gpt-test"), None)].into_iter()).unwrap();

    let _console = Console::isolated();
    let input = OpenOptions::new().read(true).write(true).open("CONIN$").unwrap();
    let output = scratch.path().join("serve.log");
    let log = File::create(&output).unwrap();
    let mut server = GroupChild(
        proc::spawn_tied(
            collab(&repo, &home)
                .args(["web", "serve"])
                .stdin(Stdio::from(input.try_clone().unwrap()))
                .stdout(Stdio::from(log.try_clone().unwrap()))
                .stderr(Stdio::from(log)),
        )
        .unwrap(),
    );
    let mut running_log = || {
        let log = fs::read_to_string(&output).unwrap();
        assert!(server.0.try_wait().unwrap().is_none(), "web serve ended early:\n{log}");
        log
    };
    let (address, old) = until("first pairing code", || {
        let log = running_log();
        Some((log.lines().find_map(|line| line.strip_prefix("Open "))?.to_owned(), code(&log, 0)?))
    });
    enter(&input);
    let mut new = until("Enter renews the code", || code(&running_log(), 1));
    if old == new {
        // The six-digit random value can repeat, even when renewal works.
        enter(&input);
        new = until("Enter renews the code again", || code(&running_log(), 2));
        assert_ne!(old, new);
    }

    let edge = std::env::var_os("COLLAB_EDGE").expect("Set COLLAB_EDGE to the Edge executable");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/web-pair.mjs");
    let mut browser = GroupChild(proc::spawn_tied(Command::new("node").arg(script).arg(edge).args([&address, &old, &new, MEMBER])).unwrap());
    assert!(until("Edge pairs and draws the group", || browser.0.try_wait().unwrap()).success());

    let interrupt = collab::mcp::stdio::Interrupt::try_catch().unwrap();
    // SAFETY: only this test and the server are attached to the private console.
    assert_ne!(unsafe { GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0) }, 0);
    until("Ctrl+C reaches the test console", || interrupt.flag().load(std::sync::atomic::Ordering::Relaxed).then_some(()));
    let exit = until("Ctrl+C stops web serve", || server.0.try_wait().unwrap());
    assert!(exit.success(), "web serve exited after Ctrl+C with {exit}:\n{}", fs::read_to_string(&output).unwrap_or_default());
    let status = collab(&repo, &home).arg("status").output().unwrap();
    assert!(status.status.success() && status.stdout.starts_with(b"collab is not running for "), "{status:?}");
}

fn code(log: &str, index: usize) -> Option<String> {
    log.lines().filter_map(|line| line.strip_prefix("Pairing code: ")).filter(|code| code.len() == 7).nth(index).map(str::to_owned)
}
