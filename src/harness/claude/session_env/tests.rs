use super::*;
#[cfg(unix)]
use std::io::Write as _;

/// One start of the fake hook, as a plugin's SessionStart hook writes it
/// each start: the same names each time, a path that differs by start.
#[cfg(unix)]
fn hook(file: &Path, start: usize) {
    let block = format!("export FAKE_SESSION='s-1'\nexport FAKE_TRANSCRIPT='/tmp/t/{}.jsonl'\nexport FAKE_DATA=/tmp/data\n", start % 3);
    let mut f = fs::OpenOptions::new().create(true).append(true).open(file).unwrap();
    f.write_all(block.as_bytes()).unwrap();
}

/// What `sh` reads from the file before a command, as Claude Code runs it.
#[cfg(unix)]
fn ran(file: &Path) -> String {
    let script = format!(". '{}' && echo \"$FAKE_SESSION $FAKE_TRANSCRIPT $FAKE_DATA\"", file.display());
    let out = std::process::Command::new("sh").args(["-c", &script]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn the_last_line_of_each_name_stays_in_their_order() {
    let text = b"export A='1'\nexport B=x\nexport A='2'\nexport C=''\nexport B=x\nexport B=y\n";
    assert_eq!(shorten(text).unwrap(), b"export A='2'\nexport C=''\nexport B=y\n");
    // no line goes: the file stays
    assert_eq!(shorten(b"export A='1'\nexport B=x\n"), None);
    // distinct lines stay, of one name too: no line came again
    assert_eq!(shorten(b"export A=1\nexport A=2\n"), None);
}

#[test]
fn a_file_with_any_other_line_stays() {
    for text in [
        // a repeat that changes what runs
        "export PATH=\"$PATH:/x\"\nexport PATH=\"$PATH:/x\"\n",
        "export A=$HOME\nexport A=$HOME\n",
        "export A='1'\nexport A='1'\necho hi\n",
        // zsh reads =word as a command's path
        "export A==ls\nexport A==ls\n",
        "A='1'\nA='1'\n",
        "declare -x A='1'\ndeclare -x A='1'\n",
        "export A='1'\n# note\nexport A='1'\n",
        "export A='1'\n\nexport A='1'\n",
        "export A='it'\\''s'\nexport A='it'\\''s'\n",
        "export 1A='1'\nexport 1A='1'\n",
        "export A=~\nexport A=~\n",
        // no newline at its end, or CRLF
        "export A='1'\nexport A='1'",
        "export A='1'\r\nexport A='1'\r\n",
        "",
    ] {
        assert_eq!(shorten(text.as_bytes()), None, "{text:?}");
    }
}

#[cfg(unix)]
#[test]
fn five_hundred_starts_keep_the_file_small_and_a_command_runs() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("session-env").join("11111111-2222");
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("sessionstart-hook-0.sh");
    let mut most = 0;
    for start in 0..500 {
        hook(&file, start);
        most = most.max(tidy(&dir).unwrap());
    }
    // one block, whatever the count of starts
    assert!(most < 300, "{most}");
    assert_eq!(fs::read_to_string(&file).unwrap().lines().count(), 3);
    // the last start's path: 499 % 3
    assert_eq!(ran(&file), "s-1 /tmp/t/1.jsonl /tmp/data\n");
    // the values are the ones the whole file sets
    let whole = home.path().join("whole.sh");
    for start in 0..500 {
        hook(&whole, start);
    }
    assert_eq!(ran(&whole), ran(&file));
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn a_file_collab_cannot_shorten_stays_and_is_large() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("s");
    fs::create_dir(&dir).unwrap();
    let file = dir.join("sessionstart-hook-0.sh");
    let text = "export PATH=\"$PATH:/x\"\n".repeat(3000);
    fs::write(&file, &text).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(tidy(&dir).unwrap() > LARGE);
    assert!(after(&dir).unwrap() > LARGE);
    assert_eq!(fs::read_to_string(&file).unwrap(), text);
    // a file it shortens keeps its permissions
    let plain = dir.join("sessionstart-hook-1.sh");
    fs::write(&plain, "export A='1'\nexport A='1'\n").unwrap();
    fs::set_permissions(&plain, fs::Permissions::from_mode(0o640)).unwrap();
    tidy(&dir);
    assert_eq!(fs::read_to_string(&plain).unwrap(), "export A='1'\n");
    assert_eq!(fs::metadata(&plain).unwrap().permissions().mode() & 0o777, 0o640);
}

#[cfg(unix)]
#[test]
fn a_link_is_not_followed() {
    use std::os::unix::fs::symlink;
    let home = tempfile::tempdir().unwrap();
    let outside = home.path().join("outside");
    fs::create_dir(&outside).unwrap();
    let text = "export A='1'\nexport A='1'\n";
    fs::write(outside.join("x.sh"), text).unwrap();
    // a session directory that is a link
    symlink(&outside, home.path().join("linked")).unwrap();
    assert_eq!(tidy(&home.path().join("linked")), None);
    // a file in it that is a link
    let dir = home.path().join("s");
    fs::create_dir(&dir).unwrap();
    symlink(outside.join("x.sh"), dir.join("y.sh")).unwrap();
    assert_eq!(tidy(&dir), Some(0));
    assert_eq!(fs::read_to_string(outside.join("x.sh")).unwrap(), text);
    // a session-env directory that is a link: its sessions are outside
    let out_env = home.path().join("out-env");
    fs::create_dir_all(out_env.join("s-1")).unwrap();
    fs::write(out_env.join("s-1").join("x.sh"), text).unwrap();
    let config = home.path().join("config");
    fs::create_dir(&config).unwrap();
    symlink(&out_env, config.join("session-env")).unwrap();
    let session = config.join("session-env").join("s-1");
    assert_eq!((tidy(&session), after(&session), size(&session)), (None, None, None));
    assert_eq!(fs::read_to_string(out_env.join("s-1").join("x.sh")).unwrap(), text);
}

#[cfg(unix)]
#[test]
fn a_file_beside_it_that_collab_did_not_make_stays() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("session-env").join("s-1");
    fs::create_dir_all(&dir).unwrap();
    let text = "export A='1'\nexport A='1'\n";
    fs::write(dir.join("x.sh"), text).unwrap();
    // a file of the name collab would write first, not its own
    let other = dir.join(format!("x.sh.collab-{}", std::process::id()));
    fs::write(&other, "mine").unwrap();
    tidy(&dir);
    assert_eq!(fs::read_to_string(&other).unwrap(), "mine");
    assert_eq!(fs::read_to_string(dir.join("x.sh")).unwrap(), text);
    // once it is gone, the file is shortened and nothing is left beside it
    fs::remove_file(&other).unwrap();
    assert_eq!(tidy(&dir), Some(13));
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
}

