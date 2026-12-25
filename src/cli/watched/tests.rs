use super::*;
use std::io::Read;

/// The run of `line`, then its package, number and repository.
fn read(line: &str) -> Option<(String, String)> {
    let words: Vec<&str> = line.split(' ').collect();
    let found = match words[0] {
        "cargo" => cargo(&words[1..]),
        "go" => go(&words[1..]),
        _ => gh(&words[1..], None),
    }?;
    let run = serde_json::to_value(found.run).unwrap().as_str().unwrap().to_owned();
    let more = [found.package, found.number.map(|n| n.to_string()), found.repo];
    Some((run, more.into_iter().flatten().collect::<Vec<_>>().join(" ")))
}

#[test]
fn the_runs_to_watch_are_known_by_their_arguments() {
    for (line, run, more) in [
        ("cargo nextest run", "cargo nextest run", ""),
        ("cargo +1.80 --color always -Zfoo --config a=b nextest r -p collab --no-fail-fast", "cargo nextest run", "collab"),
        ("cargo test --package=a_b", "cargo test", "a_b"),
        ("cargo -q t -pa-b x", "cargo test", "a-b"),
        ("cargo clippy -q --all-targets -- -D warnings -p x", "cargo clippy", ""),
        ("cargo build --release", "cargo build", ""),
        ("cargo --manifest-path test check", "cargo check", ""),
        // two, or no crate's name
        ("cargo test -p a -p b", "cargo test", ""),
        ("cargo test -p a@1.0", "cargo test", ""),
        ("go test ./... -run X", "go test", ""),
        ("go build", "go build", ""),
        ("go vet .", "go vet", ""),
        ("gh run watch 51 --exit-status -i 30", "gh run watch", "51"),
        ("gh run view -R o/r.x 51 --log-failed", "gh run view", "51 o/r.x"),
        ("gh run view 51 --json jobs --repo=o/r", "gh run view", "51 o/r"),
        ("gh -Ro/r pr checks 7 --watch", "gh pr checks", "7 o/r"),
    ] {
        assert_eq!(read(line), Some((run.into(), more.into())), "{line}");
    }
    for line in [
        "cargo",
        "cargo --version",
        "cargo fmt --check",
        "cargo run test",
        "cargo --list test",
        "cargo nextest list",
        "cargo nextest",
        "go",
        "go version",
        "go run test",
        "gh run list",
        "gh run list --limit 1 --json databaseId,status",
        "gh run watch",
        "gh run view",
        "gh run view ",
        "gh run view --job 9",
        "gh run view 99 --job 700",
        "gh run view 99 --job=700",
        "gh run view 99 -j 700",
        "gh run view 99 -j700",
        "gh run view 99 -j=700",
        "gh run view 99 -vj700",
        "gh pr checks --watch",
        "gh run watch 5 6",
        "gh run view abc",
        "gh run view +5",
        "gh run view 0",
        "gh run view 99999999999999999999999",
        "gh pr checks my-branch",
        "gh pr checks https://github.com/o/r/pull/7",
        "gh pr view 7",
        "gh run view 5 -R host/o/r",
        "gh run view 5 -R o",
        "gh run view 5 -R o/..",
        "gh run view 5 -R",
    ] {
        assert_eq!(read(line), None, "{line}");
    }
    let from_env = |repo: &str| gh(&["run", "view", "5"], Some(repo.into())).map(|r| r.repo);
    assert_eq!(from_env("o/r"), Some(Some("o/r".into())));
    assert_eq!(from_env("host/o/r"), None);
    assert_eq!(gh(&["run", "view", "5", "-R", "a/b"], Some("x".into())).unwrap().repo.as_deref(), Some("a/b"));
}

#[test]
fn only_the_three_names_are_tools() {
    for (name, found) in [("cargo", Some("cargo")), ("/x/gh", Some("gh")), ("go", Some("go")), ("collab", None), ("cargo-nextest", None)] {
        assert_eq!(tool(Some(OsStr::new(name))), found);
    }
    assert_eq!(tool(None), None);
}

/// A collab that does not read: the newest value waits for room, and each
/// line that it reads later is whole.
#[test]
fn a_full_connection_neither_blocks_nor_breaks_a_line() {
    let (stream, mut collab) = UnixStream::pair().unwrap();
    stream.set_nonblocking(true).unwrap();
    let mut full = stream.try_clone().unwrap();
    while full.write(b"0123456\n").is_ok() {}
    drop(full);
    let (tx, rx) = mpsc::channel();
    let sender = thread::spawn(move || send(stream, &rx));
    let at = |done| Progress::Testing { done, total: Some(9), failed: 0 };
    (1..=5).for_each(|done| tx.send(at(done)).unwrap());
    thread::sleep(EVERY * 2);
    assert!(!sender.is_finished());
    let mut room = vec![0; 1 << 20];
    let read = collab.read(&mut room).unwrap();
    thread::sleep(EVERY * 3);
    tx.send(at(9)).unwrap();
    drop(tx);
    sender.join().unwrap();
    let mut rest = room[..read].to_vec();
    collab.read_to_end(&mut rest).unwrap();
    let text = String::from_utf8(rest).unwrap();
    let lines: Vec<&str> = text.lines().filter(|line| *line != "0123456").collect();
    assert_eq!(lines, [5, 9].map(|done| serde_json::to_string(&at(done)).unwrap()));
}

#[test]
fn the_end_of_a_run_does_not_wait_for_a_collab_that_reads_nothing() {
    let (stream, _collab) = UnixStream::pair().unwrap();
    stream.set_nonblocking(true).unwrap();
    while (&stream).write(b"0123456\n").is_ok() {}
    let (tx, rx) = mpsc::channel();
    tx.send(Progress::Testing { done: 1, total: Some(1), failed: 0 }).unwrap();
    drop(tx);
    let start = Instant::now();
    send(stream, &rx);
    assert!(start.elapsed() < EVERY);
}
