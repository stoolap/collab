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

//! The command line's help, version and mistakes.

use std::process::Command;

/// collab run with `args`: its exit code, stdout and stderr.
fn collab(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_collab")).args(args).output().unwrap();
    (out.status.code().unwrap(), String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap())
}

#[cfg(feature = "packaged-cli")]
#[test]
fn the_packaged_cli_refuses_to_update_even_outside_the_package() {
    fn check(exe: &std::path::Path) {
        let out = Command::new(exe).arg("update").output().unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8(out.stderr).unwrap().contains("Update the Collab Desktop installation instead."));
    }

    let original = std::path::Path::new(env!("CARGO_BIN_EXE_collab"));
    check(original);
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join(original.file_name().unwrap());
    std::fs::copy(original, &copy).unwrap();
    check(&copy);
    #[cfg(unix)]
    {
        let link = dir.path().join("terminal-collab");
        std::os::unix::fs::symlink(&copy, &link).unwrap();
        check(&link);
    }
}

/// The flag goes before or after the count, and a group from before it says
/// what to do.
#[cfg(unix)]
#[test]
fn read_json_asks_the_group_and_names_an_older_one() {
    use std::io::{BufRead, Write};
    // a short path: a socket's is limited
    let home = tempfile::Builder::new().prefix("rj").tempdir_in("/tmp").unwrap();
    let root = collab::platform::paths::canonical(home.path()).unwrap().join("p");
    let id = collab::platform::paths::project_id(&root) >> 32;
    let data = home.path().join("p").join(format!("{id:08x}"));
    std::fs::create_dir_all(&data).unwrap();
    let listener = std::os::unix::net::UnixListener::bind(data.join("sock")).unwrap();
    let old = "The running Collab is too old for --json. Restart the group, then try again.";
    for (args, request, reply, want) in [
        (&["read", "--json"][..], "read-json ", "{\"id\":1}\n", (0, "{\"id\":1}\n", "")),
        (&["read", "--json", "-n", "5"], "read-json 5", "{\"id\":1}\n", (0, "{\"id\":1}\n", "")),
        (&["read", "-n", "5", "--json"], "read-json 5", "error: no command \"read-json\"", (1, "", old)),
        (&["read", "--json"], "read-json ", "", (0, "", "")),
        (&["read", "-n", "5"], "read 5", "#1 ann [say] hi\n", (0, "#1 ann [say] hi\n", "")),
        (&["read"], "read ", "", (0, "\n", "")),
    ] {
        let run = Command::new(env!("CARGO_BIN_EXE_collab"))
            .env("HOME", home.path())
            .env("COLLAB_HOME", home.path())
            .env_remove("COLLAB_MEMBER")
            .current_dir(&root)
            .args(args)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let (mut stream, _) = listener.accept().unwrap();
        let mut line = String::new();
        std::io::BufReader::new(stream.try_clone().unwrap()).read_line(&mut line).unwrap();
        assert!(line.starts_with("collab-cli ") && line.ends_with(&format!(" {request}\n")), "{line:?}");
        stream.write_all(reply.as_bytes()).unwrap();
        drop(stream);
        let out = run.wait_with_output().unwrap();
        let err = String::from_utf8(out.stderr).unwrap();
        assert_eq!((out.status.code().unwrap(), std::str::from_utf8(&out.stdout).unwrap()), (want.0, want.1), "{err}");
        assert!(err.contains(want.2), "{err}");
    }
    let (code, out, _) = collab(&["read", "--help"]);
    assert!(code == 0 && out.contains("--json") && out.contains("task (the task's number, or null)"), "{out}");
}

/// sudo starts the binary by the helper's name, with the prompt only.
#[cfg(unix)]
#[test]
fn the_password_helper_prints_the_answer_only_or_says_why_it_has_none() {
    use std::io::{Read, Write};
    let dir = tempfile::tempdir().unwrap();
    let (helper, socket) = (dir.path().join("collab-askpass"), dir.path().join("sock"));
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_collab"), &helper).unwrap();
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    // An empty hint is as none.
    let ask = |hint: &str| {
        let out = Command::new(&helper).arg("[sudo] password:").env("COLLAB_ASKPASS_SOCKET", &socket).env("SSH_ASKPASS_PROMPT", hint).output().unwrap();
        (out.status.success(), String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap())
    };
    // The replies of a collab that knows the request, of one that refuses it, and of an older one.
    for (hint, reply, want) in [
        ("", "answer\nfake pass", (true, "fake pass\n", "")),
        ("confirm", "answer\nyes", (true, "yes\n", "")),
        ("", "error: No password was given in Collab.", (false, "", "No password was given in Collab.")),
        ("", "", (false, "", "Restart Collab")),
    ] {
        let (ok, out, err) = std::thread::scope(|scope| {
            let got = scope.spawn(|| ask(hint));
            let (mut stream, _) = listener.accept().unwrap();
            let expected = if hint.is_empty() { "collab-askpass 16\n[sudo] password:" } else { "collab-askpass 16 confirm\n[sudo] password:" };
            let mut request = vec![0; expected.len()];
            stream.read_exact(&mut request).unwrap();
            assert_eq!(String::from_utf8(request).unwrap(), expected);
            stream.write_all(reply.as_bytes()).unwrap();
            drop(stream);
            got.join().unwrap()
        });
        assert_eq!((ok, out.as_str()), (want.0, want.1), "{err}");
        assert!(err.contains(want.2) && err.is_empty() == ok, "{err}");
    }
    // With another hint ssh only tells something: nothing asks.
    listener.set_nonblocking(true).unwrap();
    assert_eq!(ask("none"), (false, String::new(), String::new()));
    assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    drop(listener);
    assert!(!ask("").0);
}

