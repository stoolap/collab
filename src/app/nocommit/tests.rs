use super::*;
use crate::tui::nocommit_terminal::terminal_lines;

fn choose(
    paths: &Paths,
    missing: Missing,
    stop: &AtomicBool,
    show: impl FnMut(&Shown) -> io::Result<()>,
    input: impl FnMut() -> io::Result<Option<Action>>,
) -> io::Result<bool> {
    super::choose(paths, missing, CommitMode::AskWithoutIdentity, stop, show, input).map(|next| next == Next::Go)
}

/// The question for a directory with no repository, for the screen corpus.
pub(in crate::app) fn record_first_commit(session: &mut tern_sdk::Session<Msg>) {
    let root = Path::new("/work/customers/northwind/warehouse-inventory-service").to_owned();
    let paths = Paths::new(root, Path::new("/work/sock").to_owned());
    assert_eq!(show(&paths, Missing::Repository, CommitMode::Ask, StartScreen::tern(session, "collab")).unwrap(), Next::Exit);
}

pub(in crate::app) fn record_missing_git(session: &mut tern_sdk::Session<Msg>) {
    let paths = Paths::new("/work/customers/northwind/warehouse-inventory-service".into(), "/work/sock".into());
    assert_eq!(show(&paths, Missing::Git, CommitMode::Ask, StartScreen::tern(session, "collab")).unwrap(), Next::Exit);
}

/// Held while a test's git reads the config it set: `cargo test` runs the
/// tests in one process, with one environment.
static ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A root and its data, git reading only `config` while the guard is held.
pub(super) fn root(config: &str) -> (std::sync::MutexGuard<'static, ()>, tempfile::TempDir, Paths) {
    let env = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let global = tmp.path().join("gitconfig");
    std::fs::write(&global, config).unwrap();
    // SAFETY: this test's process only
    unsafe {
        std::env::set_var("GIT_CONFIG_GLOBAL", &global);
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        for v in ["GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL", "GIT_COMMITTER_NAME", "GIT_COMMITTER_EMAIL", "EMAIL"] {
            std::env::remove_var(v);
        }
    }
    let dir = tmp.path().join("project");
    std::fs::create_dir(&dir).unwrap();
    // the data outside the root, as in collab's home
    let paths = Paths { data: tmp.path().join("data"), ..Paths::new(dir, tmp.path().join("sock")) };
    paths.make_data().unwrap();
    (env, tmp, paths)
}

const NAMED: &str = "[user]\n\tname = T\n\temail = t@t\n[init]\n\tdefaultBranch = main\n";

pub(super) fn git_out(root: &Path, args: &[&str]) -> String {
    let o = Command::new("git").arg("-C").arg(root).args(args).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim().to_owned()
}

fn make(paths: &Paths, missing: Missing) -> Result<(), String> {
    first_commit(&paths.root, missing, &AtomicBool::new(false))
}

#[test]
fn a_commit_the_person_made_while_asked_stays_as_it_was() {
    let (_env, _tmp, paths) = root(NAMED);
    git_out(&paths.root, &["init", "-q"]);
    // asked with no commit; the person commits a file before Enter
    std::fs::write(paths.root.join("file"), "mine").unwrap();
    git_out(&paths.root, &["add", "file"]);
    git_out(&paths.root, &["commit", "-q", "-m", "Mine"]);
    let before = git_out(&paths.root, &["rev-parse", "HEAD", "HEAD^{tree}"]);
    make(&paths, Missing::Commit).unwrap();
    assert_eq!(git_out(&paths.root, &["rev-parse", "HEAD", "HEAD^{tree}"]), before);
    assert_eq!(git_out(&paths.root, &["log", "--format=%s"]), "Mine");
    assert_eq!(git_out(&paths.root, &["status", "--porcelain"]), "");
}

