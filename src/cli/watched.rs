//! `gh`, `cargo` and `go` in a member's shell: this binary under their names
//! (`runtime::runs`). It tells collab of a long run and runs the real program,
//! whose output and end stay as they are. It never makes a command fail: when
//! it cannot tell collab, it only runs the real program.

use std::ffi::{OsStr, OsString};
use std::io::{IsTerminal, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, ExitCode};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use crate::nextest::Nextest;
use crate::platform::{ipc, proc, relay, search_path};
use crate::runtime::runs::{DIR, HELLO, INSIDE, Progress, Report, SOCKET, TOOLS, WATCH, What, gh_job_flag, valid_package, valid_repo};

mod readers;

use readers::{Build, CargoTest, Counter, GoPackages, GoTests};

/// The least time between two progress lines.
const EVERY: Duration = Duration::from_millis(100);
/// The longest time for collab to read a CI call. The call does not wait.
const WAIT: Duration = Duration::from_secs(2);

/// The tool this process was started as.
pub fn tool(program: Option<&OsStr>) -> Option<&'static str> {
    let name = Path::new(program?).file_name()?;
    TOOLS.into_iter().find(|tool| name == *tool)
}

/// Runs the real `tool` with this process's arguments.
pub fn run(tool: &'static str) -> ExitCode {
    let mut args = std::env::args_os();
    let name = args.next().unwrap_or_else(|| tool.into());
    let args: Vec<OsString> = args.collect();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let Some(real) = search_path::program(tool, &path, DIR) else {
        eprintln!("{tool}: command not found");
        return ExitCode::from(127);
    };
    let command = || {
        let mut cmd = Command::new(&real);
        cmd.arg0(&name).args(&args);
        cmd
    };
    match report_of(tool, &args) {
        Some((socket, report)) if report.run.is_ci() => proc::apart(|| tell_and_wait(&socket, &report)),
        Some((socket, report)) => {
            if let Some(stream) = tell(&socket, &report) {
                // Returns only when the program could not start this way.
                watch(command().env(INSIDE, "1"), counter(report.run, &args), stream);
            }
        }
        None => {}
    }
    let error = proc::exec(&mut command());
    eprintln!("{tool}: {error}");
    ExitCode::from(126)
}

/// Makes what counts the lines of one stream of a run.
type NewCounter = fn() -> Box<dyn Counter>;

/// None: `run` has no count.
fn counter(run: What, args: &[OsString]) -> Option<NewCounter> {
    match run {
        What::CargoNextest => Some(|| Box::new(Nextest::default())),
        What::CargoTest => Some(|| Box::new(CargoTest::default())),
        What::GoTest if go_writes_json(args) => Some(|| Box::new(GoTests::default())),
        What::GoTest => Some(|| Box::new(GoPackages::default())),
        What::CargoClippy | What::CargoBuild | What::CargoCheck if cargo_writes_json(args) => Some(|| Box::new(Build::json())),
        What::CargoClippy | What::CargoBuild | What::CargoCheck => Some(|| Box::new(Build::default())),
        _ => None,
    }
}

/// `--message-format json`, `--message-format=json-…`
fn cargo_writes_json(args: &[OsString]) -> bool {
    let args = args.iter().filter_map(|arg| arg.to_str()).take_while(|arg| *arg != "--");
    args.skip_while(|arg| !arg.starts_with("--message-format")).take(2).any(|arg| arg.trim_start_matches("--message-format=").starts_with("json"))
}

/// The arguments after `-args` are the tests' own.
fn go_writes_json(args: &[OsString]) -> bool {
    let args = args.iter().filter_map(|arg| arg.to_str()).map(|arg| arg.strip_prefix("--").or_else(|| arg.strip_prefix('-')).unwrap_or(""));
    args.take_while(|flag| *flag != "args").any(|flag| matches!(flag, "json" | "json=true"))
}

fn watch(cmd: &mut Command, counter: Option<NewCounter>, stream: UnixStream) {
    let (tx, rx) = mpsc::channel();
    let Ok(sender) = thread::Builder::new().spawn(move || send(stream, &rx)) else { return };
    let reader = move || -> relay::Reader {
        let Some(counter) = counter else { return Box::new(|_| ()) };
        let (mut counter, tx) = (counter(), tx.clone());
        Box::new(move |bytes| _ = counter.feed(bytes).map(|now| tx.send(now)))
    };
    // The readers have ended by then, so the sender ends too: the connection
    // must not stay open for a program that `cmd` left behind.
    relay::run(cmd, reader, || _ = sender.join());
}

/// The group's socket and the run that `args` start; none when it is not a
/// run to watch.
fn report_of(tool: &str, args: &[OsString]) -> Option<(String, Report)> {
    let var = |name| std::env::var(name).ok().filter(|value| !value.is_empty());
    if var(INSIDE).is_some() || var(WATCH).is_some_and(|watch| watch == "0") {
        return None;
    }
    let (socket, member) = (var(SOCKET)?, var("COLLAB_MEMBER")?);
    let args: Vec<&str> = args.iter().map(|arg| arg.to_str()).collect::<Option<_>>()?;
    let mut report = match tool {
        "cargo" => cargo(&args)?,
        "go" => go(&args)?,
        _ => gh(&args, var("GH_REPO"))?,
    };
    // A program on a terminal draws for it, and a pipe would change that.
    if !report.run.is_ci() && (std::io::stdout().is_terminal() || std::io::stderr().is_terminal() || relay::one_file_twice()) {
        return None;
    }
    report.member = member;
    report.out = relay::target(libc::STDOUT_FILENO).filter(|(_, file)| *file).map(|(id, _)| id);
    Some((socket, report))
}

