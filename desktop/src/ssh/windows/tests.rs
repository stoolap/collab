//! The real `ssh.exe`. The ignored tests need a trial SSH server that takes
//! the fake secrets below, and these variables: `COLLAB_SSH_TRIAL` (a folder
//! with the ssh settings `config`) and `COLLAB_SSH_HELPER` (the built app).
//! No file of the person is used.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::Duration;

use super::super::{Connection, Failure, Host, Hosts, Ports, Prompt};
use super::{PIPE_KINDS, client};

const WAIT: Duration = Duration::from_secs(20);
const PASSWORD: &str = "fake-3295-password";
const PHRASE: &str = "fake-3295-phrase";

/// Settings that keep `ssh.exe` away from the person's own files.
pub(in crate::ssh) fn settings() -> Vec<PathBuf> {
    std::env::var_os("COLLAB_SSH_TRIAL").map_or_else(Vec::new, |dir| vec!["-F".into(), Path::new(&dir).join("config")])
}

fn trial() -> PathBuf {
    std::env::var_os("COLLAB_SSH_TRIAL").expect("COLLAB_SSH_TRIAL names the trial's folder").into()
}

fn hosts() -> Hosts {
    // The SSH server of `win` leaves this one, and the trial must not depend on it.
    // SAFETY: nextest runs each test in its own process, and no other thread runs now.
    unsafe { std::env::set_var(PIPE_KINDS, "0,1") };
    Hosts::with(client().unwrap(), std::env::var_os("COLLAB_SSH_HELPER").expect("COLLAB_SSH_HELPER names the app").into())
}

enum Answer {
    Yes(bool),
    Secret(&'static str),
}

fn answer(prompts: &Receiver<Prompt>, text: &str, with: &Answer) {
    match (prompts.recv_timeout(WAIT).unwrap(), with) {
        (Prompt::YesNo { text: got, answer }, Answer::Yes(yes)) if got.contains(text) => answer.send(*yes),
        (Prompt::Secret { text: got, answer }, Answer::Secret(secret)) if got.contains(text) => answer.send((*secret).into()),
        (Prompt::YesNo { text: got, .. } | Prompt::Secret { text: got, .. }, _) => panic!("{got}, not {text}"),
    }
}

/// Connects to `host` of the trial's settings with these questions, in order.
fn connect(hosts: &Hosts, host: &str, questions: &[(&str, Answer)]) -> Result<Connection, Failure> {
    let (send, prompts) = channel();
    let (host, attempt) = (Host::parse(host).unwrap(), hosts.attempt());
    thread::scope(|scope| {
        let connecting = scope.spawn(|| hosts.connect(&host, &Ports::default(), &attempt, move |prompt| _ = send.send(prompt)));
        for (text, with) in questions {
            answer(&prompts, text, with);
        }
        let connection = connecting.join().unwrap();
        assert!(prompts.try_recv().is_err(), "it asked more than once");
        connection
    })
}

fn holds(dir: &Path, secret: &str) -> bool {
    fs::read_dir(dir).unwrap().any(|entry| {
        let path = entry.unwrap().path();
        if path.is_dir() { holds(&path, secret) } else { fs::read(&path).unwrap_or_default().windows(secret.len()).any(|part| part == secret.as_bytes()) }
    })
}

#[test]
fn only_the_client_of_windows_starts() {
    let ssh = client().unwrap();
    assert!(ssh.is_absolute() && ssh.ends_with(r"OpenSSH\ssh.exe"), "{}", ssh.display());
    let folder = tempfile::tempdir().unwrap();
    let hosts = Hosts::with(folder.path().join("ssh.exe"), "helper.exe".into());
    let failure = hosts.connect(&Host::parse("ultra").unwrap(), &Ports::default(), &hosts.attempt(), |_| panic!("it asked")).err().unwrap();
    assert_eq!(failure, Failure::NoClient);
    assert!(failure.text("ultra").unwrap().0.contains("OpenSSH Client"));
}

#[test]
#[ignore = "needs a trial SSH server"]
fn each_question_of_ssh_arrives_once() {
    let hosts = hosts();
    let known = || ("(yes/no", Answer::Yes(true));
    // Each host of the settings has its own file of known hosts.
    assert_eq!(connect(&hosts, "untrusted", &[("SHA256:", Answer::Yes(false))]).err(), Some(Failure::NotTrusted));
    for (host, text, secret) in [("password", "password:", PASSWORD), ("keyboard", "Trial code:", PASSWORD), ("key", "Enter passphrase for key", PHRASE)] {
        let mut connection = connect(&hosts, host, &[known(), (text, Answer::Secret(secret))]).unwrap_or_else(|failure| panic!("{host}: {failure:?}"));
        let groups = connection.groups(None).unwrap_or_else(|failure| panic!("{host}: {failure:?}"));
        assert_eq!(groups.rows.len(), 1, "{host}");
    }
    let wrong = || ("password:", Answer::Secret("wrong"));
    assert_eq!(connect(&hosts, "denied", &[known(), wrong()]).err(), Some(Failure::PermissionDenied));
    for secret in [PASSWORD, PHRASE] {
        assert!(!holds(&trial(), secret), "a secret is in a file");
    }
}

#[test]
#[ignore = "needs a trial SSH server"]
fn a_group_opens_and_cancel_ends_an_open_question() {
    let hosts = hosts();
    let mut connection = connect(&hosts, "open", &[]).unwrap_or_else(|failure| panic!("{failure:?}"));
    let id = connection.groups(None).unwrap().rows[0].id.clone();
    assert!(connection.open(&id).is_ok_and(|code| code.digits().len() == 6));
    drop(connection);

    let (send, prompts) = channel();
    let (host, attempt) = (Host::parse("cancel").unwrap(), hosts.attempt());
    thread::scope(|scope| {
        let connecting = scope.spawn(|| hosts.connect(&host, &Ports::default(), &attempt, move |prompt| _ = send.send(prompt)));
        let question = prompts.recv_timeout(WAIT).unwrap();
        attempt.cancel();
        assert_eq!(connecting.join().unwrap().err(), Some(Failure::Cancelled));
        drop(question);
    });
    assert!(prompts.try_recv().is_err(), "it asked again");
}
