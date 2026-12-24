// Copyright 2026 Stoolap Contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use std::time::{Duration, SystemTime};

use serde_json::json;

use super::*;

/// The id of made-up session `n`.
pub(crate) fn id(n: u32) -> String {
    format!("{n:08x}-1111-4222-8333-444444444444")
}

/// A person's message as Claude Code 2.1.358 writes it.
pub(crate) fn said(cwd: &str, entrypoint: &str, text: &str) -> Value {
    json!({"parentUuid": null, "isSidechain": false, "type": "user", "message": {"role": "user", "content": text},
        "uuid": "u", "userType": "external", "entrypoint": entrypoint, "cwd": cwd, "version": "2.1.358"})
}

/// Writes session `n` of `folder`, changed `ago` seconds ago.
pub(crate) fn write(folder: &Path, n: u32, ago: u64, lines: &[Value]) {
    fs::create_dir_all(folder).unwrap();
    let path = folder.join(id(n) + ".jsonl");
    let start = json!({"type": "mode", "mode": "normal", "sessionId": id(n)});
    fs::write(&path, [&start].into_iter().chain(lines).map(|l| format!("{l}\n")).collect::<String>()).unwrap();
    File::options().write(true).open(path).unwrap().set_modified(SystemTime::now() - Duration::from_secs(ago)).unwrap();
}

fn titles(folder: &Path, root: &Path) -> Vec<String> {
    list(folder, root, &[], &|| false).unwrap().into_iter().map(|s| s.title).collect()
}

#[test]
fn spawn_resume_names_a_folder_as_claude_code_does() {
    assert_eq!(folder_name("/tmp/w/my_proj.x"), "-tmp-w-my-proj-x");
    assert_eq!(folder_name(r"C:\Users\ann\demo"), "C--Users-ann-demo");
    // the hash of Claude Code's own function, over UTF-16 units
    let long = format!("/work/{}", "é𝒳a.".repeat(60));
    let name = folder_name(&long);
    assert!(name.len() == 207 && name.starts_with("-work----a----a-") && name.ends_with("-bcj2fl"), "{name}");
}

#[test]
fn spawn_resume_titles_a_session_from_what_its_file_has() {
    let dir = tempfile::tempdir().unwrap();
    let (folder, root) = (dir.path(), Path::new("/work/demo"));
    let user = |text: &str| said("/work/demo", "cli", text);
    write(folder, 1, 10, &[user("Draw a kite\nwith a tail")]);
    write(folder, 2, 20, &[user("Hello"), json!({"type": "ai-title", "aiTitle": "Kite plans"})]);
    write(
        folder,
        3,
        30,
        &[
            user("Hello"),
            json!({"type": "custom-title", "customTitle": "Old"}),
            json!({"type": "custom-title", "customTitle": "Mine"}),
            json!({"type": "ai-title", "aiTitle": "Later"}),
        ],
    );
    // a command, a note of Claude Code's own and a tool's result are no message
    let mut meta = user("Not this");
    meta["isMeta"] = json!(true);
    let mut result = user("");
    result["message"]["content"] = json!([{"type": "tool_result", "content": "Nor this"}]);
    let mut parts = user("");
    parts["message"]["content"] = json!([{"type": "text", "text": "Fold the paper"}]);
    write(folder, 4, 40, &[user("<command-name>/clear</command-name>"), meta, result, parts]);
    // its last prompt, then nothing
    write(folder, 5, 50, &[user("<command-name>/init</command-name>"), json!({"type": "last-prompt", "lastPrompt": "Go on"})]);
    write(folder, 6, 60, &[user("[Request interrupted by user]")]);
    // the format changed: a row without a title, and no error
    write(folder, 7, 70, &[json!({"parentUuid": null, "kind": "ask", "body": 7})]);
    assert_eq!(titles(folder, root), ["Draw a kite with a tail", "Kite plans", "Mine", "Fold the paper", "Go on", "", ""]);

    let rows = list(folder, root, &[id(1), id(2)], &|| false).unwrap();
    assert_eq!((rows[0].id.as_str(), rows.len()), (id(3).as_str(), 5));
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
    assert!((28..=40).contains(&(now - rows[0].changed)));
    assert!(list(&folder.join("none"), root, &[], &|| false).unwrap().is_empty());
}