#[test]
fn a_signing_setting_git_cannot_read_is_said_and_no_commit_is_made() {
    let (_env, _tmp, paths) = root(NAMED);
    git_out(&paths.root, &["init", "-q"]);
    git_out(&paths.root, &["config", "commit.gpgSign", "typo"]);
    let error = make(&paths, Missing::Commit).unwrap_err();
    assert!(error.contains("commit.gpgsign"), "{error}");
    assert_eq!(needed(&paths), Some(Missing::Commit));
}

#[test]
fn a_git_that_writes_much_and_fails_says_why_without_esc() {
    let (_env, _tmp, paths) = root(NAMED);
    // more than a pipe holds, as a loud hook or signer may write
    let loud = "alias.loud=!yes 'it failed' | head -c 300000 >&2; exit 1";
    let (send, got) = std::sync::mpsc::channel();
    let at = paths.root.clone();
    thread::spawn(move || send.send(git(&at, &["-c", loud, "loud"], &AtomicBool::new(false))));
    let error = got.recv_timeout(Duration::from_secs(10)).expect("git waits on its full pipe").unwrap_err();
    assert!(error.starts_with("it failed"), "{}", &error[..40]);
}

#[test]
fn it_is_asked_only_where_there_is_no_commit_and_no_choice_yet() {
    let (_env, _tmp, paths) = root(NAMED);
    assert_eq!(needed(&paths), Some(Missing::Repository));
    git_out(&paths.root, &["init", "-q"]);
    assert_eq!(needed(&paths), Some(Missing::Commit));
    std::fs::write(paths.data.join(SHARED), "").unwrap();
    assert_eq!(needed(&paths), None);
    std::fs::remove_file(paths.data.join(SHARED)).unwrap();
    git_out(&paths.root, &["commit", "-q", "--allow-empty", "-m", "one"]);
    assert_eq!(needed(&paths), None);
}

#[test]
fn the_first_commit_is_empty_and_main_waits_for_the_review() {
    let (_env, _tmp, paths) = root(NAMED);
    std::fs::write(paths.root.join("notes.txt"), "mine").unwrap();
    std::fs::write(paths.root.join("staged.txt"), "mine").unwrap();
    // a directory with no git: the repository too, its files left out
    let never = AtomicBool::new(false);
    assert!(untracked(&paths.root, Missing::Repository, &never).unwrap());
    git_out(&paths.root, &["init", "-q"]);
    git_out(&paths.root, &["add", "staged.txt"]);
    assert!(untracked(&paths.root, Missing::Commit, &never).unwrap());
    make(&paths, Missing::Commit).unwrap();
    assert_eq!(git_out(&paths.root, &["ls-tree", "HEAD"]), "");
    assert_eq!(git_out(&paths.root, &["log", "--format=%s"]), "Initial commit");
    // what the person staged is still staged, and nothing else changed
    assert_eq!(git_out(&paths.root, &["status", "--porcelain"]), "A  staged.txt\n?? notes.txt".to_owned());
    assert_eq!(needed(&paths), None);
    // each member on a branch of its own: its commit leaves main as it was
    let ann = crate::runtime::worktree::workdir(&paths, "ann");
    assert_eq!(ann, paths.data.join("worktrees").join("ann"));
    std::fs::write(ann.join("lexer.rs"), "fn main() {}").unwrap();
    git_out(&ann, &["add", "lexer.rs"]);
    git_out(&ann, &["commit", "-q", "-m", "Lexer"]);
    assert_eq!(git_out(&paths.root, &["log", "--format=%s", "main"]), "Initial commit");
}

#[test]
fn a_directory_with_no_git_gets_a_repository_and_its_first_commit() {
    let (_env, _tmp, paths) = root(NAMED);
    make(&paths, Missing::Repository).unwrap();
    assert_eq!(git_out(&paths.root, &["log", "--format=%s"]), "Initial commit");
    assert_eq!(crate::runtime::worktree::workdir(&paths, "ann"), paths.data.join("worktrees").join("ann"));
}

