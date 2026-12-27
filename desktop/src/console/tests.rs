//! Real shells in real ptys, without a page. Each test names its shell: the machine's own one can be any.

use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};
use std::{fs, thread};

use tauri::ipc::InvokeResponseBody;

use super::session::{BLOCK, EARLY, INPUT};
use super::*;

const SHELL: &str = if cfg!(target_os = "macos") { "/bin/zsh" } else { "/bin/bash" };
const LIMIT: Duration = Duration::from_secs(20);

fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + LIMIT;
    while !ready() {
        assert!(Instant::now() < deadline, "{what}");
        thread::sleep(Duration::from_millis(10));
    }
}

fn alive(pid: &str) -> bool {
    let state = Command::new("ps").args(["-o", "stat=", "-p", pid]).output().unwrap().stdout;
    !matches!(state.first(), None | Some(b'Z'))
}

/// An interactive login shell in a home of its own, and what its page would get.
struct Trial {
    session: Option<Session>,
    blocks: Receiver<Vec<u8>>,
    ended: Receiver<String>,
    left: Receiver<()>,
    asked: bool,
    seen: String,
    home: tempfile::TempDir,
}

impl Trial {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        fs::write(home.path().join(".bash_profile"), "PS1='trial$ '\n").unwrap();
        // `$!` in quotes is a part of the history for zsh.
        fs::write(home.path().join(".zshrc"), "PS1='trial$ '\nunsetopt banghist\n").unwrap();
        let vars = [("HOME", home.path().as_os_str()), ("SHELL", SHELL.as_ref())].map(|(name, value)| (name.into(), value.to_owned()));
        let command = shell(home.path(), "/usr/bin:/bin:/usr/sbin:/sbin".as_ref(), vars.into_iter());
        let mut trial = Self::run(home, command);
        trial.see("trial$ ");
        trial
    }

    fn run(home: tempfile::TempDir, command: CommandBuilder) -> Self {
        let (send, blocks) = channel();
        let output = Channel::new(move |body| {
            let InvokeResponseBody::Raw(bytes) = body else { panic!("the output is not binary") };
            let _ = send.send(bytes);
            Ok(())
        });
        let (send, ended) = channel();
        let page_ended = Channel::new(move |body| {
            let InvokeResponseBody::Json(end) = body else { panic!("the end is not JSON") };
            let _ = send.send(end);
            Ok(())
        });
        let (send, left) = channel();
        let (flow, woken) = Flow::new(size(24, 80), output, page_ended).unwrap();
        let thread = session::start(flow.clone(), woken, |_| Some(command), move || _ = send.send(())).unwrap();
        Self { session: Some(Session { id: 1, flow, thread }), blocks, ended, left, asked: false, seen: String::new(), home }
    }

    fn flow(&self) -> &Flow {
        &self.session.as_ref().unwrap().flow
    }

    /// Ask for a block as the page does, and wait for it.
    fn block(&mut self, time: Duration) -> Option<Vec<u8>> {
        if !self.asked {
            self.flow().next();
            self.asked = true;
        }
        let block = self.blocks.recv_timeout(time).ok()?;
        self.asked = false;
        Some(block)
    }

    #[track_caller]
    fn see(&mut self, text: &str) {
        let deadline = Instant::now() + LIMIT;
        while !self.seen.contains(text) {
            assert!(Instant::now() < deadline, "no {text:?} in {:?}", self.seen);
            if let Some(block) = self.block(Duration::from_millis(50)) {
                self.seen.push_str(&String::from_utf8_lossy(&block));
            }
        }
    }

    fn type_in(&self, text: &str) {
        assert_eq!(self.flow().input(text.as_bytes()), Ok(true));
    }

    /// The process id that `value` has in the shell. The typed line itself does not match.
    #[track_caller]
    fn pid(&mut self, value: &str) -> String {
        self.seen.clear();
        self.type_in(&format!("echo \"<\"{value}\">\"\r"));
        let found = |seen: &str| seen.split('<').filter_map(|part| part.split_once('>')).map(|(pid, _)| pid.to_owned()).find(|pid| pid.parse::<u32>().is_ok());
        let deadline = Instant::now() + LIMIT;
        loop {
            if let Some(pid) = found(&self.seen) {
                self.see("trial$ ");
                return pid;
            }
            assert!(Instant::now() < deadline, "no process id in {:?}", self.seen);
            if let Some(block) = self.block(Duration::from_millis(50)) {
                self.seen.push_str(&String::from_utf8_lossy(&block));
            }
        }
    }

    /// How the page is told that the shell ended.
    fn end(&mut self) -> String {
        let deadline = Instant::now() + LIMIT;
        loop {
            if let Ok(end) = self.ended.try_recv() {
                return end;
            }
            assert!(Instant::now() < deadline, "the shell did not end");
            self.block(Duration::from_millis(20));
        }
    }

    /// Close the tab. No thread stays.
    fn close(&mut self) {
        let session = self.session.take().unwrap();
        session.flow.close();
        until("the thread of a closed session stayed", || session.thread.is_finished());
        assert!(self.ended.try_recv().is_err() && self.left.try_recv().is_err(), "a closed page was told of an end");
    }
}