#[test]
fn spawn_resume_stops_a_read_at_each_file() {
    let dir = tempfile::tempdir().unwrap();
    let (folder, root) = (dir.path(), Path::new("/work/demo"));
    for n in 0..20 {
        write(folder, n, u64::from(n), &[said("/work/demo", "cli", "Ask")]);
    }
    // stopped from the `after`th look on: how many looks it takes, and the end
    let run = |after: usize, read: &dyn Fn(&dyn Fn() -> bool) -> io::Result<()>| {
        let looks = std::cell::Cell::new(0);
        let end = read(&|| {
            looks.set(looks.get() + 1);
            looks.get() > after
        });
        (looks.get(), end.map_err(|e| e.kind()))
    };
    let listed = |stopped: &dyn Fn() -> bool| list(folder, root, &[], stopped).map(drop);
    let found = |stopped: &dyn Fn() -> bool| find(folder, root, &id(7), stopped).map(drop);
    // before the folder is opened, in its scan, and between two files' texts
    for after in [0, 5, 20, 30] {
        assert_eq!(run(after, &listed), (after + 1, Err(io::ErrorKind::Interrupted)));
    }
    // the search looks once more, before it opens the one file
    for after in [0, 5, 20, 21] {
        assert_eq!(run(after, &found), (after + 1, Err(io::ErrorKind::Interrupted)));
    }
    assert_eq!((run(41, &listed), run(22, &found)), ((41, Ok(())), (22, Ok(()))));
}

#[cfg(unix)]
#[test]
fn spawn_resume_takes_only_a_regular_file() {
    let dir = tempfile::tempdir().unwrap();
    let (folder, other, root) = (dir.path().join("here"), dir.path().join("other"), Path::new("/work/demo"));
    write(&folder, 1, 10, &[said("/work/demo", "cli", "Mine")]);
    write(&other, 2, 20, &[said("/work/else", "cli", "Not mine")]);
    let at = |n: u32| folder.join(id(n) + ".jsonl");
    std::os::unix::fs::symlink(other.join(id(2) + ".jsonl"), at(2)).unwrap();
    fs::create_dir(at(3)).unwrap();
    let pipe = std::ffi::CString::new(at(4).to_str().unwrap()).unwrap();
    // SAFETY: the path is a C string that lives through the call.
    assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
    assert_eq!(titles(&folder, root), ["Mine"]);
    for n in 2..=4 {
        for typed in [id(n), id(n)[..8].to_owned()] {
            assert_eq!(find(&folder, root, &typed, &|| false).unwrap(), None, "{typed}");
        }
        // one put there after the scan is not followed nor waited for
        assert!(open(&at(n)).is_err(), "{n}");
    }
    assert_eq!(find(&folder, root, "00000001", &|| false).unwrap(), Some(id(1)));
}

#[test]
fn spawn_resume_reads_a_bounded_part_of_a_long_file() {
    let dir = tempfile::tempdir().unwrap();
    let (folder, root) = (dir.path(), Path::new("/work/demo"));
    let filler = json!({"type": "attachment", "text": "x".repeat(PART as usize)});
    // a title past the start is at the end; one in the middle is not read
    write(folder, 1, 10, &[said("/work/demo", "cli", "First"), filler.clone(), json!({"type": "custom-title", "customTitle": "End"})]);
    write(folder, 2, 20, &[said("/work/demo", "cli", "First"), filler.clone(), json!({"type": "custom-title", "customTitle": "Middle"}), filler.clone()]);
    // a first message longer than the part
    let long = "y".repeat(PART as usize);
    write(folder, 3, 30, &[said("/work/demo", "cli", &long), json!({"type": "last-prompt", "lastPrompt": "Short"})]);
    write(folder, 4, 40, &[said("/work/demo", "sdk-cli", &long)]);
    assert_eq!(titles(folder, root), ["End", "First", "Short"]);
}