#[test]
fn help_lists_the_commands_and_shows_each() {
    let (code, out, _) = collab(&["help"]);
    assert_eq!(code, 0);
    assert!(out.lines().next().is_some_and(|line| line.contains("Antigravity, Claude Code and OpenAI")), "{out}");
    for want in [
        "Run the group:",
        "  up ",
        "  serve ",
        "  web ",
        "Work with the group:",
        "  status ",
        "  say ",
        "  read ",
        "  tasks ",
        "  screen ",
        "  retention ",
        "  update ",
        "  version ",
        "Run by collab itself:",
        "collab help COMMAND",
    ] {
        assert!(out.contains(want), "{want} missing: {out}");
    }
    assert_eq!(collab(&["--help"]).1, out);
    let (code, verify, _) = collab(&["help", "verify"]);
    assert_eq!(code, 0);
    assert!(verify.contains("Commit and rebase first. The result counts at this commit. A later commit or a rebase needs a new run."));
    // a command's own: from help and from --help alike
    let (code, up, _) = collab(&["help", "up"]);
    assert!(code == 0 && up.starts_with("usage: collab [up] [DIR]") && up.contains("examples:"), "{up}");
    for want in ["Antigravity: google/gemini-4-hydrogen", "Claude Code: sonnet", "OpenAI:      openai/gpt-6.2-astra"] {
        assert!(up.contains(want), "{want} missing: {up}");
    }
    assert!(up.contains("Members start in auto.") && up.contains("uses default for auto"), "{up}");
    // an unknown mode stops before any member starts
    let temp = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_collab"))
        .args(["up", temp.path().to_str().unwrap(), "--permission-mode", "dontAsk"])
        .env("COLLAB_HOME", temp.path().join("home"))
        .output()
        .unwrap();
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(
        !out.status.success()
            && !temp.path().join("home").exists()
            && err.contains(r#"unknown permission mode "dontAsk": use auto, default, acceptEdits, plan or bypassPermissions"#),
        "{err}"
    );
    assert_eq!(collab(&["up", "--help"]).1, up);
    assert!(collab(&["screen", "-h"]).1.starts_with("usage: collab screen"));
    assert!(collab(&["help", "doctor"]).1.starts_with("usage: collab doctor [DIR]"));
    assert!(collab(&["help", "mcp-server"]).1.starts_with("usage: collab mcp-server add NAME URL"));
}

#[test]
fn main_flow_is_a_project_setting_members_cannot_change() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    let other = tmp.path().join("other");
    for dir in [&project, &other] {
        std::fs::create_dir(dir).unwrap();
    }
    let run = |dir: &std::path::Path, member: bool, args: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_collab"));
        cmd.current_dir(dir).env("COLLAB_HOME", tmp.path().join("home")).env_remove("COLLAB_MEMBER").arg("main-flow").args(args);
        if member {
            cmd.env("COLLAB_MEMBER", "ann");
        }
        cmd.output().unwrap()
    };
    let set = run(&project, false, &["pr"]);
    assert!(set.status.success(), "{set:?}");
    assert_eq!(run(&project, false, &[]).stdout, b"Main flow: pr\n");
    assert_eq!(run(&other, false, &[]).stdout, b"Main flow: local\n");
    for mode in ["local", "stack"] {
        let denied = run(&project, true, &[mode]);
        assert!(!denied.status.success());
        assert!(String::from_utf8(denied.stderr).unwrap().contains("Only the user"));
    }
    assert_eq!(run(&project, false, &[]).stdout, b"Main flow: pr\n");
    assert_eq!(run(&project, false, &["stack"]).stdout, b"Main flow: stack\n");
    assert_eq!(run(&project, true, &[]).stdout, b"Main flow: stack\n");
    let unknown = run(&project, false, &["queue"]);
    assert!(String::from_utf8(unknown.stderr).unwrap().contains("usage: collab main-flow [local|pr|stack]"));
}

#[test]
fn web_only_accepts_the_serve_subcommand_and_one_directory() {
    let (code, help, err) = collab(&["help", "web"]);
    assert_eq!((code, err.as_str()), (0, ""));
    assert!(help.starts_with("usage: collab web serve [DIR]"));
    assert_eq!(collab(&["web", "serve", "--help"]).1, help);
    for args in [vec!["web"], vec!["web", "start"], vec!["web", "serve", "one", "two"], vec!["web", "serve", "--dir"]]
        .into_iter()
        .chain(["0", "65536", "-1", "x", "80x"].map(|port| vec!["web", "serve", "--port", port]))
        .chain([vec!["web", "serve", "--port"], vec!["web", "serve", "--port", "8090", "--port", "8091"]])
    {
        let (code, out, error) = collab(&args);
        assert_eq!((code, out.as_str(), error.trim_end()), (2, "", help.trim_end()));
    }
}

#[test]
fn offline_status_reads_the_board_without_updating_old_data() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    // Nextest runs this test in its own process.
    unsafe { std::env::set_var("COLLAB_HOME", &home) };
    let paths = collab::platform::paths::Paths::for_dir(temp.path()).unwrap();
    paths.make_data().unwrap();
    paths.keep_members(&["ann".into(), "bob".into()]).unwrap();
    let db = stoolap::Database::open(&paths.dsn).unwrap();
    collab::store::init_schema(&db).unwrap();
    db.execute("INSERT INTO tasks (id, title, author) VALUES (1, 'Fix the parser', 'ann')", ()).unwrap();
    db.execute("INSERT INTO polls (id, author, question, options) VALUES (1, 'ann', 'Which parser?', '[]')", ()).unwrap();
    let tables = |db: &stoolap::Database| collab::store::table_rows(db).unwrap();
    let status = || {
        let out = Command::new(env!("CARGO_BIN_EXE_collab")).current_dir(temp.path()).env("COLLAB_HOME", &home).arg("status").output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(out.stderr.is_empty(), "{out:?}");
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(text.starts_with("collab is not running for "), "{text}");
        assert!(text.contains("\nMembers when it last ran: ann,bob\n\nTasks:\n"), "{text}");
        text
    };
    db.execute("DROP TABLE task_waits", ()).unwrap();
    let before = tables(&db);
    db.close().unwrap();
    let out = status();
    assert!(out.ends_with("The board needs a newer data format. Start `collab` here once to update it.\n"), "{out}");
    assert!(std::fs::read_to_string(paths.data.join("collab.log")).unwrap().contains("task_waits"));
    let db = stoolap::Database::open(&paths.dsn).unwrap();
    assert_eq!(tables(&db), before);

    collab::store::init_schema(&db).unwrap();
    let before = tables(&db);
    db.close().unwrap();
    let out = status();
    assert!(out.ends_with("Tasks:\ntask 1 (open) Fix the parser\npoll 1 (open, 0 of 0 voted) Which parser?\n"), "{out}");
    let db = stoolap::Database::open(&paths.dsn).unwrap();
    assert_eq!(tables(&db), before);
    db.close().unwrap();
}