#[test]
fn a_shell_takes_what_is_typed_and_has_the_size_of_its_page() {
    let mut trial = Trial::new();
    trial.type_in("stty size; echo \"$TERM $COLORTERM $TERM_PROGRAM\"; pwd -P\r");
    trial.see("24 80\r\n");
    trial.see("xterm-256color truecolor Collab\r\n");
    let home = trial.home.path().canonicalize().unwrap();
    trial.see(&format!("{}\r\n", home.display()));
    trial.flow().resize(size(31, 101)).unwrap();
    trial.type_in("stty size\r");
    trial.see("31 101\r\n");
    trial.close();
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
    for (typed, end) in [("exit", r#"{"code":0}"#), ("exit 3", r#"{"code":3}"#), ("kill -KILL $$", r#"{"signal":9}"#)] {
        let mut trial = Trial::new();
        trial.type_in(&format!("echo la''st; {typed}\r"));
        trial.see("last\r\n");
        assert_eq!(trial.end(), end, "{typed}");
        assert!(trial.left.try_recv().is_err(), "{typed}");
    }
    let home = tempfile::tempdir().unwrap();
    let mut trial = Trial::run(home, CommandBuilder::new("/no/such/shell"));
    let end = trial.end();
    assert!(end.starts_with(r#"{"error":""#) && end.contains("/no/such/shell") && !end.contains("\\n"), "{end}");
}

#[test]
fn closing_a_tab_ends_its_jobs_but_not_a_process_that_left_the_session() {
    let mut trial = Trial::new();
    let shell = trial.pid("$$");
    trial.type_in("sleep 600 &\r");
    let behind = trial.pid("$!");
    // macOS has no `setsid` command. The process tells its id when it is out of the session.
    trial.type_in("perl -MPOSIX=setsid -e '$| = 1; exit if fork; setsid; print \"left:$$:\\n\"; exec \"sleep\", \"600\"'\r");
    trial.see(":\r\n");
    let left = trial.seen.rsplit_once("left:").unwrap().1.split(':').next().unwrap().to_owned();
    trial.type_in("sh -c 'echo \"front:$$:\"; exec sleep 600'\r");
    until("the program in front did not start", || {
        if let Some(block) = trial.block(Duration::from_millis(20)) {
            trial.seen.push_str(&String::from_utf8_lossy(&block));
        }
        trial.seen.rsplit_once("front:").is_some_and(|(_, rest)| rest.split_once(':').is_some_and(|(pid, _)| pid.parse::<u32>().is_ok()))
    });
    let front = trial.seen.rsplit_once("front:").unwrap().1.split(':').next().unwrap().to_owned();
    for pid in [&shell, &behind, &left, &front] {
        assert!(alive(pid), "{pid} did not run in {:?}", trial.seen);
    }
    // In the first moments of a command, a shell that is hung up can end without a word to its jobs. This is so in every terminal.
    thread::sleep(Duration::from_millis(200));
    trial.close();
    until("a job lived on", || [&shell, &behind, &front].iter().all(|pid| !alive(pid)));
    let lives = alive(&left);
    let _ = Command::new("kill").arg(&left).stderr(Stdio::null()).status();
    assert!(lives, "a process that left the session ended with it");
}

#[test]
fn a_shell_works_while_a_command_runs_in_front_or_behind() {
    let mut trial = Trial::new();
    trial.pid("$$");
    // A prompt can still run a command of its own.
    until("a new shell works", || trial.flow().work() == Work::Idle);
    trial.type_in("echo st''art; sleep 600\r");
    trial.see("start\r\n");
    until("no command in front", || trial.flow().work() == Work::Running);
    trial.seen.clear();
    trial.type_in("\x03");
    trial.see("trial$ ");
    until("the command in front ended", || trial.flow().work() == Work::Idle);
    trial.type_in("sleep 600 &\r");
    let behind = trial.pid("$!");
    until("no job behind", || trial.flow().work() == Work::Running);
    trial.type_in(&format!("kill {behind}\r"));
    until("the job behind ended", || trial.flow().work() == Work::Idle);
    trial.type_in("exit 3\r");
    trial.end();
    assert_eq!(trial.flow().work(), Work::Idle, "a shell that ended works");
}

#[test]
fn a_state_that_cannot_be_read_is_neither_work_nor_rest() {
    let refused = || Err(io::Error::other("refused"));
    let of = |front, children: fn() -> io::Result<bool>| Work::of(7, front, children);
    assert_eq!([of(Some(7), || Ok(false)), of(Some(7), || Ok(true)), of(Some(7), refused)], [Work::Idle, Work::Running, Work::Unknown]);
    assert_eq!([of(Some(8), refused), of(None, || Ok(false))], [Work::Running, Work::Unknown]);
}

#[test]
fn closing_a_tab_does_not_run_the_line_that_the_person_did_not_send() {
    let mut trial = Trial::new();
    trial.type_in("touch mark");
    trial.see("touch mark");
    let mark = trial.home.path().join("mark");
    trial.close();
    // The shell ended before its thread did.
    assert!(!mark.exists());
}

#[test]
fn terminals_that_do_not_end_wait_for_their_end_together() {
    let consoles = Consoles::default();
    let mut trials = Vec::new();
    let mut pids = Vec::new();
    for number in 0..4 {
        let mut trial = Trial::new();
        pids.push(trial.pid("$$"));
        trial.type_in("trap '' HUP; echo de''af; exec sleep 600\r");
        trial.see("deaf\r\n");
        let page = Page { dir: trial.home.path().into(), name: "trial".into(), session: trial.session.take() };
        consoles.state().pages.insert(format!("console-{number}"), page);
        trials.push(trial);
    }
    let start = Instant::now();
    consoles.stop();
    let time = start.elapsed();
    assert!(pids.iter().all(|pid| !alive(pid)));
    assert!(time < Duration::from_millis(2500), "4 terminals took {time:?}");
}

#[test]
fn a_shell_waits_while_its_page_does_not_ask() {
    let mut trial = Trial::new();
    trial.type_in("yes 0123456789\r");
    // The page gets one block for each call, and none is too large.
    let mut largest = 0;
    for _ in 0..40 {
        largest = largest.max(trial.block(LIMIT).expect("no output").len());
        assert!(trial.blocks.recv_timeout(Duration::from_millis(5)).is_err(), "a block came without a call");
    }
    assert!(largest <= BLOCK, "{largest}");
    thread::sleep(Duration::from_millis(300));
    let waiting = trial.block(LIMIT).unwrap().len();
    assert_eq!(waiting, BLOCK, "a waiting session holds one block");
    // Ctrl+C is not behind the output that waits.
    trial.type_in("\x03");
    trial.seen.clear();
    trial.see("trial$ ");
    assert!(trial.seen.len() < 4 * BLOCK, "{} bytes came after Ctrl+C", trial.seen.len());
    trial.close();
}

#[test]
fn input_that_the_shell_does_not_take_waits_up_to_a_limit() {
    let mut trial = Trial::new();
    trial.type_in("stty raw -echo; echo re''ady; exec sleep 600\r");
    trial.see("ready");
    let piece = vec![b'x'; INPUT / 4];
    let mut taken = 0;
    while trial.flow().input(&piece).unwrap() {
        taken += 1;
        assert!(taken < 100, "the input has no limit");
        thread::sleep(Duration::from_millis(20));
    }
    assert!(taken >= 4);
    assert_eq!(trial.flow().input(&vec![0; INPUT + 1]), Err(CLOSED));
    trial.close();
}

#[test]
fn a_page_reaches_only_its_own_live_session() {
    let consoles = Consoles::default();
    let mut trials = [Trial::new(), Trial::new()];
    for (id, trial) in (1..).zip(&mut trials) {
        let session = trial.session.take().map(|session| Session { id, ..session });
        consoles.state().pages.insert(format!("console-{id}"), Page { dir: home(), name: "trial".into(), session });
    }
    assert!(consoles.flow("console-1", 1).is_ok() && consoles.flow("console-2", 2).is_ok());
    for (page, id) in [("console-1", 2), ("console-2", 1), ("console-1", 0), ("project-1", 1)] {
        assert_eq!(consoles.flow(page, id).err(), Some(CLOSED), "{page} reached session {id}");
    }
    // The page loads again.
    consoles.hang_up("console-1");
    assert_eq!(consoles.flow("console-1", 1).err(), Some(CLOSED));
    assert!(consoles.flow("console-2", 2).is_ok());
    consoles.stop();
}

fn vars<'a>(vars: &[(&'a str, &'a str)]) -> impl Iterator<Item = (OsString, OsString)> + use<'a> {
    vars.iter().map(|(name, value)| (name.into(), value.into())).collect::<Vec<_>>().into_iter()
}

#[test]
fn the_shell_gets_the_environment_of_the_person_and_not_of_the_app() {
    let dir = Path::new("/tmp");
    let names = KEPT.map(|name| name.replace('*', "X"));
    let own = names.iter().map(|name| (name.as_str(), "of the app"));
    let given: Vec<_> = own.chain([("COLLAB_HOME", "/own"), ("EDITOR", "vi"), ("PATH", "/short"), ("LC_CTYPE", "tr_TR.UTF-8")]).collect();
    let command = shell(dir, "/long:/short".as_ref(), vars(&given));
    let set = [
        ("PWD", "/tmp"),
        ("TERM", "xterm-256color"),
        ("COLORTERM", "truecolor"),
        ("TERM_PROGRAM", "Collab"),
        ("PATH", "/long:/short"),
        ("COLLAB_HOME", "/own"),
        ("EDITOR", "vi"),
    ];
    for (name, value) in set {
        assert_eq!(command.get_env(name), Some(OsStr::new(value)), "{name}");
    }
    for name in names.iter().filter(|name| !set.iter().any(|(set, _)| set == name)) {
        assert_eq!(command.get_env(name), None, "{name}");
    }
    assert_eq!(command.get_env("LANG"), None, "the person has a locale");
    assert_eq!(command.get_cwd().map(OsString::as_os_str), Some(dir.as_os_str()));

    for given in [&[][..], &[("LANG", "")]] {
        assert_eq!(shell(dir, "/bin".as_ref(), vars(given)).get_env("LANG"), Some(OsStr::new(UTF8)));
    }
}

#[test]
fn only_a_complete_path_to_a_program_is_the_shell() {
    let dir = tempfile::tempdir().unwrap();
    let plain = dir.path().join("plain");
    fs::write(&plain, "").unwrap();
    fs::set_permissions(&plain, fs::Permissions::from_mode(0o600)).unwrap();
    let chosen = |value: &str| shell(dir.path(), "/bin".as_ref(), vars(&[("SHELL", value)])).get_shell();
    assert_eq!(chosen("/bin/sh"), "/bin/sh");
    for wrong in ["sh", "bin/sh", "/no/such/shell", "/bin", plain.to_str().unwrap()] {
        let shell = chosen(wrong);
        assert!(shell != wrong && Path::new(&shell).is_file(), "{wrong} gave {shell}");
    }
}