#[test]
fn with_no_git_identity_git_says_why_and_the_command() {
    let (_env, _tmp, paths) = root("[user]\n\tuseConfigOnly = true\n");
    let error = make(&paths, Missing::Repository).unwrap_err();
    assert!(error.contains("git config --global user.email"), "{error}");
    // the repository stays; the commit is what is asked for next
    assert_eq!(needed(&paths), Some(Missing::Commit));
}

#[cfg(unix)]
#[test]
fn slash_stop_stops_a_commit_that_waits_on_its_signature() {
    let (_env, tmp, paths) = root(NAMED);
    // a signing program that waits, as one for a key's PIN does
    let gpg = tmp.path().join("gpg");
    let pid = tmp.path().join("gpg.pid");
    std::fs::write(&gpg, format!("#!/bin/sh\necho $$ > {}\nexec sleep 30\n", pid.display())).unwrap();
    Command::new("chmod").arg("755").arg(&gpg).status().unwrap();
    git_out(&paths.root, &["init", "-q"]);
    git_out(&paths.root, &["config", "commit.gpgsign", "true"]);
    git_out(&paths.root, &["config", "gpg.program", &gpg.to_string_lossy()]);
    let started = std::time::Instant::now();
    let mut create = true;
    let mut command = StopCommand::default();
    let go = choose(
        &paths,
        Missing::Commit,
        &AtomicBool::new(false),
        |_| Ok(()),
        || {
            assert!(started.elapsed() < Duration::from_secs(10), "git did not sign");
            if std::mem::take(&mut create) {
                return Ok(key_action(&mut command, CREATE_KEY));
            }
            thread::sleep(Duration::from_millis(20));
            Ok((pid.metadata().is_ok_and(|meta| meta.len() > 0) && command.paste("/stop")).then_some(Action::Exit))
        },
    )
    .unwrap();
    assert!(!go);
    let signer: u32 = std::fs::read_to_string(&pid).unwrap().trim().parse().unwrap();
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(needed(&paths), Some(Missing::Commit));
    // SAFETY: signal 0 only asks whether the process is there
    let gone = |p: u32| unsafe { libc::kill(p as i32, 0) } != 0;
    let waited = std::time::Instant::now();
    while !gone(signer) {
        assert!(waited.elapsed() < Duration::from_secs(5), "the signing program still runs");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn an_already_stopped_first_commit_does_not_start_git() {
    let (_env, _tmp, paths) = root(NAMED);
    let missing = Missing::Repository;
    let error = apply(&paths, missing, Decision::Create, &AtomicBool::new(true)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    assert!(!paths.root.join(".git").exists());
}

#[cfg(unix)]
#[test]
fn a_stop_ends_each_git_probe_and_missing_git_is_reported() {
    use std::os::unix::fs::PermissionsExt;

    let (_env, tmp, paths) = root(NAMED);
    let program = tmp.path().join("git");
    let pid = tmp.path().join("probe.pid");
    let previous = std::env::var_os("PATH");
    // SAFETY: Nextest runs this test in its own process; ENV also excludes the other Git fixtures.
    unsafe { std::env::set_var("PATH", tmp.path()) };
    let missing = needed_stoppable(&paths, &AtomicBool::new(false));
    assert_eq!(missing.unwrap(), Some(Missing::Git));
    // the screen's own probe, before its first frame
    let ask = |stop: &AtomicBool| choose(&paths, Missing::Commit, stop, |_| panic!("drawn"), || panic!("asked")).map(|_| None);
    for wait_for in ["--verify", "--git-dir", "--porcelain"] {
        let probe = |stop: &AtomicBool| if wait_for == "--porcelain" { ask(stop) } else { needed_stoppable(&paths, stop) };
        std::fs::write(&program, format!("#!/bin/sh\n[ \"$4\" = {wait_for} ] || exit 1\necho $$ > '{}'\nexec /bin/sleep 30\n", pid.display())).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(probe(&AtomicBool::new(true)).unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert!(!pid.exists(), "a stopped step starts no git");
        let stop = AtomicBool::new(false);
        let (pid, result) = thread::scope(|scope| {
            let work = scope.spawn(|| probe(&stop));
            let started = std::time::Instant::now();
            let probe_pid = loop {
                if let Ok(pid) = std::fs::read_to_string(&pid).unwrap_or_default().trim().parse::<i32>() {
                    break Some(pid);
                }
                if work.is_finished() || started.elapsed() > Duration::from_secs(5) {
                    break None;
                }
                thread::sleep(Duration::from_millis(10));
            };
            stop.store(true, Ordering::Relaxed);
            (probe_pid, work.join().unwrap())
        });
        let child = pid.expect("fake rev-parse must start");
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
        // SAFETY: signal 0 only checks whether the process still exists.
        assert_ne!(unsafe { libc::kill(child, 0) }, 0, "the stopped probe still runs");
        std::fs::remove_file(tmp.path().join("probe.pid")).unwrap();
    }
    // SAFETY: the test still owns its PATH.
    unsafe {
        if let Some(path) = previous {
            std::env::set_var("PATH", path);
        } else {
            std::env::remove_var("PATH");
        }
    }
}

#[test]
fn a_failed_apple_tools_probe_never_runs_git() {
    let (_env, _tmp, paths) = root(NAMED);
    let mut calls = 0;
    let result = needed_with(&paths, true, |cmd| {
        calls += 1;
        assert_eq!(cmd.get_program(), "/usr/bin/xcode-select");
        assert_eq!(cmd.get_args().collect::<Vec<_>>(), ["-p"]);
        // Use a fake failed command; never invoke Apple's shim or installer.
        #[cfg(unix)]
        return Command::new("/bin/sh").args(["-c", "exit 1"]).status();
        #[cfg(windows)]
        return Command::new("cmd.exe").args(["/C", "exit 1"]).status();
    });
    assert_eq!(result.unwrap(), Some(Missing::Git));
    assert_eq!(calls, 1);
}

#[cfg(unix)]
#[test]
fn check_again_steps_from_missing_git_to_first_commit_without_committing() {
    use std::os::unix::fs::PermissionsExt;

    let (_env, tmp, paths) = root(NAMED);
    let bin = tmp.path().join("empty-bin");
    std::fs::create_dir(&bin).unwrap();
    // SAFETY: Nextest runs this fixture in a separate process.
    unsafe { std::env::set_var("PATH", &bin) };
    let stop = AtomicBool::new(false);
    let missing = needed_stoppable(&paths, &stop).unwrap().unwrap();
    let seen = std::cell::Cell::new(missing);
    let mut install = true;
    let start = std::time::Instant::now();
    assert!(
        !choose(
            &paths,
            missing,
            &stop,
            |shown| {
                seen.set(shown.missing);
                Ok(())
            },
            || {
                assert!(start.elapsed() < Duration::from_secs(5), "Git check did not finish");
                if std::mem::take(&mut install) {
                    let script = bin.join("git");
                    std::fs::write(&script, "#!/bin/sh\nexit 1\n").unwrap();
                    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
                    return Ok(Some(Action::Check));
                }
                thread::sleep(TICK);
                Ok((seen.get() == Missing::Repository).then_some(Action::Exit))
            }
        )
        .unwrap()
    );
    assert_eq!(missing, Missing::Git);
    assert!(!paths.root.join(".git").exists());
    assert!(!paths.data.join(SHARED).exists());
}

#[cfg(unix)]
#[test]
fn slash_stop_before_and_during_check_again_leaves_no_git_process() {
    use std::os::unix::fs::PermissionsExt;

    let (_env, tmp, paths) = root(NAMED);
    let started = tmp.path().join("probe.pid");
    let script = tmp.path().join("git");
    std::fs::write(&script, format!("#!/bin/sh\necho $$ > '{}'\nexec /bin/sleep 30\n", started.display())).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    // SAFETY: Nextest runs this fixture in a separate process.
    unsafe { std::env::set_var("PATH", tmp.path()) };
    for running in [false, true] {
        let mut command = StopCommand::default();
        let start = std::time::Instant::now();
        let mut choose_again = running;
        let go = choose(
            &paths,
            Missing::Git,
            &AtomicBool::new(false),
            |_| Ok(()),
            || {
                assert!(start.elapsed() < Duration::from_secs(5), "fake Git did not start");
                if std::mem::take(&mut choose_again) {
                    return Ok(key_action(&mut command, CHECK_KEY));
                }
                if !running || started.metadata().is_ok_and(|m| m.len() > 0) {
                    return Ok(command.paste("/stop").then_some(Action::Exit));
                }
                thread::sleep(TICK);
                Ok(None)
            },
        )
        .unwrap();
        assert!(!go);
        assert_eq!(started.exists(), running);
    }
    let pid = std::fs::read_to_string(&started).unwrap().trim().parse::<i32>().unwrap();
    // SAFETY: signal 0 checks whether the process is still present.
    assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "the stopped Git is still running");
}

#[test]
fn slash_input_cannot_choose_work_in_the_shared_directory_or_create_a_commit() {
    for command in ["/stop", "/help", "/s"] {
        let (_env, _tmp, paths) = root(NAMED);
        git_out(&paths.root, &["init", "-q"]);
        let mut stop = StopCommand::default();
        let mut keys = command.chars().map(KeyCode::Char).chain([KeyCode::Enter, KeyCode::Esc]);
        let go = choose(
            &paths,
            Missing::Commit,
            &AtomicBool::new(false),
            |_| Ok(()),
            || {
                let code = keys.next().expect("the screen must exit by /stop or Esc");
                Ok(key_action(&mut stop, KeyEvent::from(code)))
            },
        )
        .unwrap();
        assert!(!go, "{command} selected an action");
        assert!(!paths.data.join(SHARED).exists(), "{command} enabled the shared directory");
        assert_eq!(needed(&paths), Some(Missing::Commit), "{command} changed the repository");
        assert_eq!(keys.next(), (command == "/stop").then_some(KeyCode::Esc));
    }
}

#[test]
fn after_pasting_an_unrecognized_command_the_first_enter_does_not_commit() {
    let mut command = StopCommand::default();
    assert!(!command.paste("/help"));
    assert_eq!(key_action(&mut command, CREATE_KEY), None);
    assert_eq!(key_action(&mut command, CREATE_KEY), Some(Action::Create));
    assert!(command.paste("/stop"));
}

#[test]
fn the_keys_and_both_front_ends_say_the_choice() {
    let mut command = StopCommand::default();
    assert_eq!(key_action(&mut command, KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)), Some(Action::Exit));
    // each key drawn on a Tern button does what the button does
    for (key, action) in [(CREATE_KEY, Action::Create), (SHARE_KEY, Action::Shared), (ESC, Action::Cancel)] {
        assert_eq!(key_action(&mut command, key), Some(action));
    }
    let root = Path::new("/w/p");
    let shown = Shown { root, missing: Missing::Repository, untracked: true, making: false, error: None };
    let text: Vec<String> = terminal_lines(&shown).iter().map(|l| l.to_string()).collect();
    let text = text.join("\n");
    assert!(text.contains("/w/p is not a git repository.") && text.contains(UNTRACKED), "{text}");
    assert!(text.contains("Enter  Create a git repository and the first commit") && text.contains("(S) Work in the shared directory    Esc  Exit"), "{text}");
    let shown = Shown { missing: Missing::Commit, untracked: false, ..shown };
    let text: Vec<String> = terminal_lines(&shown).iter().map(|l| l.to_string()).collect();
    assert!(!text.iter().any(|l| l == UNTRACKED) && text.iter().any(|l| l == "Enter  Create the first commit"));
    // what the shared choice gives up is said beside it
    assert!(text.iter().any(|l| l == SHARED_NOTE));
    let shown = Shown { missing: Missing::Git, ..shown };
    let text = terminal_lines(&shown).iter().map(ToString::to_string).collect::<Vec<_>>().join("\n");
    assert!(text.contains("Git is not available.") && text.contains("Check again"));
    assert!(!text.contains("Create the first commit"));
}

#[test]
fn the_notice_wraps_its_explanation_at_the_brand_limit() {
    use super::super::setup::{BRAND_TEXT_WIDTH, brand_block_width};
    use crate::tui::setup_terminal::{BRAND_WIDTH, branded};
    for missing in [Missing::Git, Missing::Repository, Missing::Commit] {
        let shown = Shown { root: Path::new("/home/robin/test"), missing, untracked: true, making: false, error: None };
        let sentences = [shown.lines(), vec![shown.shared_note()]].concat();
        for s in &sentences {
            assert!(s.chars().count() <= 56, "{s}");
        }
        for width in [40, 200] {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 40)).unwrap();
            term.draw(|f| {
                f.render_widget(branded(terminal_lines(&shown)), f.area());
            })
            .unwrap();
            let buffer = term.backend().buffer();
            let rows: Vec<String> = (0..40).map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect::<String>()).collect();
            let controls = terminal_lines(&shown).into_iter().skip(1).filter(|line| line.alignment == Some(ratatui::layout::Alignment::Center));
            let widest = sentences.iter().map(|s| s.len()).max().unwrap();
            let column = usize::from(brand_block_width(widest, controls.map(|line| line.width()).max().unwrap())).min(usize::from(width - 4));
            let left = (usize::from(width) - column) / 2;
            // Each sentence starts at the same edge, even if its wrap is narrower than the controls.
            for s in &sentences {
                let wrapped = super::super::render::wrap(s, column.min(usize::from(BRAND_TEXT_WIDTH)));
                assert!(
                    rows.windows(wrapped.len()).any(|rs| rs.iter().zip(&wrapped).all(|(r, part)| r.find(part) == Some(left))),
                    "{width}: {s}\n{}",
                    rows.join("\n")
                );
            }
            for r in &rows {
                let used = r.trim();
                assert!(used.chars().count() <= usize::from((width - 4).min(BRAND_WIDTH)), "{width}: {used}");
            }
        }
    }
}