#[cfg(unix)]
#[test]
fn offline_maintenance_handles_old_group_data_without_writing_it() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    // Nextest runs this test in its own process.
    unsafe { std::env::set_var("COLLAB_HOME", &home) };
    let paths = collab::platform::paths::Paths::for_dir(temp.path()).unwrap();
    paths.make_data().unwrap();
    paths.keep_members(&["ann".into()]).unwrap();
    let db = stoolap::Database::open(&paths.dsn).unwrap();
    collab::store::init_schema(&db).unwrap();
    db.execute("INSERT INTO tasks (id, title, author, status, no_commit) VALUES (1, 'Fix the parser', 'ann', 'done', true)", ()).unwrap();
    db.execute("DROP TABLE task_waits", ()).unwrap();
    let before = collab::store::table_rows(&db).unwrap();
    db.close().unwrap();
    let scratch = collab::platform::scratch::root(&paths.data).unwrap();
    let task_dir = collab::platform::scratch::task_dir(&scratch, "ann", 1).unwrap();

    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_collab"))
            .current_dir(temp.path())
            .env_clear()
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("COLLAB_HOME", &home)
            .env("COLLAB_NO_UPDATE", "1")
            .env("PATH", &home)
            .args(args)
            .output()
            .unwrap()
    };
    let doctor = run(&["doctor"]);
    let text = String::from_utf8(doctor.stdout).unwrap();
    // This fixture has no provider credentials; check the database and scratch lines, not the startup verdict.
    assert!(text.lines().any(|line| line.contains("rows:") && line.contains("tasks 1")), "{text}");
    assert!(text.lines().any(|line| line.contains("scratch:") && line.contains("can be deleted")), "{text}");
    for (args, expected) in [
        (&["scratch"][..], "done, no commit"),
        (&["retention"][..], "No detail removed. No backup created."),
        (&["retention", "--sessions"][..], "No sessions removed. No backup created."),
    ] {
        let out = run(args);
        assert!(out.status.success() && out.stderr.is_empty(), "{args:?}: {out:?}");
        assert!(String::from_utf8(out.stdout).unwrap().contains(expected), "{args:?}: expected {expected}");
    }
    assert!(task_dir.is_dir());
    let db = stoolap::Database::open(&paths.dsn).unwrap();
    assert_eq!(collab::store::table_rows(&db).unwrap(), before);
    // A group from before no-commit tasks and OpenAI retention also needs to start once.
    db.execute("ALTER TABLE tasks DROP COLUMN no_commit", ()).unwrap();
    db.execute("DROP TABLE openai_retention_state", ()).unwrap();
    db.execute("DROP TABLE openai_session_summary", ()).unwrap();
    db.execute("INSERT INTO openai_items (session, item) VALUES ('openai-123-1', '{}')", ()).unwrap();
    let before = collab::store::table_rows(&db).unwrap();
    db.close().unwrap();

    let clean = run(&["scratch", "--clean"]);
    let retention = run(&["retention"]);
    let sessions = run(&["retention", "--sessions"]);
    assert_eq!(clean.status.code(), Some(1), "{clean:?}");
    let text = String::from_utf8_lossy(&clean.stdout);
    assert!(text.lines().any(|line| line.contains("ann") && line.contains("task state unavailable")), "{clean:?}\n{retention:?}\n{sessions:?}");
    assert_eq!(String::from_utf8(clean.stderr).unwrap().trim(), "collab: Cannot read the task states. No scratch directories deleted.");
    assert!(task_dir.is_dir());
    let list = run(&["scratch"]);
    assert!(list.status.success() && list.stderr.is_empty(), "{list:?}");
    let text = String::from_utf8_lossy(&list.stdout);
    assert!(text.contains("task state unavailable") && text.contains("Cannot read the task states."), "{text}");
    let doctor = run(&["doctor"]);
    let text = String::from_utf8(doctor.stdout).unwrap();
    assert!(text.lines().any(|line| line.contains("rows:") && line.contains("tasks 1")), "{text}");
    assert!(text.lines().any(|line| line.contains("scratch:") && line.contains("cannot read the task states")), "{text}");
    for out in [retention, sessions] {
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert_eq!(String::from_utf8(out.stderr).unwrap().trim(), "collab: Retention needs a newer data format. Start `collab` here once to update it.");
    }
    let log = std::fs::read_to_string(paths.data.join("collab.log")).unwrap();
    for name in ["no_commit", "openai_retention_state", "openai_session_summary"] {
        assert!(log.contains(name), "{log}");
    }
    let db = stoolap::Database::open(&paths.dsn).unwrap();
    assert_eq!(collab::store::table_rows(&db).unwrap(), before);
    db.close().unwrap();
}

#[cfg(unix)]
#[test]
fn program_resume_token_does_not_reach_a_child_or_change_non_tern_output() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = tempfile::tempdir().unwrap();
    let collab_home = fixture.path().join(".collab");
    std::fs::create_dir(&collab_home).unwrap();
    let git = fixture.path().join("git");
    let mark = fixture.path().join("child");
    std::fs::write(&git, "#!/bin/sh\nif [ \"${OSC7577_TOKEN+x}\" ]; then echo present; else echo absent; fi > \"$PROBE\"\nexit 1\n").unwrap();
    std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o700)).unwrap();
    let run = |token: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_collab"));
        cmd.env_clear()
            .env("PATH", fixture.path())
            .env("HOME", fixture.path())
            .env("COLLAB_HOME", &collab_home)
            .env("PROBE", &mark)
            .current_dir(fixture.path())
            .arg("doctor");
        if token {
            cmd.env("OSC7577_TOKEN", "dummy-token-replace-me");
        }
        let out = cmd.output().unwrap();
        assert_eq!(std::fs::read_to_string(&mark).unwrap(), "absent\n", "git inherited the token");
        (out.status, out.stdout, out.stderr)
    };
    assert_eq!(run(false), run(true));
}

/// Its collab comes with the image that Collab Desktop builds.
#[cfg(all(unix, not(feature = "packaged-cli")))]
#[test]
fn a_container_s_collab_asks_for_no_release_and_names_the_desktop() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = tempfile::tempdir().unwrap();
    let collab_home = fixture.path().join(".collab");
    std::fs::create_dir(&collab_home).unwrap();
    let asked = fixture.path().join("asked");
    let curl = fixture.path().join("curl");
    std::fs::write(&curl, format!("#!/bin/sh\n: > '{}'\nexit 1\n", asked.display())).unwrap();
    std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o700)).unwrap();
    let run = |command: &str, container: &str| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_collab"));
        cmd.env_clear().env("PATH", fixture.path()).env("HOME", fixture.path()).env("COLLAB_HOME", &collab_home).env("COLLAB_CONTAINER", container);
        let out = cmd.current_dir(fixture.path()).arg(command).output().unwrap();
        let requested = std::fs::remove_file(&asked).is_ok();
        (out.status.code(), String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap(), requested)
    };
    let text = "This Collab follows the version of Collab Desktop.";
    assert_eq!(run("update", "1"), (Some(1), format!("collab: {text} Update Collab Desktop, then open the project again.\n"), false));
    let (_, said, requested) = run("doctor", "1");
    assert!(said.contains(&format!("collab {}: {text}", env!("CARGO_PKG_VERSION"))) && !requested, "{said}");
    let (_, said, requested) = run("doctor", "0");
    assert!(!said.contains(text) && requested, "{said}");
}