#[test]
fn a_session_dir_comes_from_the_members_own_config() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::new(home.path().to_owned(), home.path().join("group.sock"));
    fs::create_dir_all(paths.data.join("env")).unwrap();
    fs::write(paths.data.join("env").join("ann"), "export CLAUDE_CONFIG_DIR=/cfg/ann\n").unwrap();
    let cwd = Path::new("/work/ann");
    assert_eq!(dir(&paths, "ann", cwd, "abc-1"), Some(PathBuf::from("/cfg/ann/session-env/abc-1")));
    // an id that would name another directory names none
    assert_eq!(dir(&paths, "ann", cwd, "../x"), None);
    assert_eq!(dir(&paths, "ann", cwd, ""), None);
    // a relative path is from where the member runs, as its Claude Code
    // reads it; doctor looks there too
    fs::write(paths.data.join("env").join("ann"), "CLAUDE_CONFIG_DIR=cfg\n").unwrap();
    assert_eq!(dir(&paths, "ann", cwd, "abc-1"), Some(PathBuf::from("/work/ann/cfg/session-env/abc-1")));
    fs::create_dir_all(paths.data.join("worktrees").join("ann")).unwrap();
    assert!(configs(&paths).contains(&paths.data.join("worktrees").join("ann").join("cfg")));
}