#[test]
fn spawn_resume_leaves_out_what_a_person_did_not_begin_here() {
    let dir = tempfile::tempdir().unwrap();
    let (folder, root) = (dir.path(), Path::new("/work/my.app"));
    let here = |e: &str| said("/work/my.app", e, "Ask");
    write(folder, 1, 10, &[here("cli")]);
    write(folder, 2, 20, &[here("sdk-cli")]);
    write(folder, 3, 30, &[here("sdk-ts")]);
    let mut side = here("cli");
    side["isSidechain"] = json!(true);
    write(folder, 4, 40, &[side]);
    let mut daemon = here("cli");
    daemon["sessionKind"] = json!("daemon-worker");
    write(folder, 5, 50, &[daemon]);
    // nothing said, and another project whose folder has the same name
    write(folder, 6, 60, &[]);
    write(folder, 7, 70, &[said("/work/my-app", "cli", "Other")]);
    fs::write(folder.join("notes.jsonl"), "{}").unwrap();
    fs::create_dir(folder.join(id(8) + ".jsonl")).unwrap();
    // text that only looks like the field does not count
    write(folder, 9, 80, &[said("/work/my.app", "cli", r#"Why "entrypoint":"sdk-cli"?"#)]);
    assert_eq!(titles(folder, root), ["Ask", r#"Why "entrypoint":"sdk-cli"?"#]);

    // by its id, a program's too, but not another project's
    let found = |typed: &str| find(folder, root, typed, &|| false).unwrap();
    assert_eq!(found(&id(1)), Some(id(1)));
    assert_eq!(found("00000002"), Some(id(2)));
    assert_eq!((found(&id(7)), found("0000000"), found("../../00000001"), found(&id(12))), (None, None, None, None));
    write(folder, 1 << 4, 90, &[here("cli")]);
    fs::copy(folder.join(id(1) + ".jsonl"), folder.join(id(1).replace("1111", "1112") + ".jsonl")).unwrap();
    assert_eq!((found("00000001"), found("00000001-1112")), (None, Some(id(1).replace("1111", "1112"))));
}

#[test]
fn spawn_resume_titles_cannot_write_to_the_terminal() {
    let dir = tempfile::tempdir().unwrap();
    let text = "Red \u{1b}[31mkite\u{1b}[0m\u{1b}]0;owned\u{7}\r\n\u{9b}2J\u{202e}up\u{0} \u{1b}Pq\u{1b}\\end";
    write(dir.path(), 1, 10, &[said("/work/demo", "cli", text)]);
    write(dir.path(), 2, 20, &[said("/work/demo", "cli", &"wide 漢 ".repeat(200))]);
    let titles = titles(dir.path(), Path::new("/work/demo"));
    assert_eq!(titles[0], "Red kite 2Jup end");
    assert!(titles.iter().flat_map(|t| t.chars()).all(|c| !crate::text::hidden(c)));
    assert!(titles[1].ends_with('…') && titles[1].chars().count() <= TITLE);
}

#[test]
#[ignore = "a measurement: 1,000 sessions, half of them a program's"]
fn spawn_resume_cost_of_a_thousand_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let filler = json!({"type": "attachment", "text": "x".repeat(140 << 10)});
    for n in 0..1000 {
        // the programs' first, so that each has to be left out
        let by = if n < 500 { "sdk-cli" } else { "cli" };
        write(dir.path(), n, u64::from(n), &[said("/work/demo", by, "Ask"), filler.clone(), json!({"type": "last-prompt", "lastPrompt": "Ask"})]);
    }
    let mut times: Vec<_> = (0..20)
        .map(|_| {
            let from = std::time::Instant::now();
            assert_eq!(titles(dir.path(), Path::new("/work/demo")).len(), LISTED);
            from.elapsed()
        })
        .collect();
    times.sort();
    println!("1,000 sessions of 140 KB, 500 left out: median {:?}, slowest {:?}", times[10], times[19]);
}