/// None when collab does not answer.
fn tell(socket: &str, report: &Report) -> Option<UnixStream> {
    let mut stream = ipc::connect_now(Path::new(socket)).ok()?;
    stream.set_nonblocking(true).ok()?;
    let line = format!("{HELLO}{}\n", serde_json::to_string(report).ok()?);
    // The buffer of a new socket has room for the whole line.
    (stream.write(line.as_bytes()).ok()? == line.len()).then_some(stream)
}

/// collab reads the session and the folder from the process that connects,
/// and a short `gh` call can end before that. So this one connects in its
/// place, and lives until collab has closed the connection.
fn tell_and_wait(socket: &str, report: &Report) {
    let Some(mut stream) = tell(socket, report) else { return };
    let _ = stream.shutdown(Shutdown::Write);
    if stream.set_nonblocking(false).is_ok() && stream.set_read_timeout(Some(WAIT)).is_ok() {
        let _ = stream.read(&mut [0]);
    }
}

/// Sends the newest progress, at most one line in `EVERY`, and the last one
/// also when nothing comes after it. A collab that does not read never
/// holds up the run: a value it has no room for is replaced by a newer one,
/// and a line that went only in part closes the connection.
fn send(mut stream: UnixStream, progress: &Receiver<Progress>) {
    let mut held = None;
    let mut next = Instant::now();
    loop {
        let got = match held {
            Some(_) => progress.recv_timeout(next.saturating_duration_since(Instant::now())),
            None => progress.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let over = got == Err(RecvTimeoutError::Disconnected);
        held = got.ok().or(held);
        let Some(line) = held.as_ref().filter(|_| over || Instant::now() >= next).and_then(|held| serde_json::to_string(held).ok()) else {
            if over {
                return;
            }
            continue;
        };
        let line = format!("{line}\n");
        match stream.write(line.as_bytes()) {
            Ok(wrote) if wrote == line.len() => held = None,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            _ => return,
        }
        if over {
            return;
        }
        next = Instant::now() + EVERY;
    }
}

fn report(run: What) -> Report {
    Report { member: String::new(), run, package: None, number: None, repo: None, out: None }
}

fn cargo(args: &[&str]) -> Option<Report> {
    let mut args = args.iter().copied().peekable();
    args.next_if(|arg| arg.starts_with('+'));
    let run = loop {
        match args.next()? {
            "-v" | "-vv" | "--verbose" | "-q" | "--quiet" | "--locked" | "--offline" | "--frozen" => {}
            "--color" | "--config" | "-Z" | "-C" | "--manifest-path" => _ = args.next()?,
            arg if ["--color=", "--config=", "-Z", "-C", "--manifest-path="].iter().any(|flag| arg.starts_with(flag)) => {}
            "nextest" => break matches!(args.next()?, "run" | "r").then_some(What::CargoNextest)?,
            "test" | "t" => break What::CargoTest,
            "clippy" => break What::CargoClippy,
            "build" | "b" => break What::CargoBuild,
            "check" | "c" => break What::CargoCheck,
            _ => return None,
        }
    };
    let mut packages = Vec::new();
    while let Some(arg) = args.next().filter(|arg| *arg != "--") {
        match arg {
            "-p" | "--package" => packages.extend(args.next()),
            _ => packages.extend(arg.strip_prefix("--package=").or_else(|| arg.strip_prefix("-p"))),
        }
    }
    let package = match packages[..] {
        [name] if valid_package(name) => Some(name.to_owned()),
        _ => None,
    };
    Some(Report { package, ..report(run) })
}

fn go(args: &[&str]) -> Option<Report> {
    Some(report(match *args.first()? {
        "test" => What::GoTest,
        "build" => What::GoBuild,
        "vet" => What::GoVet,
        _ => return None,
    }))
}

/// `repo` is the one that gh takes from its environment. A call without a
/// number is none, for no argument says which run it reads: `gh run list`
/// selects no run, `gh run view` and `gh run watch` fail without a terminal,
/// and only gh's own answer has the run of `--job N` and the pull request of
/// `gh pr checks`. The latest run could be another one.
fn gh(args: &[&str], mut repo: Option<String>) -> Option<Report> {
    let mut words = Vec::new();
    let mut args = args.iter().copied();
    let mut job = false;
    while let Some(arg) = args.next() {
        job |= gh_job_flag(arg);
        match arg {
            "-R" | "--repo" => repo = Some(args.next()?.to_owned()),
            "-i" | "--interval" | "-j" | "--job" | "-a" | "--attempt" | "-q" | "--jq" | "-t" | "--template" | "--json" => _ = args.next()?,
            _ if arg.starts_with('-') => {
                if let Some(named) = arg.strip_prefix("--repo=").or_else(|| arg.strip_prefix("-R")) {
                    repo = Some(named.strip_prefix('=').unwrap_or(named).to_owned());
                }
            }
            _ => words.push(arg),
        }
    }
    let (run, number) = match words[..] {
        ["run", "watch", number] => (What::GhRunWatch, number),
        ["run", "view", number] if !job => (What::GhRunView, number),
        ["pr", "checks", number] => (What::GhPrChecks, number),
        _ => return None,
    };
    let number = number.parse().ok().filter(|n: &u64| *n > 0 && number.bytes().all(|b| b.is_ascii_digit()))?;
    // Without its repository the number would name another run.
    if repo.as_deref().is_some_and(|repo| !valid_repo(repo)) {
        return None;
    }
    Some(Report { number: Some(number), repo, ..report(run) })
}

#[cfg(test)]
mod tests;