#[cfg(unix)]
#[test]
fn the_new_file_is_only_the_users_before_it_is_written() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("x.sh");
    fs::write(&file, "export A='1'\nexport A='1'\n").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    let mut seen = None;
    let look = |at: At| {
        if let At::Created(tmp) = at {
            let m = fs::metadata(tmp).unwrap();
            seen = Some((m.permissions().mode() & 0o777, m.len()));
        }
    };
    assert_eq!(replace(&file, look), Some(13));
    assert_eq!(seen, Some((0o600, 0)));
    // the file it replaces keeps its permissions
    assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o644);
}

#[cfg(unix)]
#[test]
fn lines_added_while_a_file_is_replaced_stay() {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("x.sh");
    fs::write(&file, "export A='1'\nexport A='1'\n").unwrap();
    // a claude outside collab appends after the check, before the rename
    let added = |at: At| {
        if let At::Checked = at {
            fs::OpenOptions::new().append(true).open(&file).unwrap().write_all(b"export B='2'\n").unwrap();
        }
    };
    assert_eq!(replace(&file, added), Some(26));
    assert_eq!(fs::read_to_string(&file).unwrap(), "export A='1'\nexport B='2'\n");
    assert_eq!(fs::read_dir(home.path()).unwrap().count(), 1);
}

/// The window that stays open: from the check to the moment the lines
/// added to the old file are in the new one. A program that opened the
/// old file in it and writes after it loses its lines.
/// `taskset -c 2 cargo nextest run --cargo-quiet -E 'test(replace_window)' --run-ignored only --no-capture`
#[cfg(unix)]
#[test]
#[ignore]
fn replace_window() {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("x.sh");
    let mut runs: Vec<std::time::Duration> = (0..2000)
        .map(|_| {
            fs::write(&file, "export A='1'\nexport A='1'\n").unwrap();
            let mut from = None;
            let mut took = None;
            replace(&file, |at| match at {
                At::Checked => from = Some(std::time::Instant::now()),
                At::Moved => took = from.map(|f| f.elapsed()),
                At::Created(_) => {}
            });
            took.unwrap()
        })
        .collect();
    runs.sort();
    println!("check to moved: median {:?}, p99 {:?}, max {:?}", runs[1000], runs[1980], runs[1999]);
}

#[cfg(unix)]
#[test]
fn no_fifo_socket_or_folder_blocks_a_read() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::new(home.path().to_owned(), home.path().join("group.sock"));
    let env = paths.data.join("env");
    let session = home.path().join("session-env").join("s-1");
    fs::create_dir_all(&env).unwrap();
    fs::create_dir_all(&session).unwrap();
    let fifo = |p: &Path| {
        let c = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: c is a valid NUL-terminated path
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    };
    // a FIFO with no writer, a socket and a folder, as a member's env file
    // and as a session's files
    fifo(&env.join("ann"));
    let _bob = std::os::unix::net::UnixListener::bind(env.join("bob")).unwrap();
    fs::create_dir(env.join("cid")).unwrap();
    fifo(&session.join("x.sh"));
    let _y = std::os::unix::net::UnixListener::bind(session.join("y.sh")).unwrap();
    fs::create_dir(session.join("z.sh")).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let (p, s) = (Paths::new(home.path().to_owned(), home.path().join("group.sock")), session.clone());
    std::thread::spawn(move || {
        let read = ["ann", "bob", "cid"].map(|n| crate::platform::files::file_text(&p.data.join("env").join(n)).is_some());
        let vars = ["ann", "bob", "cid"].map(|n| crate::harness::own_vars(&p, n).len());
        let _ = configs(&p);
        tx.send((read, vars, tidy(&s), after(&s), size(&s))).unwrap();
    });
    let got = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("a read blocked");
    assert_eq!(got, ([false; 3], [0; 3], Some(0), Some(0), Some(0)));
}

