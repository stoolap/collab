use super::*;
use std::fs;

fn request(folder: impl serde::Serialize) -> Value {
    json!({ "v": 1, "do": "start", "folder": folder })
}

#[test]
fn start_accepts_only_existing_readable_folders_and_never_reports_other_paths() {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("not a folder");
    fs::write(&file, "").unwrap();
    let cycle = home.path().join("another project");
    std::os::unix::fs::symlink(&cycle, &cycle).unwrap();
    let missing = home.path().join("missing");
    let mut remote = Remote::start(home.path());
    for (folder, expected) in [
        (missing.to_str().unwrap(), "no_such_folder"),
        ("./relative", "no_such_folder"),
        ("~someone/a", "no_such_folder"),
        (file.to_str().unwrap(), "not_a_folder"),
        (cycle.to_str().unwrap(), "cannot_read_folder"),
    ] {
        let answer = remote.ask(request(folder));
        assert_eq!(error(&answer), expected, "{answer}");
        assert!(!answer.to_string().contains(home.path().to_str().unwrap()), "{answer}");
    }
    assert!(!missing.exists());
    assert_eq!(remote.groups(), json!({"groups": [], "more": 0}));
}

#[test]
fn start_does_not_spawn_a_second_copy_of_a_running_group() {
    let home = tempfile::tempdir().unwrap();
    let paths = group(home.path(), "kite");
    serve(&paths, |_| Some(OPEN.into()));
    let mut remote = Remote::start(home.path());
    let listed = remote.groups()["groups"][0]["id"].clone();
    assert!(listed.is_string());
    assert_eq!(remote.ask(request(&paths.root)), json!({"id": listed}));
    assert!(!paths.data.join("remote-start.log").exists());
}

#[test]
fn start_reports_an_early_exit_without_waiting_for_the_start_deadline() {
    let home = tempfile::tempdir().unwrap();
    let paths = group(home.path(), "kite");
    let lock = fs::File::create(paths.data.join("project.lock")).unwrap();
    lock.try_lock().unwrap();
    let mut remote = Remote::launch(Command::new(env!("CARGO_BIN_EXE_collab")).env_clear().env("HOME", home.path()).env("COLLAB_HOME", home.path()));
    let at = Instant::now();
    assert_eq!(error(&remote.ask(request(&paths.root))), "could_not_start");
    assert!(at.elapsed() < Duration::from_secs(10));
    assert!(fs::read_to_string(paths.data.join("remote-start.log")).unwrap().contains("already"));
}

#[test]
fn a_member_cannot_request_a_start() {
    use std::io::Seek;
    let home = tempfile::tempdir().unwrap();
    let paths = group(home.path(), "kite");
    let mut input = tempfile::tempfile().unwrap();
    writeln!(input, "{}", request(&paths.root)).unwrap();
    input.rewind().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_collab"))
        .args(["web", "remote"])
        .env("COLLAB_MEMBER", "kite")
        .env("COLLAB_HOME", home.path())
        .stdin(input)
        .output()
        .unwrap();
    assert!(!output.status.success() && output.stdout.is_empty());
    assert!(!paths.data.join("remote-start.lock").exists());
}

#[cfg(feature = "embedded-web")]
#[test]
fn start_uses_the_login_path_and_survives_a_closed_relay_without_printing_codes() {
    fn script(file: &Path, body: &str) {
        fs::write(file, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fn until<T>(mut check: impl FnMut() -> Option<T>) -> T {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(found) = check() {
                return found;
            }
            assert!(Instant::now() < end, "the fixture did not become ready");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    struct Group(u32);
    impl Drop for Group {
        fn drop(&mut self) {
            // SAFETY: the peer is the detached group started for this fixture.
            unsafe { libc::kill(self.0 as i32, libc::SIGKILL) };
        }
    }

    let home = tempfile::tempdir_in("/tmp").unwrap();
    let paths = group(home.path(), "kite with '$");
    let lock = paths.data.join("remote-start.lock");
    fs::write(&lock, "\n").unwrap();
    let bin = home.path().join("only-in-login-path");
    fs::create_dir(&bin).unwrap();
    let shell = home.path().join("login-shell");
    script(&shell, "PATH=$LOGIN_BIN:/usr/bin:/bin\neval \"$3\"");
    let probe = home.path().join("claude-was-found");
    script(&bin.join("claude"), "if [ ! -f \"$PROBE\" ]; then echo $$ > \"$PROBE\"; exec /bin/sleep 30; fi\necho '{\"loggedIn\":false}'");
    let command = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_collab"));
        command.env_clear().env("HOME", home.path()).env("COLLAB_HOME", home.path()).env("PATH", "/usr/bin:/bin");
        command.env("SHELL", &shell).env("LOGIN_BIN", &bin).env("PROBE", &probe).env("COLLAB_NO_UPDATE", "1");
        command
    };
    let mut one = Remote::launch(&mut command());
    let mut two = Remote::launch(&mut command());
    one.send(&request("~/projects/kite with '$").to_string());
    two.send(&request(&paths.root).to_string());
    let first = one.read();
    let peer = || collab::platform::ipc::peer_pid(&UnixStream::connect(&paths.sock).unwrap()).unwrap();
    let child = Group(peer());
    assert_eq!(first["id"].as_str().unwrap().len(), 16, "{first}");
    assert_eq!(two.read(), first);
    assert_eq!(collab::platform::proc::session_of(child.0), Some(child.0));
    drop(one.input.take());
    assert!(one.child.wait().unwrap().success());
    assert_eq!(peer(), child.0);
    let descendant = Group(until(|| fs::read_to_string(&probe).ok()?.trim().parse().ok()));
    // Pairing is still available. It is the only path that generates a code.
    let relay = Folder::new();
    let proof = two.listen(&relay);
    assert_eq!(relay.first(), proof);
    assert_eq!(two.groups()["groups"][0]["id"], first["id"]);
    let pair = two.open(&first["id"]);
    let code = pair["code"].as_str().unwrap_or_else(|| panic!("{pair}"));
    assert_eq!(code.len(), 6);
    let log = fs::read_to_string(paths.data.join("remote-start.log")).unwrap();
    assert_eq!(log.matches("Building the web page").count(), 1, "{log}");
    assert!(!log.contains("Pairing code:") && !log.contains(code), "{log}");
    assert_eq!(peer(), child.0);
    drop(two.input.take());
    assert!(two.child.wait().unwrap().success());
    relay.assert_gone();

    // A provider process outlives this SIGKILL. It must not keep the launch
    // lock or stop the next `start` from starting a new group.
    let previous = child.0;
    drop(child);
    let file = fs::OpenOptions::new().read(true).write(true).open(&lock).unwrap();
    until(|| file.try_lock().ok());
    drop(file);
    // SAFETY: signal 0 checks the fixture's provider process without changing it.
    assert_eq!(unsafe { libc::kill(descendant.0 as i32, 0) }, 0);
    let mut next = Remote::launch(&mut command());
    let answer = next.ask(request(&paths.root));
    let restarted = Group(peer());
    assert_ne!(restarted.0, previous);
    assert_eq!(answer, first);
}
