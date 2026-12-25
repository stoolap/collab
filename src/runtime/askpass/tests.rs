use super::*;
use std::process::Stdio;

/// `personal` with a sudo that only says its arguments: no real sudo runs.
fn sudo(line: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("sudo");
    std::fs::write(&fake, "#!/bin/sh\necho \"fake $*\"\nexit 3\n").unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths([dir.path().to_owned(), "/usr/bin".into(), "/bin".into()]).unwrap();
    let out = crate::platform::command_shell::personal(line).env("PATH", path).output().unwrap();
    assert_eq!((out.status.code(), out.stderr.is_empty()), (Some(3), true));
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn the_person_s_sudo_asks_through_the_helper_but_for_stdin() {
    assert_eq!(sudo("sudo true"), "fake -A true\n");
    assert_eq!(sudo("sudo -u root -n sh -c 'a  b' -S"), "fake -A -u root -n sh -c a  b -S\n");
    assert_eq!(sudo("sudo A=1 grep -S x"), "fake -A A=1 grep -S x\n");
    assert_eq!(sudo("sudo -- -S"), "fake -A -- -S\n");
    for stdin in ["sudo -S true", "sudo -u root -S true", "sudo -nS true", "sudo --stdin true"] {
        assert_eq!(sudo(stdin), format!("fake {}\n", stdin.trim_start_matches("sudo ")));
    }
}

#[test]
fn a_prompt_is_plain_text_of_a_limited_length() {
    assert_eq!(plain("\u{1b}[2J[sudo] pass\u{202e}word:\r\n", PROMPT_CHARS), "[2J[sudo] password:");
    assert_eq!(plain("two\nlines", PROMPT_CHARS), "two\nlines");
    assert_eq!(plain(&"é".repeat(5000), PROMPT_CHARS).chars().count(), PROMPT_CHARS);
}

#[test]
fn only_ssh_s_hint_makes_a_question_a_known_yes_or_no() {
    let kind = |prompt: &str, confirm| Question { shell: 1, caller: None, prompt: plain(prompt, PROMPT_CHARS), confirm, answer: mpsc::channel().0 }.kind();
    let host = "The authenticity of host 'kite.example (192.0.2.7)' can't be established.\n";
    let sure = "Are you sure you want to continue connecting (yes/no/[fingerprint])? ";
    assert_eq!(kind("Add key kite to agent?", true), Kind::Confirm);
    assert_eq!(kind(&format!("{host}{sure}"), true), Kind::Confirm);
    for text in [
        &format!("{host}{sure}"),
        &format!("{host}Are you sure you want to continue connecting (yes/no)? "),
        "Please type 'yes' or 'no': ",
        "Please type 'yes', 'no' or the fingerprint: ",
        // A program that copies the text gets no more than other words.
        "The authenticity of host 'x' wants your password (yes/no)?",
    ] {
        assert_eq!(kind(text, false), Kind::HostKey, "{text}");
    }
    for text in [
        "[sudo] password for ada: ",
        host,
        sure,
        &format!("(ada@kite.example) {host}{sure}"),
        &format!("{host}{sure}Password: "),
        &format!("{host}{}{sure}", "x".repeat(PROMPT_CHARS)),
        "Please type 'yes' and your password: ",
        "Add key kite to agent?",
        "",
    ] {
        assert_eq!(kind(text, false), Kind::Password, "{text}");
    }
}

fn sleeper(askpass: &Askpass, ask: impl Fn(Question) + Send + Sync + 'static) -> Child {
    askpass.start(Command::new("sleep").arg("60").stdout(Stdio::null()), ask).unwrap()
}

fn kill(mut child: Child) {
    let _ = proc::kill_group(child.id());
    let _ = child.wait();
    proc::ended(child.id());
}

#[test]
fn only_a_running_command_s_session_gets_a_question() {
    let askpass = Askpass::default();
    let (tx, asked) = mpsc::channel();
    let shell = sleeper(&askpass, move |question| tx.send(question).unwrap());
    let pid = shell.id();
    let ask = |helper| askpass.ask(b"4\n", &b"Pass"[..], helper, || false);

    // A member's command, in a group of its own but not in the session.
    let mut member = proc::spawn_tied(Command::new("sleep").arg("60")).unwrap();
    for other in [Some(member.id()), Some(std::process::id()), None] {
        assert_eq!(ask(other), Err(NOT_YOURS));
    }
    let _ = member.kill();
    let _ = member.wait();
    proc::ended(member.id());
    assert!(asked.try_recv().is_err());

    std::thread::scope(|s| {
        let got = s.spawn(|| ask(Some(pid)));
        let question = asked.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!((question.shell, question.prompt.as_str()), (pid, "Pass"));
        assert!(!question.confirm);
        question.answer.send("fake".into()).unwrap();
        assert_eq!(got.join().unwrap(), Ok("fake".into()));
        for wrong in [&b"4 other\n"[..], b"4 confirm more\n", b"5000\n", b"\n"] {
            assert_eq!(askpass.ask(wrong, &b"Pass"[..], Some(pid), || false), Err(OLD_COLLAB));
        }
        let got = s.spawn(|| askpass.ask(b"4 confirm\n", &b"Sure"[..], Some(pid), || false));
        assert!(asked.recv_timeout(Duration::from_secs(5)).unwrap().confirm);
        assert_eq!(got.join().unwrap(), Err(NO_ANSWER));

        // A dropped question, its command's end and collab's end are a no.
        let got = s.spawn(|| ask(Some(pid)));
        drop(asked.recv_timeout(Duration::from_secs(5)).unwrap());
        assert_eq!(got.join().unwrap(), Err(NO_ANSWER));
        let got = s.spawn(|| askpass.ask(b"4\n", &b"Pass"[..], Some(pid), || true));
        let held = asked.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(got.join().unwrap(), Err(NO_ANSWER));
        drop(held);
        let got = s.spawn(|| ask(Some(pid)));
        let held = asked.recv_timeout(Duration::from_secs(5)).unwrap();
        askpass.end(pid);
        assert_eq!(got.join().unwrap(), Err(NO_ANSWER));
        drop(held);
    });
    // It still runs, as something it left in the background would.
    assert_eq!(ask(Some(pid)), Err(NOT_YOURS));
    assert!(asked.try_recv().is_err());
    assert_eq!(askpass.state().waiting, 0);
    kill(shell);
}

#[test]
fn the_questions_that_wait_have_a_limit() {
    let askpass = Askpass::default();
    let shell = sleeper(&askpass, |_| ());
    let waiting: Vec<_> = (0..WAITING).map(|_| askpass.admit(Some(shell.id())).map_err(drop).unwrap().2).collect();
    assert_eq!(askpass.admit(Some(shell.id())).map(drop), Err(TOO_MANY));
    drop(waiting);
    assert!(askpass.admit(Some(shell.id())).is_ok());
    kill(shell);
}

#[test]
fn the_kernel_names_the_caller_and_root() {
    let me = proc::caller_of(std::process::id()).unwrap();
    assert!(!me.name.is_empty() && !me.root, "{me:?}");
    // A process that init or launchd started, seen by a person who is not root.
    let mut child = Command::new("sleep").arg("60").spawn().unwrap();
    let test = proc::caller_of(child.id()).unwrap();
    assert!(std::env::current_exe().unwrap().file_name().unwrap().to_str().unwrap().starts_with(&test.name), "{test:?}");
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(proc::caller_of(u32::MAX), None);
}