/// What a member's start adds: the session's directory and `tidy`, on a
/// file of 3 lines (each start after the first), of 723 (the first, as a
/// long session's file was), and of 100 such files. Time, allocations
/// and bytes per start. TMPDIR on a disk, not tmpfs, counts the fsync.
/// `taskset -c 2 cargo nextest run --cargo-quiet -E 'test(start_cost)' --run-ignored only --no-capture`
#[cfg(unix)]
#[test]
#[ignore]
fn start_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::new(home.path().to_owned(), home.path().join("group.sock"));
    fs::create_dir_all(paths.data.join("env")).unwrap();
    fs::write(paths.data.join("env").join("ann"), format!("CLAUDE_CONFIG_DIR={}\n", home.path().display())).unwrap();
    let scripts = home.path().join("session-env").join("s-1");
    fs::create_dir_all(&scripts).unwrap();
    for (case, starts, files) in [("3 lines", 1, 1), ("723 lines", 241, 1), ("100 files of 723 lines", 241, 100)] {
        let n = 2000 / files;
        let (mut took, mut allocs, mut bytes) = (std::time::Duration::ZERO, 0, 0);
        for _ in 0..n {
            for f in 0..files {
                let file = scripts.join(format!("sessionstart-hook-{f}.sh"));
                fs::remove_file(&file).ok();
                (0..starts).for_each(|s| hook(&file, s));
            }
            let (a, b, t) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed), std::time::Instant::now());
            let dir = dir(&paths, "ann", home.path(), "s-1").unwrap();
            std::hint::black_box(tidy(&dir));
            took += t.elapsed();
            allocs += crate::ALLOCS.load(Relaxed) - a;
            bytes += crate::ALLOC_BYTES.load(Relaxed) - b;
        }
        println!("{case}: {:?}, {} allocs, {} B per start", took / n, allocs / u64::from(n), bytes / u64::from(n));
    }
}

/// Claude Code 2.1.345's result, as a member's record kept it.
const REFUSED: &str = "Could not start /usr/bin/zsh: the command line plus environment exceed the OS exec argument limit (E2BIG). At spawn: command line 128.8KB across 3 args (largest single arg 128.8KB); environment 4KB across 61 vars (largest: LS_COLORS at 1.7KB).";

#[test]
fn only_claude_codes_refusal_to_start_a_shell_is_noticed() {
    assert!(too_long(true, REFUSED));
    assert!(!too_long(false, REFUSED));
    // a command's own output: `echo "(E2BIG)"; false`
    assert!(!too_long(true, "Exit code 1\n(E2BIG)"));
    assert!(!too_long(true, "Exit code 1\nCould not start x: exceed the OS exec argument limit (E2BIG)"));
}

#[cfg(unix)]
#[test]
fn the_notice_names_a_large_session_or_says_the_cause_is_unknown() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("s");
    fs::create_dir(&dir).unwrap();
    let unknown = not_started("ann", Some(&dir));
    assert!(unknown.contains("Cause: unknown") && unknown.contains("Restart collab first") && unknown.contains("/clear @ann"), "{unknown}");
    assert_eq!(not_started("ann", None), unknown);
    fs::write(dir.join("a.sh"), "export PATH=\"$PATH:/x\"\n".repeat(4000)).unwrap();
    let likely = not_started("ann", Some(&dir));
    assert!(likely.contains(&format!("{} (89 KiB)", dir.display())) && likely.contains("Restart collab first"), "{likely}");
    // restart first, the path next, /clear last
    let at = |s: &str| likely.find(s).unwrap();
    assert!(at("Restart collab") < at("Else shorten") && at("Else shorten") < at("/clear @ann"), "{likely}");
}