/// doctor's last line and exit code, with fake commands only on PATH: no
/// provider stops it; no commit and no gh only count as warnings.
#[cfg(unix)]
#[test]
fn doctor_names_the_startup_blocker_apart_from_warnings() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let collab_home = home.path().join(".collab");
    std::fs::create_dir(&collab_home).unwrap();
    let script = |name: &str, body: &str| {
        let path = bin.path().join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    };
    // a git with no commit, which reaches no release either
    script("git", "[ \"$1\" = --version ] && { echo 'git version 2.53.0'; exit 0; }; exit 1");
    let doctor = || {
        let out = Command::new(env!("CARGO_BIN_EXE_collab"))
            .env_clear()
            .env("PATH", bin.path())
            .env("HOME", home.path())
            .env("COLLAB_HOME", &collab_home)
            .env("COLLAB_NO_UPDATE", "1")
            .args(["doctor", repo.path().to_str().unwrap()])
            .output()
            .unwrap();
        let last = |b: Vec<u8>| String::from_utf8(b).unwrap().lines().last().unwrap_or_default().to_owned();
        (out.status.code().unwrap(), String::from_utf8(out.stdout).unwrap(), last(out.stderr))
    };
    let check_warnings = |out: &str, base: usize| {
        let scratch = out.lines().any(|line| line.starts_with("! scratch: "));
        let total = base + usize::from(scratch);
        assert!(out.ends_with(&format!("No startup blocker found. {total} warnings above.\n")), "{out}");
    };
    let (code, _, err) = doctor();
    assert_eq!((code, err.as_str()), (1, "collab: no provider is ready, so no member can start. Fix one provider above."));
    // an endpoint saved for Others starts a member: no request goes to it
    let saved = collab_home.join("others/local.json");
    std::fs::create_dir_all(saved.parent().unwrap()).unwrap();
    std::fs::write(&saved, r#"{"v":1,"url":"https://fake-host.example/v1","key":"fake-key","models":[{"id":"m","name":"M"}]}"#).unwrap();
    let (code, out, err) = doctor();
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(out.contains("✓ Others local: saved, 1 model (not checked)\n") && !out.contains("fake-"), "{out}");
    check_warnings(&out, 7);
    std::fs::remove_file(&saved).unwrap();
    script("claude", "[ \"$1\" = --version ] && { echo '2.1.0 (Claude Code)'; exit 0; }; echo '{\"loggedIn\": true, \"authMethod\": \"claude.ai\"}'");
    // ChatGPT, the OpenAI key, agy, the commit, gh and the release check
    let (code, out, err) = doctor();
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    check_warnings(&out, 6);
    assert!(!out.contains("Others"), "{out}");
}

/// In a saved group doctor says for each member whether it can start, from
/// a subdirectory too; an unused provider hides no blocker.
#[cfg(unix)]
#[test]
fn doctor_says_which_members_can_start() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let collab_home = home.path().join(".collab");
    // nextest runs each test in its own process
    unsafe { std::env::set_var("COLLAB_HOME", &collab_home) };
    let paths = collab::platform::paths::Paths::for_dir(repo.path()).unwrap();
    std::fs::create_dir_all(paths.data.join("db")).unwrap();
    paths.keep_members(&["ann".into(), "ben".into()]).unwrap();
    let sub = repo.path().join("src/deep");
    std::fs::create_dir_all(&sub).unwrap();
    for (name, body) in [
        ("git", "[ \"$1\" = --version ] && { echo 'git version 2.53.0'; exit 0; }; exit 1"),
        ("claude", "[ \"$1\" = --version ] && { echo '2.1.0 (Claude Code)'; exit 0; }; echo '{\"loggedIn\": false}'; exit 1"),
    ] {
        let path = bin.path().join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let doctor = || {
        let out = Command::new(env!("CARGO_BIN_EXE_collab"))
            .env_clear()
            .env("PATH", bin.path())
            .env("HOME", home.path())
            .env("COLLAB_HOME", &collab_home)
            .env("COLLAB_NO_UPDATE", "1")
            // a fake service's token: OpenAI is ready, and no member uses it
            .env("COLLAB_OPENAI_URL", "http://127.0.0.1:9/v1")
            .env("COLLAB_OPENAI_TOKEN", "fake-token")
            .args(["doctor", sub.to_str().unwrap()])
            .output()
            .unwrap();
        let last = |b: Vec<u8>| String::from_utf8(b).unwrap().lines().last().unwrap_or_default().to_owned();
        (out.status.code().unwrap(), String::from_utf8(out.stdout).unwrap(), last(out.stderr))
    };
    let (code, out, err) = doctor();
    assert_eq!((code, err.as_str()), (1, "collab: No member can start. Fix a line marked ✗ above."), "{out}");
    assert!(out.contains("! claude: not signed in → claude auth login\n✓ ChatGPT: signed in\n"), "{out}");
    assert!(out.contains("✗ @ann (Claude Code): cannot start → claude auth login\n✗ @ben (Claude Code): cannot start → claude auth login\n"), "{out}");
    // ben on an endpoint saved for Others: one member starts
    paths.keep_picks([("ben", Some("others/local/m"), None)].into_iter()).unwrap();
    let saved = collab_home.join("others/local.json");
    std::fs::create_dir_all(saved.parent().unwrap()).unwrap();
    std::fs::write(&saved, r#"{"v":1,"url":"https://fake-host.example/v1","key":"fake-key","models":[{"id":"m","name":"M"}]}"#).unwrap();
    let (code, out, err) = doctor();
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(out.contains("✓ @ben (Others, local): ready\n"), "{out}");
    let last = out.lines().last().unwrap();
    assert!(last.starts_with("1 of 2 members cannot start: @ann.") && !out.contains("✗ claude"), "{out}");
    assert!(!out.contains("fake-") && !out.contains("127.0.0.1"), "{out}");
}

#[test]
fn mcp_server_ignores_repository_settings_and_refuses_unattended_mutations() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    collab::mcp_config::save(&repo.path().join("mcp"), "fixture", "https://example.invalid/mcp", None, &[]).unwrap();
    let run = |args: &[&str], member: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_collab"));
        cmd.current_dir(repo.path()).env("COLLAB_HOME", home.path()).env_remove("COLLAB_MEMBER").args(args);
        if member {
            cmd.env("COLLAB_MEMBER", "fixture");
        }
        cmd.output().unwrap()
    };
    let list = run(&["mcp-server", "list"], false);
    assert!(list.status.success() && list.stdout.is_empty() && list.stderr.is_empty());
    for args in [
        &["mcp-server", "add", "fixture", "https://example.invalid/mcp"][..],
        &["mcp-server", "add", "fixture", "--", "unused-command"][..],
        &["mcp-server", "remove", "fixture"][..],
        &["mcp-server", "revoke", "fixture", "tool"][..],
    ] {
        for (member, want) in [(false, "interactive terminal"), (true, "Only the person")] {
            let out = run(args, member);
            assert_eq!(out.status.code(), Some(1));
            assert!(String::from_utf8_lossy(&out.stderr).contains(want), "{out:?}");
        }
    }
    assert!(!home.path().join("mcp").exists());
}

