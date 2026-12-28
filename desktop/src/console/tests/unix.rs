use std::os::unix::fs::PermissionsExt;

use super::session::work;
use super::*;

const SHELL: &str = if cfg!(target_os = "macos") { "/bin/zsh" } else { "/bin/bash" };

fn alive(pid: &str) -> bool {
    let state = Command::new("ps").args(["-o", "stat=", "-p", pid]).output().unwrap().stdout;
    !matches!(state.first(), None | Some(b'Z'))
}

impl Trial {
    pub(super) fn new() -> Self {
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

    /// The process id that `value` has in the shell.
    #[track_caller]
    fn pid(&mut self, value: &str) -> String {
        self.printed_pid(&format!("echo \"<\"{value}\">\""))
    }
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

#[cfg(target_os = "linux")]
#[test]
fn the_desktop_terminal_can_say_to_its_project() {
    use std::io::{BufRead, BufReader};

    struct Worker(std::process::Child);
    impl Drop for Worker {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let cli = crate::lifecycle::unit_tests::build_cli();
    let mut trial = Trial::new();
    assert_eq!(trial.pid("$PPID").parse::<u32>().unwrap(), std::process::id(), "the desktop process is the terminal's parent");
    let home = trial.home.path();
    let project = home.join("project");
    fs::create_dir(&project).unwrap();
    let mut worker = Worker(Command::new(&cli).arg("serve").arg(&project).env("HOME", home).env("COLLAB_HOME", home).stderr(Stdio::piped()).spawn().unwrap());
    let mut log = BufReader::new(worker.0.stderr.take().unwrap());
    let mut ready = String::new();
    log.read_line(&mut ready).unwrap();
    assert!(ready.starts_with("collab: serving "), "{ready}");

    let cli = cli.to_str().unwrap().replace('\'', "'\\''");
    trial.type_in(&format!("cd \"$HOME/project\"; USER=moss COLLAB_HOME=\"$HOME\" '{cli}' say 'A personal message'\r"));
    trial.see("#1\r\n");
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
    // The shell's new process has the terminal before it is the command, and until then it drops an interrupt.
    thread::sleep(Duration::from_millis(200));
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
    let of = |front, children: fn() -> io::Result<bool>| work(7, front, children);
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
