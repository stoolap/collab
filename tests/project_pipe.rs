//! The project pipe between real processes.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::channel;
use std::thread;
use std::time::{Duration, Instant};

use collab::platform::ipc::project::{Kind, Queue, Reader, Record, claim, start};

const ROOT: &str = "COLLAB_PROJECT_PIPE_TEST";
const LONG: Duration = Duration::from_secs(15);

fn entry(name: &str, root: &Path) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--exact", name, "--nocapture"]).env(ROOT, root).stdin(Stdio::null()).stderr(Stdio::null());
    command
}

fn root() -> Option<PathBuf> {
    std::env::var_os(ROOT).map(PathBuf::from)
}

fn until(check: impl Fn() -> bool) {
    let end = Instant::now() + LONG;
    while !check() {
        assert!(Instant::now() < end, "timed out");
        thread::sleep(Duration::from_millis(10));
    }
}

/// The test harness prints before an entry runs. Skip that text.
fn skip_harness(input: &mut impl Read) -> io::Result<()> {
    let mut byte = [1];
    while byte[0] != 0 {
        input.read_exact(&mut byte)?;
    }
    Ok(())
}

#[test]
fn worker_entry() {
    let Some(root) = root() else { return };
    if root.join("silent").exists() {
        loop {
            thread::park();
        }
    }
    let (input, output) = claim().unwrap();
    println!("this must not reach the pipe");
    // The child gets each standard stream this process has.
    let mut child = entry("child_entry", &root).stdin(Stdio::inherit()).stdout(Stdio::inherit()).spawn().unwrap();
    until(|| root.join("child").exists());
    let queue = Queue::default();
    let writer = {
        let queue = queue.clone();
        thread::spawn(move || queue.write_to(output))
    };
    queue.send(Record::new(Kind::Running, 0, b"ready".to_vec())).unwrap();
    let mut reader = Reader::open(input).unwrap();
    assert_eq!(reader.record().unwrap().unwrap().kind, Kind::Stop);
    queue.send(Record::new(Kind::Outcome, 0, Vec::new())).unwrap();
    queue.finish();
    writer.join().unwrap().unwrap();
    assert!(child.try_wait().unwrap().is_none());
    std::process::exit(0);
}

#[test]
fn child_entry() {
    let Some(root) = root() else { return };
    println!("nor must this");
    fs::write(root.join("child"), []).unwrap();
    until(|| root.join("end").exists());
    fs::write(root.join("ended"), []).unwrap();
}

#[cfg(unix)]
#[test]
fn supervisor_entry() {
    let Some(root) = root() else { return };
    let mut worker = entry("worker_entry", &root);
    collab::platform::ipc::project::relay(&mut worker).unwrap();
    println!("nor must this");
    let mut worker = worker.spawn().unwrap();
    std::process::exit(worker.wait().unwrap().code().unwrap());
}

/// What the desktop starts: on Unix the supervisor, which has the pipe on
/// its standard output only.
const PROJECT: &str = if cfg!(unix) { "supervisor_entry" } else { "worker_entry" };

/// Run one project to its end while its child stays alive.
fn run() {
    let root = tempfile::tempdir().unwrap();
    let (mut project, mut input, output) = start(&mut entry(PROJECT, root.path()), Command::spawn).unwrap();
    let queue = Queue::default();
    let writer = {
        let queue = queue.clone();
        thread::spawn(move || queue.write_to(output))
    };
    let (send, receive) = channel();
    let commands = queue.clone();
    thread::spawn(move || {
        skip_harness(&mut input).unwrap();
        // The skipped byte began the mark.
        let mut reader = Reader::open((&[0][..]).chain(input)).unwrap();
        while let Some(record) = reader.record().unwrap() {
            if record.kind == Kind::Running {
                commands.send(Record::new(Kind::Stop, 0, Vec::new())).unwrap();
            }
            send.send((record.kind, record.body)).unwrap();
        }
    });
    let mut got = Vec::new();
    // The channel closes at the end of the stream.
    loop {
        match receive.recv_timeout(LONG) {
            Ok(record) => got.push(record),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(e) => panic!("the stream did not end: {e}"),
        }
    }
    assert_eq!(got, [(Kind::Running, b"ready".to_vec()), (Kind::Outcome, Vec::new())]);
    assert!(project.wait().unwrap().success());
    queue.close();
    let _ = writer.join().unwrap();
    // The child must see its mark before the directory goes.
    fs::write(root.path().join("end"), []).unwrap();
    until(|| root.path().join("ended").exists());
}

#[test]
fn a_project_keeps_its_pipe_from_its_output_and_its_children() {
    run();
}

#[test]
fn projects_that_start_together_do_not_hold_each_others_ends() {
    let long = tempfile::tempdir().unwrap();
    fs::write(long.path().join("silent"), []).unwrap();
    thread::scope(|scope| {
        let held: Vec<_> = (0..4).map(|_| scope.spawn(|| start(&mut entry("worker_entry", long.path()), Command::spawn).unwrap())).collect();
        let runs: Vec<_> = (0..4).map(|_| scope.spawn(run)).collect();
        let ended: Vec<_> = runs.into_iter().map(|run| run.join()).collect();
        for project in held {
            stop(&mut project.join().unwrap().0);
        }
        assert!(ended.iter().all(Result::is_ok));
    });
}

#[test]
fn a_start_with_no_first_record_ends_with_the_process() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("silent"), []).unwrap();
    let (mut project, mut input, _output) = start(&mut entry("worker_entry", root.path()), Command::spawn).unwrap();
    let (send, opened) = channel();
    thread::spawn(move || send.send(skip_harness(&mut input).and_then(|()| Reader::open(input).map(drop))).unwrap());
    assert!(opened.recv_timeout(Duration::from_millis(300)).is_err(), "a silent project opened");
    stop(&mut project);
    assert_eq!(opened.recv_timeout(LONG).unwrap().unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
}

fn stop(project: &mut Child) {
    project.kill().unwrap();
    project.wait().unwrap();
}
