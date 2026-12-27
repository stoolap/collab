use ::windows::Win32::{Foundation::FreeLibrary, System::LibraryLoader::LoadLibraryW};
use ::windows::core::w;
use collab::platform::proc;

use super::*;

/// The shell of a trial reads no profile and leaves the person's history as it is.
const START: &str = "Set-PSReadLineOption -HistorySaveStyle SaveNothing; function prompt { 'trial$ ' }";
/// A program without a window that runs on beside the shell, in its console or in one of its own.
const BESIDE: &str = "Start-Process ping -PassThru -ArgumentList '-n','600','127.0.0.1'";

fn alive(pid: &str) -> bool {
    let list = Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"]).output().unwrap().stdout;
    String::from_utf8_lossy(&list).contains(&format!("\"{pid}\""))
}

fn kill(pid: &str) {
    let _ = Command::new("taskkill").args(["/F", "/PID", pid]).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

/// Write what was measured, for a run with `--no-capture`.
fn measured(what: &str, start: Instant) {
    println!("measured: {what}: {} ms", start.elapsed().as_millis());
}

impl Trial {
    fn start() -> Self {
        let home = tempfile::tempdir().unwrap();
        let mut command = shell(home.path(), &std::env::var_os("PATH").unwrap(), std::env::vars_os());
        command.args(["-NoLogo", "-NoProfile", "-NoExit", "-Command", START]);
        Self::run(home, command)
    }

    pub(super) fn new() -> Self {
        let mut trial = Self::start();
        // The console can send the space after it as a move of the cursor.
        trial.see("trial$");
        trial
    }

    /// The console waits at its start for the place of the cursor, and newer ones for the kind of the terminal. xterm.js tells both.
    pub(super) fn answer(&self, block: &[u8]) {
        let text = String::from_utf8_lossy(block);
        for (asked, answer) in [("\x1b[6n", "\x1b[1;1R"), ("\x1b[c", "\x1b[?62;22c")] {
            if text.contains(asked) {
                self.type_in(answer);
            }
        }
    }

    /// The process id of the program that `value` gives.
    #[track_caller]
    fn pid(&mut self, value: &str) -> String {
        self.printed_pid(&format!("'<' + ({value}) + '>'"))
    }

    /// Start a program that runs in this console, and wait until it counts.
    #[track_caller]
    fn front(&mut self) {
        self.type_in("ping -t 127.0.0.1\r");
        self.see("127.0.0.1:");
    }
}

#[test]
fn a_shell_takes_what_is_typed_and_has_the_size_of_its_page() {
    let mut trial = Trial::new();
    trial.type_in("$Host.UI.RawUI.WindowSize.ToString(); \"$env:TERM $env:COLORTERM $env:TERM_PROGRAM\"; 'at:' + (Get-Location).Path\r");
    trial.see("80,24");
    trial.see("xterm-256color truecolor Collab");
    let home = trial.home.path().file_name().unwrap().to_str().unwrap().to_owned();
    trial.see(&home);
    trial.type_in("'ğüşİ' + 'öç€'\r");
    trial.see("ğüşİöç€");
    trial.flow().resize(size(31, 101)).unwrap();
    trial.type_in("$Host.UI.RawUI.WindowSize.ToString()\r");
    trial.see("101,31");
    trial.close();
}

/// The `conpty.dll` of another terminal is found that way too, and its console is not the system's.
#[test]
fn a_terminal_takes_no_library_from_the_path_or_the_current_folder() {
    let [on_path, current] = [(); 2].map(|()| tempfile::tempdir().unwrap());
    for (dir, name) in [(&on_path, "on-path.dll"), (&current, "current.dll"), (&on_path, "conpty.dll"), (&current, "conpty.dll")] {
        fs::copy(r"C:\Windows\System32\version.dll", dir.path().join(name)).unwrap();
    }
    let path = std::env::join_paths([on_path.path().to_owned()].into_iter().chain(std::env::split_paths(&std::env::var_os("PATH").unwrap()))).unwrap();
    // SAFETY: nextest runs each test in its own process, and nothing else runs in this one yet.
    unsafe { std::env::set_var("PATH", path) };
    let start = std::env::current_dir().unwrap();
    std::env::set_current_dir(current.path()).unwrap();
    // SAFETY: each library is a copy of one of Windows, and nothing uses it.
    let found =
        || [w!("on-path.dll"), w!("current.dll"), w!("conpty.dll")].map(|name| unsafe { LoadLibraryW(name).and_then(|library| FreeLibrary(library)) }.is_ok());
    assert_eq!(found(), [true; 3]);
    Trial::new().close();
    assert_eq!(found(), [false; 3]);
    std::env::set_current_dir(start).unwrap();
}

#[test]
fn a_shell_that_ends_well_after_its_start_closes_its_tab_without_the_page() {
    let mut trial = Trial::new();
    thread::sleep(EARLY);
    // A page that hangs asks for nothing.
    trial.type_in("exit\r");
    trial.left.recv_timeout(LIMIT).expect("the tab stayed");
    until("the thread of an ended shell stayed", || trial.session.as_ref().unwrap().thread.is_finished());
    assert!(trial.ended.try_recv().is_err());
    assert_eq!(trial.flow().input(b"x"), Err(CLOSED));
    trial.session = None;
}

#[test]
fn every_other_end_stays_on_the_page_after_the_last_output() {
    for (typed, end) in [("exit 3", r#"{"code":3}"#), ("Stop-Process -Id $PID -Force", r#"{"code":-1}"#)] {
        let mut trial = Trial::new();
        trial.type_in(&format!("'la' + 'st'; {typed}\r"));
        trial.see("last");
        assert_eq!(trial.end(), end, "{typed}");
        assert!(trial.left.try_recv().is_err(), "{typed}");
    }
    let home = tempfile::tempdir().unwrap();
    let mut trial = Trial::run(home, CommandBuilder::new(r"C:\missing\shell.exe"));
    let end = trial.end();
    assert!(end.starts_with(r#"{"error":""#) && end.contains("shell.exe") && !end.contains("\\n"), "{end}");
}

#[test]
fn closing_a_tab_ends_what_is_in_its_console_but_not_a_program_outside_it() {
    let mut trial = Trial::new();
    let shell = trial.pid("$PID");
    let beside = trial.pid(&format!("({BESIDE} -NoNewWindow -RedirectStandardOutput out).Id"));
    let outside = trial.pid(&format!("({BESIDE} -WindowStyle Hidden).Id"));
    trial.front();
    for pid in [&shell, &beside, &outside] {
        assert!(alive(pid), "{pid} did not run in {:?}", trial.seen);
    }
    let start = Instant::now();
    trial.close();
    measured("close with programs in the console", start);
    let lives = alive(&outside);
    kill(&outside);
    until("a program in the console lived on", || [&shell, &beside].iter().all(|pid| !alive(pid)));
    assert!(lives, "a program outside the console ended with it");
}

#[test]
fn a_shell_works_while_a_program_that_it_started_runs() {
    let mut trial = Trial::new();
    until("a new shell works", || trial.flow().work() == Work::Idle);
    trial.front();
    assert_eq!(trial.flow().work(), Work::Running, "no program in front");
    trial.seen.clear();
    trial.type_in("\x03");
    trial.see("trial$");
    until("the program in front ended", || trial.flow().work() == Work::Idle);
    let outside = trial.pid(&format!("({BESIDE} -WindowStyle Hidden).Id"));
    assert_eq!(trial.flow().work(), Work::Running, "no program with a window");
    kill(&outside);
    until("the program with a window ended", || trial.flow().work() == Work::Idle);
    trial.type_in("exit 3\r");
    trial.end();
    assert_eq!(trial.flow().work(), Work::Idle, "a shell that ended works");
}

#[test]
fn closing_a_tab_does_not_run_the_line_that_the_person_did_not_send() {
    let mut trial = Trial::new();
    trial.type_in("New-Item mark");
    trial.see("mark");
    let mark = trial.home.path().join("mark");
    trial.close();
    // The shell ended before its thread did.
    assert!(!mark.exists());
}

#[test]
fn a_tab_closes_also_before_its_console_has_an_answer() {
    let mut trial = Trial::start();
    let start = Instant::now();
    trial.close();
    measured("close at the start", start);

    let mut trial = Trial::start();
    trial.flow().next();
    trial.blocks.recv_timeout(LIMIT).expect("the console asked nothing");
    let start = Instant::now();
    trial.close();
    measured("close while the console waits for its answer", start);
}

#[test]
fn terminals_end_together() {
    let consoles = Consoles::default();
    let mut trials = Vec::new();
    let mut pids = Vec::new();
    for number in 0..4 {
        let mut trial = Trial::new();
        pids.push(trial.pid("$PID"));
        trial.front();
        let page = Page { dir: trial.home.path().into(), name: "trial".into(), session: trial.session.take() };
        consoles.state().pages.insert(format!("console-{number}"), page);
        trials.push(trial);
    }
    let start = Instant::now();
    consoles.stop();
    measured("4 terminals", start);
    assert!(start.elapsed() < Duration::from_secs(4));
    assert!(pids.iter().all(|pid| !alive(pid)));
}

#[test]
fn a_shell_waits_while_its_page_does_not_ask() {
    let mut trial = Trial::new();
    trial.type_in("while ($true) { '0123456789' * 100 }\r");
    // The page gets one block for each call, and none is too large.
    let mut largest = 0;
    for _ in 0..40 {
        largest = largest.max(trial.block(LIMIT).expect("no output").len());
        assert!(trial.blocks.recv_timeout(Duration::from_millis(5)).is_err(), "a block came without a call");
    }
    assert!(largest <= BLOCK, "{largest}");
    thread::sleep(Duration::from_millis(300));
    trial.type_in("\x03");
    trial.seen.clear();
    let start = Instant::now();
    trial.see("trial$");
    measured(&format!("Ctrl+C to the prompt, {} bytes", trial.seen.len()), start);
    assert!(trial.seen.len() < 8 * BLOCK, "{} bytes came after Ctrl+C", trial.seen.len());
    assert_eq!(trial.flow().input(&vec![0; INPUT + 1]), Err(CLOSED));
    trial.close();
}

#[test]
fn twenty_megabytes_arrive() {
    let mut trial = Trial::new();
    trial.type_in("[IO.File]::WriteAllText(\"$PWD\\much\", ('0123456789' * 7 + \"`n\") * 295000); 'rea' + 'dy'\r");
    trial.see("ready");
    trial.type_in("cmd /c type much; 'do' + 'ne'\r");
    let start = Instant::now();
    let mut bytes = 0;
    let mut tail = String::new();
    while !tail.contains("done") {
        assert!(start.elapsed() < Duration::from_secs(120), "{bytes} bytes");
        let Some(block) = trial.block(Duration::from_millis(50)) else { continue };
        bytes += block.len();
        tail = tail.split_off(tail.floor_char_boundary(tail.len().saturating_sub(20)));
        tail.push_str(&String::from_utf8_lossy(&block));
    }
    measured(&format!("20 MB as {bytes} bytes"), start);
    trial.close();
}

/// The parent of this process ends it as a crash would. Then nothing of its console stays.
#[test]
fn nothing_of_a_terminal_outlives_a_killed_app() {
    const FILE: &str = "COLLAB_TEST_KILLED_APP";
    const NAME: &str = "console::tests::windows::nothing_of_a_terminal_outlives_a_killed_app";
    if let Some(file) = std::env::var_os(FILE) {
        proc::own_ui_children().unwrap();
        let mut trial = Trial::new();
        let shell = trial.pid("$PID");
        let beside = trial.pid(&format!("({BESIDE} -NoNewWindow -RedirectStandardOutput out).Id"));
        let outside = trial.pid(&format!("({BESIDE} -WindowStyle Hidden).Id"));
        fs::write(file, format!("{shell} {beside} {outside} .")).unwrap();
        loop {
            thread::park();
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("pids");
    let mut app = Command::new(std::env::current_exe().unwrap()).args(["--exact", NAME]).env(FILE, &file).stdout(Stdio::null()).spawn().unwrap();
    let mut pids = String::new();
    let deadline = Instant::now() + 3 * LIMIT;
    while !pids.ends_with('.') && Instant::now() < deadline && matches!(app.try_wait(), Ok(None)) {
        thread::sleep(Duration::from_millis(50));
        pids = fs::read_to_string(&file).unwrap_or_default();
    }
    app.kill().unwrap();
    app.wait().unwrap();
    let start = Instant::now();
    let [shell, beside, outside, "."] = pids.split(' ').collect::<Vec<_>>()[..] else { panic!("the app wrote {pids:?}") };
    let lives = alive(outside);
    kill(outside);
    until("a program of the console outlived the app", || [shell, beside].iter().all(|pid| !alive(pid)));
    measured("the end of a console after its app", start);
    assert!(lives, "a program outside the console ended with the app");
}

#[test]
fn the_shell_is_powershell_with_the_environment_of_the_person_and_not_of_the_app() {
    let [old, new] = [(); 2].map(|()| tempfile::tempdir().unwrap());
    let path = |dirs: &[&tempfile::TempDir]| std::env::join_paths(dirs.iter().map(|dir| dir.path())).unwrap();
    let program = |path: &OsStr| PathBuf::from(&shell(old.path(), path, vars(&[])).get_argv()[0]);
    assert_eq!(program(&path(&[&old, &new])), Path::new("powershell.exe"));
    fs::write(old.path().join("powershell.exe"), "").unwrap();
    assert_eq!(program(&path(&[&old, &new])), old.path().join("powershell.exe"));
    fs::write(new.path().join("pwsh.exe"), "").unwrap();
    assert_eq!(program(&path(&[&old, &new])), new.path().join("pwsh.exe"));
    // The current folder is no place to look in.
    assert_eq!(program("".as_ref()), Path::new("powershell.exe"));

    let names = KEPT.map(|name| name.replace('*', "X").to_lowercase());
    let own = names.iter().map(|name| (name.as_str(), "of the app"));
    let given: Vec<_> = own.chain([("COLLAB_HOME", "own"), ("EDITOR", "vi"), ("Path", "short")]).collect();
    let command = shell(old.path(), "long".as_ref(), vars(&given));
    let set = [("TERM", "xterm-256color"), ("COLORTERM", "truecolor"), ("TERM_PROGRAM", "Collab"), ("PATH", "long"), ("COLLAB_HOME", "own"), ("EDITOR", "vi")];
    for (name, value) in set {
        assert_eq!(command.get_env(name), Some(OsStr::new(value)), "{name}");
    }
    for name in names.iter().filter(|name| !set.iter().any(|(set, _)| set.eq_ignore_ascii_case(name))) {
        assert_eq!(command.get_env(name), None, "{name}");
    }
    assert_eq!(command.get_cwd().map(OsString::as_os_str), Some(old.path().as_os_str()));
    assert!(windows_build() >= 17763, "{}", windows_build());
}
