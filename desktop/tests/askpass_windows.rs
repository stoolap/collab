//! The app as its own password helper on Windows: the job object of its
//! `ssh` says who may ask. The helper stands for `ssh.exe` here, as the
//! first process of its job.
#![cfg(windows)]

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use collab::platform::{ipc, proc};
use collab::runtime::askpass::{Askpass, Question, offer_program};

const APP: &str = env!("CARGO_BIN_EXE_collab-desktop");
const WAIT: Duration = Duration::from_secs(20);

/// One connection's pipe and its questions.
struct Pipe {
    path: PathBuf,
    askpass: Arc<Askpass>,
    stop: Arc<AtomicBool>,
    accepts: Option<JoinHandle<()>>,
}

impl Pipe {
    fn new(name: &str) -> Self {
        let path = PathBuf::from(format!("test-{name}-{}", std::process::id()));
        let listener = ipc::bind(&path).unwrap();
        assert!(ipc::bind(&path).is_err(), "another program can make the same pipe");
        let (askpass, stop) = (Arc::<Askpass>::default(), Arc::new(AtomicBool::new(false)));
        let (serves, stopping) = (askpass.clone(), stop.clone());
        let accepts = thread::spawn(move || {
            loop {
                let stream = ipc::next(&listener);
                if stopping.load(Ordering::Acquire) {
                    return;
                }
                let (askpass, stream) = (serves.clone(), stream.unwrap());
                thread::spawn(move || askpass.serve_helper(stream, || false));
            }
        });
        Self { path, askpass, stop, accepts: Some(accepts) }
    }

    /// A helper with the environment that `ssh.exe` of this pipe has.
    fn helper(&self, prompt: &str, hint: &str) -> Command {
        let mut command = Command::new(APP);
        command.arg(prompt).env("SSH_ASKPASS_PROMPT", hint).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        offer_program(&mut command, &self.path, Path::new(APP));
        command
    }

    fn start(&self, command: &mut Command) -> (Child, Receiver<Question>) {
        let (send, questions) = channel();
        (self.askpass.start_hidden(command, move |question| _ = send.send(question)).unwrap(), questions)
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _wake = ipc::wake(&self.path).unwrap();
        self.accepts.take().unwrap().join().unwrap();
    }
}

fn end(child: Child) -> Output {
    let pid = child.id();
    let output = child.wait_with_output().unwrap();
    proc::ended(pid);
    output
}

#[track_caller]
fn refused(output: &Output) {
    assert!(!output.status.success() && output.stdout.is_empty(), "{output:?}");
}

#[test]
fn the_app_is_its_own_password_helper() {
    let pipe = Pipe::new("helper");
    for (prompt, hint, answer) in [("Password: ", "", "fäke 1"), ("Allow \"C:\\a key\"?", "confirm", "yes")] {
        let (child, questions) = pipe.start(&mut pipe.helper(prompt, hint));
        let question = questions.recv_timeout(WAIT).unwrap();
        assert_eq!((question.prompt.as_str(), question.confirm, question.shell), (prompt.trim_end(), hint == "confirm", child.id()));
        question.answer.send(answer.into()).unwrap();
        let output = end(child);
        assert!(output.status.success() && output.stdout == format!("{answer}\n").as_bytes(), "{output:?}");
    }
    let (child, questions) = pipe.start(&mut pipe.helper("Touch your key", "none"));
    refused(&end(child));
    assert!(questions.try_recv().is_err(), "a text without a question asked");
}

#[test]
fn only_a_process_in_the_job_of_this_connection_asks() {
    let (pipe, other) = (Pipe::new("own"), Pipe::new("other"));
    let (child, questions) = pipe.start(&mut pipe.helper("Password:", ""));
    let question = questions.recv_timeout(WAIT).unwrap();

    // The helper of a second connection, and one that no `ssh` started.
    let (second, second_questions) = other.start(&mut pipe.helper("Password:", ""));
    refused(&end(second));
    refused(&pipe.helper("Password:", "").output().unwrap());
    // One that says nothing does not hold a thread.
    let mut said = String::new();
    ipc::connect(&pipe.path).unwrap().read_to_string(&mut said).unwrap();
    assert!(said.starts_with("error: "), "{said}");
    assert!(questions.try_recv().is_err() && second_questions.try_recv().is_err(), "it opened a question");

    question.answer.send("fake".into()).unwrap();
    assert_eq!(end(child).stdout, b"fake\n");
}

#[test]
fn the_end_of_the_job_ends_an_open_question() {
    let pipe = Pipe::new("end");
    let (child, questions) = pipe.start(&mut pipe.helper("Password:", ""));
    let question = questions.recv_timeout(WAIT).unwrap();
    pipe.askpass.end(child.id());
    proc::kill_group(child.id()).unwrap();
    refused(&end(child));
    let gone = (0..100).any(|_| {
        thread::sleep(Duration::from_millis(50));
        question.answer.send("late".into()).is_err()
    });
    assert!(gone, "the question still waits");
}