#[test]
fn the_shared_choice_is_kept_and_not_asked_again() {
    let (env, _tmp, paths) = root(NAMED);
    let mut keys = vec![Action::Shared].into_iter();
    let never = AtomicBool::new(false);
    assert!(choose(&paths, Missing::Repository, &never, |_| Ok(()), || Ok(keys.next())).unwrap());
    assert_eq!(needed(&paths), None);
    // the root stays as it was, and the members share it
    assert!(!paths.root.join(".git").exists());
    assert_eq!(crate::runtime::worktree::workdir(&paths, "ann"), paths.root);
    git_out(&paths.root, &["init", "-q"]);
    git_out(&paths.root, &["commit", "-q", "--allow-empty", "-m", "Git installed later"]);
    assert_eq!(crate::runtime::worktree::workdir(&paths, "bob"), paths.root);
    assert!(crate::runtime::worktree::main_tree_git(&paths).is_none());
    // Esc on the question exits, and nothing is kept
    drop(env);
    let (_env, _tmp, paths) = root(NAMED);
    let mut keys = vec![Action::Cancel].into_iter();
    assert!(!choose(&paths, Missing::Repository, &never, |_| Ok(()), || Ok(keys.next())).unwrap());
    assert_eq!(needed(&paths), Some(Missing::Repository));
}
