use std::io::{BufRead, BufReader, Write};
use std::process::Command;
use std::sync::mpsc;

use serde_json::{json, value::to_raw_value};

use super::*;
use crate::platform::{ipc, paths::Paths};
use crate::runtime::server::{Local, start};

fn request(paths: &Paths, worktree: &std::path::Path, words: &[&str]) -> BufReader<Stream> {
    let mut stream = ipc::connect(&paths.sock).unwrap();
    ipc::read_timeout(&stream, Some(Duration::from_secs(10))).unwrap();
    stream.write_all(HELLO.as_bytes()).unwrap();
    write_line(&mut stream, &Request { member: "ann".into(), words: words.iter().map(|s| (*s).into()).collect(), dir: worktree.into() }).unwrap();
    BufReader::new(stream)
}

fn read(reader: &mut BufReader<Stream>) -> String {
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    serde_json::from_str::<Reply>(&line).unwrap().text
}

fn call(local: &mut Local, name: &str, id: &str, args: serde_json::Value) -> String {
    let args = to_raw_value(&args).unwrap();
    let (text, bad) = local.call(name, Some(&args), id, &AtomicBool::new(false));
    assert!(!bad, "{text}");
    text
}

#[test]
fn code_map_accepts_long_word_questions_but_keeps_the_byte_bound() {
    assert!(valid_question(&vec!["word".into(); 25]));
    assert!(!valid_question(&vec!["word".into(); 257]));
    assert!(!valid_question(&["one\ntwo".into()]));
}

#[test]
fn code_map_socket_records_a_partial_result_without_its_words() {
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::new(temp.path().to_owned(), temp.path().join("sock"));
    let (hub, server) = start(&paths).unwrap();
    let worktree = paths.data.join("worktrees/ann");
    std::fs::create_dir_all(&worktree).unwrap();
    assert!(Command::new("git").current_dir(&worktree).args(["init", "-q"]).status().unwrap().success());
    std::fs::write(worktree.join("kite.rs"), "fn moss() {}\n").unwrap();
    let mut ann = Local::join(hub, &paths, "ann").unwrap();
    let text = read(&mut request(&paths, &worktree, &["moss", "fern"]));
    assert!(text.starts_with("Partial matches:"), "{text}");
    let table = call(&mut ann, "query", "rows", json!({"sql":"SELECT result, reply_bytes FROM code_calls"}));
    assert!(table.contains(&format!("partial | {}", text.len())), "{table}");
    assert!(!table.contains("moss") && !table.contains("fern"));
    drop(ann);
    server.close().unwrap();
}

#[test]
fn code_map_socket_stays_open_for_other_members_and_counts_only_question_metadata() {
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::new(temp.path().to_owned(), temp.path().join("sock"));
    let (hub, server) = start(&paths).unwrap();
    let worktree = paths.data.join("worktrees/ann");
    std::fs::create_dir_all(&worktree).unwrap();
    assert!(Command::new("git").current_dir(&worktree).args(["init", "-q"]).status().unwrap().success());
    std::fs::write(worktree.join("hide_this_name.rs"), format!("fn unusual_symbol() {{}}\n/* {} */", "abc ".repeat(20_000))).unwrap();
    let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap();
    let mut bob = Local::join(hub.clone(), &paths, "bob").unwrap();
    call(&mut ann, "task", "t", json!({"title":"Find the parser", "claim":true}));

    for (phase, poll) in [("before", 1), ("during", 9)] {
        let (arrived, seen) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let polls = std::cell::Cell::new(0);
        *hub.code_questions.scan_probe.lock().unwrap() = Some(Box::new(move || {
            polls.set(polls.get() + 1);
            if polls.get() == poll {
                arrived.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(5)).unwrap();
            }
        }));
        let mut pending = request(&paths, &worktree, &["unusual_symbol"]);
        seen.recv_timeout(Duration::from_secs(5)).unwrap();
        let another = read(&mut request(&paths, &worktree, &["unusual_symbol"]));
        assert_eq!(another, "Wait for your other code question to end.");
        call(&mut bob, "post", phase, json!({"kind":"finding", "body":format!("A message {phase} the code scan.")}));
        hub.stop_checks(&["ann".into()]);
        release.send(()).unwrap();
        assert_eq!(read(&mut pending), "The person stopped the code question.");
    }

    call(&mut ann, "task", "t2", json!({"title":"Find the reader", "claim":true}));
    let text = read(&mut request(&paths, &worktree, &["unusual_symbol"]));
    assert!(text.contains("Definition: hide_this_name.rs:1-1"), "{text}");
    let table = call(&mut bob, "query", "rows", json!({"sql":"SELECT member, task, kind, result, reply_bytes FROM code_calls ORDER BY id"}));
    assert_eq!(table.lines().filter(|r| r.contains("ann | 1 | name | stopped | ")).count(), 2, "{table}");
    assert!(table.lines().any(|r| r.contains(&format!("ann | 2 | name | ok | {}", text.len()))), "{table}");
    assert!(!table.contains("unusual_symbol") && !table.contains("hide_this_name"), "{table}");
    drop((ann, bob));
    server.close().unwrap();
}
