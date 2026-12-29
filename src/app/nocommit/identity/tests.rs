use super::*;
use crate::app::nocommit::tests::{git_out, root};

#[test]
fn git_rejects_an_invalid_name_before_any_write_and_the_form_allows_a_correction() {
    let (_env, tmp, paths) = root("");
    let config = tmp.path().join("gitconfig");
    let mut actions = [Action::Paste("<>".into()), Action::Key(KeyEvent::from(KeyCode::Tab)), Action::Paste("name@example.invalid".into()), Action::Save]
        .into_iter()
        .chain([Action::Key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL)), Action::Paste("Corrected Name".into()), Action::Save]);
    let state = std::cell::Cell::new(0);
    let stop = AtomicBool::new(false);
    // Git starts many times here: up to 9 s in all on a busy Windows machine.
    let until = std::time::Instant::now() + Duration::from_secs(60);
    assert!(
        choose(
            &paths.root,
            true,
            &stop,
            |form| {
                if !form.busy() && state.get() == 0 {
                    state.set(1);
                }
                if !form.busy() && form.note().is_some() {
                    assert_eq!(std::fs::read(&config).unwrap(), b"");
                    assert_eq!(form.fields().count(), 2);
                    if state.get() == 2 {
                        state.set(3);
                    }
                }
                Ok(())
            },
            || {
                assert!(std::time::Instant::now() < until);
                thread::sleep(Duration::from_millis(10));
                if matches!(state.get(), 1 | 3) {
                    let next = actions.next().unwrap();
                    if next == Action::Save {
                        state.set(state.get() + 1);
                    }
                    return Ok(Some(next));
                }
                Ok(None)
            }
        )
        .unwrap()
    );
    assert_eq!(state.get(), 4);
    assert_eq!(git_out(&paths.root, &["config", "--global", "user.name"]), "Corrected Name");
    assert_eq!(git_out(&paths.root, &["config", "--global", "user.email"]), "name@example.invalid");
}