#[test]
fn mcp_credentials_are_not_read_through_member_tools() {
    use serde_json::{Value, json};
    use std::{io::Write, process::Stdio};

    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let group = root.path().join("group");
    let cwd = group.join("worktrees/bob");
    std::fs::create_dir_all(&cwd).unwrap();
    let token = "fake-local-punctuation+/~==";
    let settings = home.join("mcp");
    collab::mcp_config::save(&settings, "calendar", "https://example.invalid/mcp", Some(token), &[]).unwrap();
    let secret = settings.join("calendar.token");
    let plain = cwd.join("ordinary.token");
    std::fs::write(&plain, "normal fixture file").unwrap();
    let hook = |tool: &str, input: Value| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_collab"))
            .arg("hook")
            .arg(&group)
            .arg("bob")
            .env("COLLAB_HOME", &home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let event = json!({"tool_name":tool,"tool_input":input,"cwd":cwd,"permission_mode":"auto"});
        child.stdin.take().unwrap().write_all(event.to_string().as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(!text.contains(token));
        text
    };
    assert!(hook("Read", json!({"file_path":secret})).contains("MCP settings are private"));
    assert!(hook("Grep", json!({"path":settings,"pattern":"fixture"})).contains("MCP settings are private"));
    for item in [format!("cat '{}'", secret.display()), format!("cat < '{}'", secret.display()), format!("cp '{}' ordinary.token", secret.display())] {
        assert!(hook("Bash", json!({"command":item})).contains("MCP settings are private"), "{item}");
    }
    assert!(hook("Read", json!({"file_path":plain})).is_empty());
    assert!(hook("Bash", json!({"command":format!("cat '{}'", plain.display())})).is_empty());
}

#[test]
fn a_side_questions_hook_refuses_a_tool_the_group_allows() {
    use serde_json::{Value, json};
    use std::{io::Write, process::Stdio};

    let data = tempfile::tempdir().unwrap();
    let cwd = data.path().join("worktrees/bob");
    std::fs::create_dir_all(&cwd).unwrap();
    let event = |tool: &str, input: Value| json!({"tool_name":tool,"tool_input":input,"cwd":cwd,"permission_mode":"auto"}).to_string();
    let run = |btw: bool, event: &str| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_collab"));
        c.arg("hook").arg(data.path()).arg("bob");
        if btw {
            c.arg("--btw");
        }
        let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(event.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    let edit = event("Edit", json!({"file_path":cwd.join("a.rs"),"old_string":"a","new_string":"b"}));
    let bash = event("Bash", json!({"command":"cat a.rs"}));
    // the member's own hook lets both run in its worktree
    assert!(!run(false, &edit).contains("deny") && !run(false, &bash).contains("deny"));
    for e in [&edit, &bash] {
        let said: Value = serde_json::from_str(&run(true, e)).unwrap();
        assert_eq!(said["hookSpecificOutput"]["permissionDecision"], "deny", "{e}");
        assert_eq!(said["hookSpecificOutput"]["permissionDecisionReason"], "a side question runs no tool");
    }
}

/// Claude Code takes exit 2 as a refusal of the call.
#[test]
fn the_hook_refuses_the_arguments_of_the_removed_search_trial() {
    let data = tempfile::tempdir().unwrap();
    for flag in [concat!("--search", "-worktree"), "--unknown"] {
        let out = Command::new(env!("CARGO_BIN_EXE_collab")).arg("hook").arg(data.path()).args(["bob", flag]).arg(data.path()).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(out.stdout.is_empty() && out.stderr.starts_with(b"usage: collab hook DATA [NAME]"), "{out:?}");
    }
}

#[test]
fn the_hook_refuses_a_tool_call_it_cannot_read_and_logs_why() {
    use serde_json::Value;
    use std::{io::Write, process::Stdio};

    let data = tempfile::tempdir().unwrap();
    for (event, why) in [("not json", "the event is not JSON"), (r#"{"tool_input":{}}"#, "the event has no tool_name")] {
        let mut child =
            Command::new(env!("CARGO_BIN_EXE_collab")).arg("hook").arg(data.path()).arg("bob").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(event.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        let said: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(said["hookSpecificOutput"]["permissionDecision"], "deny", "{event}");
        assert_eq!(said["hookSpecificOutput"]["permissionDecisionReason"], "collab's rule: collab could not read this tool call. Tell the person.");
        let log = std::fs::read_to_string(data.path().join("collab.log")).unwrap();
        assert!(log.lines().last().unwrap().starts_with(&format!("collab hook: a tool call was refused: {why}")), "{log}");
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn claude_background_lock_with_default_timeout_is_checked_before_start() {
    use serde_json::{Value, json};
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;

    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let data = temp.path().join("group");
    let cwd = data.join("worktrees/bob");
    std::fs::create_dir_all(&cwd).unwrap();
    let command = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_collab"));
        cmd.current_dir(&cwd).env("COLLAB_HOME", &home);
        cmd
    };
    let ask = |input: Value| {
        let event = json!({
            "hook_event_name": "PreToolUse", "session_id": "example", "tool_use_id": "toolu_test",
            "tool_name": "Bash", "tool_input": input, "cwd": cwd, "permission_mode": "default",
        });
        let mut hook = command().arg("hook").arg(&data).arg("bob").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        write!(hook.stdin.take().unwrap(), "{event}").unwrap();
        let result = hook.wait_with_output().unwrap();
        assert!(result.status.success(), "{result:?}");
        (!result.stdout.is_empty()).then(|| serde_json::from_slice::<Value>(&result.stdout).unwrap())
    };
    let bash = json!({"command":"collab lock example -- echo hello", "run_in_background":true});
    assert!(ask(bash.clone()).is_none());

    let mut holder = command()
        .args(["lock", "example", "--", "sh", "-c", "echo ready; exec cat >/dev/null"])
        .env("COLLAB_MEMBER", "tester")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(holder.stdout.take().unwrap()).read_line(&mut ready).unwrap();
    assert_eq!(ready, "ready\n");
    let denied = ask(bash.clone()).unwrap();
    let decision = &denied["hookSpecificOutput"];
    assert_eq!(decision["permissionDecision"], "deny");
    let reason = decision["permissionDecisionReason"].as_str().unwrap();
    assert!(reason.starts_with("Lock example is held by tester for "), "{reason}");
    assert!(reason.contains("Set timeout (ms)") && !reason.contains("echo ready"), "{reason}");
    for next in [
        json!({"command":bash["command"],"run_in_background":true,"timeout":1000}),
        json!({"command":bash["command"],"run_in_background":false}),
        json!({"command":"echo setup && collab lock example -- echo hello","run_in_background":true}),
    ] {
        assert!(ask(next).is_none());
    }
    let refused: Vec<_> = std::fs::read_dir(data.join("refusals")).unwrap().collect::<Result<_, _>>().unwrap();
    assert_eq!(refused.len(), 1);
    let refused: Value = serde_json::from_slice(&std::fs::read(refused[0].path()).unwrap()).unwrap();
    assert_eq!(refused["rule"], "resource-lock-timeout");
    assert_eq!(refused["provider"], "claude");

    std::fs::write(data.join("rules"), "Bash | collab lock example | group rule wins\n").unwrap();
    let denied = ask(bash.clone()).unwrap();
    assert_eq!(denied["hookSpecificOutput"]["permissionDecisionReason"], "collab's rule: group rule wins");
    std::fs::remove_file(data.join("rules")).unwrap();
    drop(holder.stdin.take());
    assert!(holder.wait().unwrap().success());
    assert!(ask(bash).is_none());
}

#[cfg(unix)]
#[test]
fn the_hook_refuses_when_stdin_fails_stdout_fails_or_the_rules_cannot_be_read() {
    use serde_json::Value;
    use std::{fs::File, process::Stdio};

    let data = tempfile::tempdir().unwrap();
    let hook = || {
        let mut c = Command::new(env!("CARGO_BIN_EXE_collab"));
        c.arg("hook").arg(data.path()).arg("bob").stdout(Stdio::piped()).stderr(Stdio::piped());
        c
    };
    let denied = |out: &std::process::Output| {
        assert!(out.status.success(), "{out:?}");
        let said: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(said["hookSpecificOutput"]["permissionDecision"], "deny", "{out:?}");
        said["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().to_owned()
    };
    let last_log = || std::fs::read_to_string(data.path().join("collab.log")).unwrap().lines().last().unwrap().to_owned();
    // stdin a directory: the read fails
    let out = hook().stdin(File::open(data.path()).unwrap()).output().unwrap();
    assert_eq!(denied(&out), "collab's rule: collab could not read this tool call. Tell the person.");
    assert!(last_log().starts_with("collab hook: a tool call was refused: stdin: "), "{}", last_log());
    // stdout's reader gone before the answer: it cannot be written, exit 2
    // (rust's stdout takes a closed fd's EBADF as written; a closed pipe fails)
    let mut child = hook().stdin(Stdio::piped()).spawn().unwrap();
    drop(child.stdout.take());
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), b"not json").unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    // a rules file there but not readable: refused, its reason logged
    std::fs::create_dir(data.path().join("rules")).unwrap();
    let mut child = hook().stdin(Stdio::piped()).spawn().unwrap();
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), br#"{"tool_name":"Bash","tool_input":{"command":"ls"}}"#).unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(denied(&out), format!("collab's rule: collab could not read its rules file {}. Tell the person.", data.path().join("rules").display()));
    assert!(last_log().starts_with("collab rules: ") && last_log().contains("cannot be read"), "{}", last_log());
}

#[test]
fn retention_apply_refuses_a_pipe_before_opening_the_database() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    for args in [&["retention", "--apply"][..], &["retention", "--sessions", "--apply"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_collab")).env("COLLAB_HOME", home.path()).current_dir(repo.path()).args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&out.stderr).contains("requires an interactive terminal"), "{out:?}");
    }
    assert!(std::fs::read_dir(home.path()).unwrap().next().is_none());
}

#[test]
fn version_prints_it() {
    let want = format!("collab {}\n", env!("CARGO_PKG_VERSION"));
    for flag in ["--version", "-V", "version"] {
        assert_eq!(collab(&[flag]), (0, want.clone(), String::new()));
    }
}

#[test]
fn a_mistake_says_so_briefly() {
    // an unknown command: one line, not the whole help
    let (code, out, err) = collab(&["frobnicate"]);
    assert_eq!((code, out.as_str()), (2, ""));
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(err.contains("\"frobnicate\"") && err.contains("collab help"), "{err}");
    let (code, _, err) = collab(&["help", "frobnicate"]);
    assert!(code == 2 && err.lines().count() == 1, "{err}");
    // wrong arguments to a command: that command's help only
    let (code, _, err) = collab(&["screen", "--width", "3"]);
    assert!(code == 2 && err.starts_with("usage: collab screen") && !err.contains("collab serve"), "{err}");
}

#[test]
fn antigravity_hook_cli_terminates_the_probe_and_refuses_another_members_edit() {
    use serde_json::{Value, json};
    use std::{io::Write, process::Stdio};

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().canonicalize().unwrap();
    let cwd = data.join("worktrees/alice");
    let probe = data.join("agy-fixture");
    for path in [&cwd, &probe] {
        std::fs::create_dir_all(path).unwrap();
    }
    let run_in = |plan: bool, event: Value| -> Value {
        let mut child = Command::new(env!("CARGO_BIN_EXE_collab"))
            .arg("hook")
            .arg(&data)
            .args(["alice", "--agy"])
            .arg(&cwd)
            .arg(&probe)
            .arg("nonce-fixture")
            .args(plan.then_some("--plan"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(event.to_string().as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let run = |event| run_in(false, event);
    let pre = |text| json!({"hookEventName":"PreInvocation", "cwd":cwd, "conversationId":"fixture-session", "lastUserInput":text});
    assert_eq!(run(pre("An ordinary private user message.")), json!({}));
    assert!(!probe.join("proof").exists());
    assert_eq!(run(pre("[collab] Startup hook check nonce-fixture. Do not answer or call tools."))["terminationBehavior"], "terminate");
    assert_eq!(std::fs::read_to_string(probe.join("proof")).unwrap(), "fixture-session");
    let edit = json!({"hookEventName":"PreToolUse", "cwd":cwd, "toolCall":{"name":"edit_file", "args":{"Path":"../bob/fixture.txt"}}});
    assert_eq!(run(edit)["decision"], "deny");
    // a member started in plan mode: its hook has --plan, and its own
    // edit waits for the plan; the 7-word form above stays as it was
    let own = json!({"hookEventName":"PreToolUse", "cwd":cwd, "toolCall":{"name":"write_file", "args":{"Path":"fixture.txt", "Content":"x"}}});
    assert_eq!(run(own.clone())["decision"], "allow");
    let planned = run_in(true, own);
    assert_eq!(
        (planned["decision"].as_str(), planned["reason"].as_str()),
        (Some("deny"), Some("Wait for the user to approve the plan before you change files"))
    );
}

#[test]
fn a_renamed_openai_environment_variable_warns_once_without_its_value() {
    let renamed = ["COLLAB_NATIVE_URL", "COLLAB_NATIVE_TOKEN"];
    for mask in 0..4 {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_collab"));
        cmd.args(["up", "--not-an-option"]);
        for (i, (name, value)) in renamed.iter().zip(["http://secret-test-url.invalid", "secret-test-token"]).enumerate() {
            cmd.env_remove(name);
            if mask & (1 << i) != 0 {
                cmd.env(name, value);
            }
        }
        let out = cmd.output().unwrap();
        let err = String::from_utf8(out.stderr).unwrap();
        let warning = "collab: Use COLLAB_OPENAI_URL and COLLAB_OPENAI_TOKEN. Collab ignores the old names.";
        assert_eq!(err.lines().filter(|line| *line == warning).count(), usize::from(mask != 0), "{err}");
        assert!(!err.contains("secret-test"));
    }
}

/// A new terminal: the side that the test reads and types on, and the program's.
#[cfg(unix)]
fn terminal() -> (std::fs::File, std::fs::File) {
    use std::os::fd::FromRawFd;
    let (mut main, mut side) = (-1, -1);
    let mut size = libc::winsize { ws_row: 30, ws_col: 100, ws_xpixel: 0, ws_ypixel: 0 };
    // SAFETY: both descriptors and the size are writable, and the other pointers are null.
    assert_eq!(unsafe { libc::openpty(&mut main, &mut side, std::ptr::null_mut(), std::ptr::null_mut(), &raw mut size) }, 0);
    // SAFETY: openpty gave these two descriptors, which nothing else owns.
    unsafe { (std::fs::File::from_raw_fd(main), std::fs::File::from_raw_fd(side)) }
}

/// `cmd` in a session of its own, with `terminal` or none. The caller keeps
/// `terminal` open until the spawn.
#[cfg(unix)]
fn controlled_by(cmd: &mut Command, terminal: Option<&std::fs::File>) {
    use std::os::{fd::AsRawFd, unix::process::CommandExt};
    let terminal = terminal.map(|side| side.as_raw_fd());
    // SAFETY: two syscalls. setsid takes the controlling terminal away, and
    // the descriptor of the new one stays open until the exec.
    unsafe {
        cmd.pre_exec(move || {
            let set = libc::setsid() >= 0 && terminal.is_none_or(|fd| libc::ioctl(fd, libc::TIOCSCTTY as _, 0) >= 0);
            if set { Ok(()) } else { Err(std::io::Error::last_os_error()) }
        })
    };
}

/// Collab Desktop makes the container again when it sees the code: this one
/// began with no git config and hooks to protect.
#[cfg(unix)]
#[test]
fn a_container_that_makes_the_repository_ends_with_its_own_code() {
    use std::io::{Read, Write};
    use std::time::{Duration, Instant};

    let fixture = tempfile::tempdir().unwrap();
    let at = |name: &str| fixture.path().join(name);
    std::fs::create_dir(at("kite")).unwrap();
    std::fs::write(at("gitconfig"), "[user]\n\tname = Test\n\temail = test@example.invalid\n").unwrap();
    let (mut screen, side) = terminal();
    let mut serve = Command::new(env!("CARGO_BIN_EXE_collab"));
    serve.args(["web", "serve"]).current_dir(at("kite")).env("COLLAB_CONTAINER", "1");
    serve.env("COLLAB_HOME", at("home")).env("HOME", fixture.path()).env("COLLAB_TSP", "0").env("TERM", "xterm-256color");
    serve.env("GIT_CONFIG_GLOBAL", at("gitconfig")).env("GIT_CONFIG_NOSYSTEM", "1");
    serve.stdin(side.try_clone().unwrap()).stdout(side.try_clone().unwrap()).stderr(std::fs::File::create(at("log")).unwrap());
    controlled_by(&mut serve, Some(&side));
    let mut serve = serve.spawn().unwrap();
    drop(side);
    let mut keys = screen.try_clone().unwrap();
    std::thread::spawn(move || while matches!(screen.read(&mut [0; 4096]), Ok(1..)) {});
    let end = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = serve.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > end {
            let _ = serve.kill();
            panic!("{}", std::fs::read_to_string(at("log")).unwrap());
        }
        // Enter makes the commit, once the step takes it.
        let _ = keys.write_all(b"\r");
        std::thread::sleep(Duration::from_millis(200));
    };
    let said = std::fs::read_to_string(at("log")).unwrap();
    assert_eq!(status.code(), Some(76), "{said}");
    assert_eq!(said, "collab: The repository is ready. Collab Desktop opens the project again in a new container.\n");
    assert!(at("kite/.git/refs/heads").exists() && !at("kite/.git/collab.lock").exists());
}

#[test]
fn a_group_of_the_repository_s_other_side_ends_a_start_with_its_reason_last() {
    use std::io::BufRead;
    let fixture = tempfile::tempdir().unwrap();
    let root = collab::platform::paths::canonical(fixture.path()).unwrap().join("kite");
    std::fs::create_dir(&root).unwrap();
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&root).status().unwrap().success());
    let run = |home: &str, container: &str| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_collab"));
        cmd.arg("serve").current_dir(&root).env("HOME", fixture.path()).env("COLLAB_HOME", fixture.path().join(home)).env("COLLAB_CONTAINER", container);
        cmd
    };
    let in_docker = format!("collab: A group in Docker works in this repository: {}. Stop it in Collab Desktop, then start again.", root.display());
    let outside = "collab: A group outside this container works in this repository. Stop it, then open the project again.".to_owned();
    for (first, second, text) in [("1", "0", in_docker), ("0", "1", outside)] {
        let mut runs = run(first, first).stderr(std::process::Stdio::piped()).spawn().unwrap();
        let mut said = String::new();
        std::io::BufReader::new(runs.stderr.take().unwrap()).read_line(&mut said).unwrap();
        let refused = run(second, second).output().unwrap();
        runs.kill().unwrap();
        runs.wait().unwrap();
        assert!(said.starts_with("collab: serving"), "{said}");
        assert_eq!((refused.status.code(), String::from_utf8(refused.stderr).unwrap().lines().last()), (Some(1), Some(&*text)));
    }
}

/// As a service runs it: no terminal to read a key from or to draw on.
#[cfg(unix)]
#[test]
fn a_start_without_a_terminal_waits_for_its_page_or_says_what_the_person_does() {
    use std::io::Read;
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let dir = tempfile::tempdir().unwrap();
    let [repo, home, bin] = ["repo", "home", "bin"].map(|name| dir.path().join(name));
    for path in [&repo, &home, &bin] {
        std::fs::create_dir(path).unwrap();
    }
    let git = |args: &[&str]| assert!(Command::new("git").current_dir(&repo).args(args).status().unwrap().success(), "{args:?}");
    git(&["init", "-q"]);
    // The provider step asks these, not the ones of this machine.
    for name in ["claude", "agy"] {
        std::fs::write(bin.join(name), "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(bin.join(name), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    // A binary in the repository's own target folder builds the page. The real
    // build loads packages from the network, so this `sh` gives a small page.
    let page = dir.path().join("page");
    std::fs::create_dir(&page).unwrap();
    let mut sums = String::new();
    for (name, body) in [("licenses.txt", "License."), ("live.html", "<title>Collab</title>")] {
        std::fs::write(page.join(name), body).unwrap();
        let sum = ring::digest::digest(&ring::digest::SHA256, body.as_bytes());
        sums.extend(sum.as_ref().iter().map(|byte| format!("{byte:02x}")));
        sums.push_str(&format!("  {name}\n"));
    }
    std::fs::write(page.join("SHA256SUMS"), sums).unwrap();
    // `HOME` of each start is the folder that holds `page`.
    let build = "#!/bin/sh\n[ \"$1\" = web/build.sh ] || exec /bin/sh \"$@\"\numask 077\nexec cp -R \"$HOME/page\" \"$2\"\n";
    std::fs::write(bin.join("sh"), build).unwrap();
    std::fs::set_permissions(bin.join("sh"), std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    // The socket, `root` and `db` of the group, as far as they are there.
    let made = || {
        let folders = |path: &std::path::Path| std::fs::read_dir(path).unwrap().map(|entry| entry.unwrap()).filter(|entry| entry.path().is_dir());
        let mut made = Vec::new();
        for data in folders(&home).flat_map(|name| folders(&name.path())) {
            for entry in std::fs::read_dir(data.path()).unwrap().map(|entry| entry.unwrap()) {
                let name = entry.file_name().into_string().unwrap();
                if ["db", "root"].contains(&name.as_str()) || entry.file_type().unwrap().is_socket() {
                    made.push(name);
                }
            }
        }
        made
    };
    // Whether stdin and stdout are a terminal. The start ends or gets as far as `done`.
    let start = |args: &[&str], [input, output]: [bool; 2], done: &dyn Fn(&str) -> bool| {
        let log = dir.path().join("log");
        let file = std::fs::File::create(&log).unwrap();
        let (mut screen, side) = terminal();
        let mut serve = Command::new(env!("CARGO_BIN_EXE_collab"));
        serve.env("HOME", dir.path());
        serve.args(args).current_dir(&repo).env("COLLAB_HOME", &home).env("COLLAB_NO_UPDATE", "1").env("COLLAB_TSP", "0").env("PATH", &path);
        serve.env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1").env("TERM", "xterm-256color");
        serve.stdin(if input { side.try_clone().unwrap().into() } else { Stdio::null() });
        serve.stdout(if output { side.try_clone().unwrap() } else { file.try_clone().unwrap() }).stderr(file);
        controlled_by(&mut serve, (input || output).then_some(&side));
        let mut serve = serve.spawn().unwrap();
        drop(side);
        let (send, drawn) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = [0; 4096];
            // Linux ends it with an error when the last process closes the terminal.
            while let Ok(count @ 1..) = screen.read(&mut bytes) {
                let _ = send.send(bytes[..count].to_vec());
            }
        });
        let mut shown = Vec::new();
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            let ended = serve.try_wait().unwrap();
            shown.extend(drawn.try_iter().flatten());
            let said = std::fs::read_to_string(&log).unwrap() + &String::from_utf8_lossy(&shown);
            if ended.is_some() || done(&said) {
                let made = made();
                // SAFETY: a signal to a child that is not waited for yet.
                if ended.is_none() && !(input && output) && args[0] == "web" && unsafe { libc::kill(serve.id() as i32, libc::SIGINT) } == 0 {
                    while serve.try_wait().unwrap().is_none() && Instant::now() < end {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    let ended = serve.try_wait().unwrap().and_then(|status| status.code());
                    assert_eq!(ended, Some(1), "Ctrl+C ends it: {said}");
                }
                let _ = serve.kill();
                serve.wait().unwrap();
                return (ended.map(|status| status.code()), said, made);
            }
            if Instant::now() > end {
                let _ = serve.kill();
                panic!("{args:?}: {said}");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let web = ["web", "serve"];
    // A terminal shows the question, before there is a socket or `root`.
    let asks = |args: &[&str], terminal: [bool; 2]| {
        let (status, said, made) = start(args, terminal, &|said| said.contains("\x1b[?1049h"));
        assert!(status.is_none() && !said.contains("Building the web page"), "{status:?}: {said}");
        assert_eq!(made, [""; 0]);
    };
    // `collab` has no page to ask on: a pending step ends the start.
    let (status, said, left) = start(&["up"], [false, false], &|_| false);
    let text = "collab: This group has no provider yet. Start Collab in a terminal to choose one.";
    assert!(status == Some(Some(1)) && said.contains(text), "{status:?}: {said}");
    assert_eq!(left, [""; 0]);
    // Its input does not count, as only `web serve` has a stage. crossterm
    // then reads `/dev/tty`, which macOS cannot wait on.
    if !cfg!(target_os = "macos") {
        asks(&["up"], [false, true]);
    }
    // `collab web serve` with no terminal on either side asks on its page and
    // waits there. The tests of `session::stage` answer. A test build may have
    // no page to serve, and then the start ends with that.
    for terminal in [[false, false], [false, true], [true, false]] {
        let (status, said, waiting) = start(&web, terminal, &|said| said.contains("Pairing code: "));
        assert!(
            said.contains("Building the web page") && !said.contains("Start Collab in a terminal") && !said.contains("\x1b[?1049h"),
            "{terminal:?}: {said}"
        );
        match status {
            Some(code) => assert_eq!(code, Some(1), "{terminal:?}: {said}"),
            None => assert!(waiting.contains(&"root".into()) && !waiting.contains(&"db".into()), "{waiting:?}"),
        }
        assert_eq!(made(), [""; 0], "{terminal:?}: a start that ended leaves nothing");
    }
    asks(&web, [true, true]);
    git(&["config", "user.name", "Fixture"]);
    git(&["config", "user.email", "fixture@example.invalid"]);
    git(&["commit", "--no-gpg-sign", "--allow-empty", "-qm", "base"]);
    std::fs::write(repo.join(".mcp.json"), r#"{"mcpServers":{"fixture":{"command":"fixture"}}}"#).unwrap();
    asks(&web, [true, true]);
}

#[test]
fn a_second_collab_for_a_project_says_one_already_runs() {
    use std::io::BufRead;
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let root = collab::platform::paths::canonical(repo.path()).unwrap();
    let child = root.join("child");
    std::fs::create_dir(&child).unwrap();
    let run = |args: &[&str], cwd: &std::path::Path| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_collab"));
        c.env("HOME", home.path()).env("COLLAB_HOME", home.path()).current_dir(cwd).args(args);
        c
    };
    let mut first = run(&["serve"], &root).stderr(std::process::Stdio::piped()).spawn().unwrap();
    let mut said = String::new();
    std::io::BufReader::new(first.stderr.take().unwrap()).read_line(&mut said).unwrap();
    assert!(said.starts_with("collab: serving"), "{said}");
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    assert!(home.path().join(".collab/group-processes").join(first.id().to_string()).is_file());
    // the database the first holds: not stoolap's "locked by another process"
    let direct = run(&["serve"], &child).output().unwrap();
    let instance = run(&["web", "serve"], &child).output().unwrap();
    // An explicit directory still selects a separate project.
    let mut nested = run(&["serve", child.to_str().unwrap()], &root).stderr(std::process::Stdio::piped()).spawn().unwrap();
    let mut nested_said = String::new();
    std::io::BufReader::new(nested.stderr.take().unwrap()).read_line(&mut nested_said).unwrap();
    assert!(nested_said.starts_with(&format!("collab: serving {} on ", child.display())), "{nested_said}");
    nested.kill().unwrap();
    nested.wait().unwrap();
    first.kill().unwrap();
    first.wait().unwrap();
    for out in [direct, instance] {
        assert_eq!(out.status.code(), Some(1));
        assert_eq!(
            String::from_utf8(out.stderr).unwrap(),
            format!("collab: already running for {}: use the running session, or stop it and try again\n", root.display())
        );
    }
}