#[test]
fn two_project_processes_save_one_identity_and_stop_cancels_a_lock_wait() {
    const CHILD: &str = "COLLAB_TEST_GIT_IDENTITY_SAVE";
    if let Some(name) = std::env::var_os(CHILD) {
        let name = name.into_string().unwrap();
        let root = std::env::current_dir().unwrap();
        std::fs::write(root.join("saving"), "").unwrap();
        let stop = AtomicBool::new(false);
        assert!(save(&root, true, &[name.clone(), format!("{name}@example.invalid")], &stop).unwrap().ready());
        return;
    }
    let (_env, tmp, paths) = root("");
    let held = save_lock(&paths.root, &AtomicBool::new(false)).unwrap();
    let waiting = Arc::new(AtomicBool::new(false));
    let cancel = waiting.clone();
    let at = paths.root.clone();
    let blocked = thread::spawn(move || save(&at, true, &["Stopped".into(), "stopped@example.invalid".into()], &cancel).unwrap_err().kind());
    thread::sleep(TICK * 2);
    assert!(!blocked.is_finished());
    waiting.store(true, Ordering::Relaxed);
    assert_eq!(blocked.join().unwrap(), io::ErrorKind::Interrupted);

    let mut children = ["Ada", "Grace"].map(|name| {
        let project = tmp.path().join(name);
        std::fs::create_dir(&project).unwrap();
        let child = Command::new(std::env::current_exe().unwrap())
            .current_dir(&project)
            .env(CHILD, name)
            .env("GIT_TRACE2_EVENT", project.join("git.trace"))
            .args(["--exact", "app::nocommit::identity::tests::two_project_processes_save_one_identity_and_stop_cancels_a_lock_wait"])
            .spawn()
            .unwrap();
        (project, child)
    });
    let until = std::time::Instant::now() + Duration::from_secs(5);
    while !children.iter().all(|(project, _)| project.join("saving").exists()) {
        assert!(std::time::Instant::now() < until, "both project processes must reach Save");
        thread::sleep(TICK);
    }
    thread::sleep(TICK * 2);
    assert_eq!(std::fs::read(tmp.path().join("gitconfig")).unwrap(), b"");
    assert!(children.iter_mut().all(|(_, child)| child.try_wait().unwrap().is_none()));
    drop(held);
    for (_, mut child) in children {
        assert!(child.wait().unwrap().success());
    }
    let name = git_out(&paths.root, &["config", "--global", "user.name"]);
    assert!(["Ada", "Grace"].contains(&name.as_str()));
    assert_eq!(git_out(&paths.root, &["config", "--global", "user.email"]), format!("{name}@example.invalid"));
    for candidate in ["Ada", "Grace"] {
        let trace = std::fs::read_to_string(tmp.path().join(candidate).join("git.trace")).unwrap();
        let writes = trace.lines().filter(|line| line.contains(r#""config","--global","--","user."#)).count();
        assert_eq!(writes, if candidate == name { 2 } else { 0 }, "Only the first project may write: {candidate}");
    }
}

#[test]
fn saves_both_fields_before_the_first_commit() {
    let (_env, _tmp, paths) = root("");
    let stop = AtomicBool::new(false);
    assert!(check(&paths.root, false, &stop).unwrap().ready(), "without a Git repository there are no shared commits");
    assert_eq!(check(&paths.root, true, &stop).unwrap().fields, [true, true]);
    let shown = std::cell::Cell::new(false);
    let mut actions =
        [Action::Paste("Ava Rowan".into()), Action::Key(KeyEvent::from(KeyCode::Tab)), Action::Paste("ava@example.invalid".into()), Action::Save].into_iter();
    assert!(
        choose(
            &paths.root,
            true,
            &stop,
            |form| {
                if !form.busy() {
                    assert_eq!(form.fields().count(), 2);
                    shown.set(true);
                }
                Ok(())
            },
            || {
                thread::sleep(Duration::from_millis(10));
                Ok(shown.get().then(|| actions.next()).flatten())
            },
        )
        .unwrap()
    );
    assert!(!paths.root.join(".git").exists());
    first_commit(&paths.root, Missing::Repository, &stop).unwrap();
    assert_eq!(git_out(&paths.root, &["log", "-1", "--format=%an <%ae> / %cn <%ce>"]), "Ava Rowan <ava@example.invalid> / Ava Rowan <ava@example.invalid>");
}

#[test]
fn honors_repository_global_and_environment_values_for_each_role() {
    let (_env, tmp, paths) = root("[user]\n\tname = Existing Name\n");
    let stop = AtomicBool::new(false);
    git_out(&paths.root, &["init", "-q"]);
    assert_eq!(check(&paths.root, false, &stop).unwrap().fields, [false, true]);
    // SAFETY: Nextest runs this test in its own process.
    unsafe {
        std::env::set_var("GIT_AUTHOR_NAME", "Other Author");
        std::env::set_var("GIT_AUTHOR_EMAIL", "author@example.invalid");
    }
    assert_eq!(check(&paths.root, false, &stop).unwrap().fields, [false, true], "the committer still has no email");
    git_out(&paths.root, &["config", "user.email", "repo@example.invalid"]);
    assert!(check(&paths.root, false, &stop).unwrap().ready());
    git_out(&paths.root, &["config", "--unset", "user.email"]);
    assert!(save(&paths.root, false, &["Do not overwrite".into(), "new@example.invalid".into()], &stop).unwrap().ready());
    assert_eq!(git_out(&paths.root, &["config", "--global", "user.name"]), "Existing Name");
    assert_eq!(git_out(&paths.root, &["config", "--global", "user.email"]), "new@example.invalid");
    // Both roles can come entirely from the environment.
    std::fs::write(tmp.path().join("gitconfig"), "").unwrap();
    unsafe {
        std::env::set_var("GIT_COMMITTER_NAME", "Other Committer");
        std::env::set_var("GIT_COMMITTER_EMAIL", "committer@example.invalid");
    }
    assert!(check(&paths.root, false, &stop).unwrap().ready());
}

#[test]
fn a_shadowed_identity_in_a_shared_repository_can_be_checked_again() {
    let (_env, _tmp, paths) = root("[user]\n\tname = Keep This\n\temail = keep@example.invalid\n");
    let stop = AtomicBool::new(false);
    git_out(&paths.root, &["init", "-q"]);
    git_out(&paths.root, &["commit", "--allow-empty", "-m", "Before Collab"]);
    std::fs::write(paths.data.join(SHARED), "").unwrap();
    git_out(&paths.root, &["config", "user.name", ""]);
    assert_eq!(check(&paths.root, false, &stop).unwrap().fields, [true, false]);
    let need = save(&paths.root, false, &["Do not overwrite".into(), String::new()], &stop).unwrap();
    assert!(need.blocked.is_some());
    assert_eq!(git_out(&paths.root, &["config", "--global", "user.name"]), "Keep This");
    assert_eq!(git_out(&paths.root, &["config", "--local", "user.name"]), "");
    git_out(&paths.root, &["config", "--unset", "user.name"]);
    assert!(check(&paths.root, false, &stop).unwrap().ready());
}

#[cfg(unix)]
#[test]
fn slash_stop_before_and_during_an_identity_probe_leaves_no_git_process() {
    use std::os::unix::fs::PermissionsExt;
    let (_env, tmp, paths) = root("");
    let pid = tmp.path().join("git.pid");
    let script = tmp.path().join("git");
    std::fs::write(&script, format!("#!/bin/sh\necho $$ > '{}'\nexec /bin/sleep 30\n", pid.display())).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    // SAFETY: Nextest runs this test in its own process.
    unsafe { std::env::set_var("PATH", tmp.path()) };
    let stop = AtomicBool::new(true);
    assert_eq!(choose(&paths.root, true, &stop, |_| panic!("drawn"), || panic!("read")).unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert!(!pid.exists());
    stop.store(false, Ordering::Relaxed);
    let until = std::time::Instant::now() + Duration::from_secs(5);
    assert!(
        !choose(
            &paths.root,
            true,
            &stop,
            |_| Ok(()),
            || {
                assert!(std::time::Instant::now() < until, "fake Git did not start");
                thread::sleep(TICK);
                Ok(pid.metadata().is_ok_and(|meta| meta.len() > 0).then(|| Action::Paste("/stop".into())))
            }
        )
        .unwrap()
    );
    let pid = std::fs::read_to_string(pid).unwrap().trim().parse::<i32>().unwrap();
    // SAFETY: Signal 0 checks whether the process still exists.
    assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "the cancelled probe still runs");
}
