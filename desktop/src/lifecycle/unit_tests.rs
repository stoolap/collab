use std::fs;
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

use super::*;

#[cfg(unix)]
pub(crate) fn build_cli() -> PathBuf {
    // A window test's own process has another home, where cargo finds no toolchain.
    if let Some(cli) = std::env::var_os("COLLAB_DESKTOP_TEST_CLI") {
        return cli.into();
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| root.join("target"), PathBuf::from);
    let target = std::env::current_dir().unwrap().join(target);
    let mut build = std::process::Command::new(env!("CARGO"));
    let status = build.current_dir(root).args(["build", "--locked", "--bin", "collab", "--target-dir"]).arg(&target).status().unwrap();
    assert!(status.success(), "could not build the CLI for the desktop tests: {status}");
    target.join("debug/collab").canonicalize().expect("Cargo did not build the CLI")
}

#[cfg(not(target_os = "linux"))]
#[test]
fn only_a_pressed_button_is_a_choice() {
    use rfd::MessageDialogResult::{Cancel, Custom, No, Ok, Yes};

    let questions: [&[DialogChoice]; 3] = [&[DialogChoice::Discard], &[DialogChoice::Force], &[DialogChoice::KeepRunning, DialogChoice::Stop]];
    for actions in questions {
        for &action in actions {
            assert!(pressed(actions, &Custom(action.label().into()).into()) == action);
        }
        for other in [Custom("Cancel".into()), Custom("Another".into()), Cancel, Yes, No, Ok] {
            assert!(pressed(actions, &other.into()) == DialogChoice::Cancel);
        }
    }
}

#[test]
fn packaged_cli_uses_platform_specific_candidates() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let bin = root.join("bin");
    let private = root.join("lib/collab-desktop");
    fs::create_dir(&bin).unwrap();
    fs::create_dir_all(&private).unwrap();
    fs::write(bin.join("collab"), []).unwrap();
    fs::write(private.join("collab"), []).unwrap();

    assert!(packaged_cli(&bin, "windows").is_err());
    assert_eq!(packaged_cli(&bin, "linux").unwrap(), private.join("collab"));

    fs::write(bin.join("collab.exe"), []).unwrap();
    assert!(packaged_cli(&bin, "windows").is_err(), "the CLI has its own folder");
    let cli = bin.join("bin/collab.exe");
    fs::create_dir_all(&cli).unwrap();
    assert!(packaged_cli(&bin, "windows").is_err());
    fs::remove_dir(&cli).unwrap();
    fs::write(&cli, []).unwrap();
    assert_eq!(packaged_cli(&bin, "windows").unwrap(), cli);

    fs::remove_file(private.join("collab")).unwrap();
    assert!(packaged_cli(&bin, "linux").is_err());
    assert_eq!(packaged_cli(&bin, "macos").unwrap(), bin.join("collab"));
    fs::remove_file(bin.join("collab")).unwrap();
    assert!(packaged_cli(&bin, "macos").is_err());
}

#[test]
fn force_dialog_only_targets_the_project_that_is_still_stopping() {
    let lifecycle = Lifecycle::default();
    let worker = Arc::new(child::Signal::new(0, None));
    lifecycle.lock().worker = Some(worker.clone());
    for (phase, choice, force) in [
        (Phase::Stopped, DialogChoice::Force, false),
        (Phase::Running, DialogChoice::Force, false),
        (Phase::Stopping, DialogChoice::Cancel, false),
        (Phase::Stopping, DialogChoice::Force, true),
    ] {
        {
            let mut state = lifecycle.lock();
            state.phase = phase;
            state.force_dialog = true;
        }
        let target = lifecycle.finish_force_dialog(choice);
        assert_eq!(target.as_ref().is_some_and(|target| Arc::ptr_eq(target, &worker)), force);
        assert!(lifecycle.finish_force_dialog(DialogChoice::Force).is_none());
    }
}

/// On Windows nothing starts while the shell of a terminal does.
#[test]
fn a_stop_during_the_wait_for_a_terminals_shell_starts_no_project() {
    let busy = || io::Error::new(io::ErrorKind::ResourceBusy, "a shell starts");
    let lifecycle = Lifecycle::default();
    let mut tries = 0;
    let started = lifecycle.start_unless_stopped(
        || {
            tries += 1;
            if tries < 3 { Err(busy()) } else { Ok(tries) }
        },
        || (),
    );
    assert_eq!(started.unwrap(), Some(3));

    let mut tries = 0;
    let started = lifecycle.start_unless_stopped(
        || {
            tries += 1;
            if tries == 1 { Err(busy()) } else { Ok(()) }
        },
        || lifecycle.lock().phase = Phase::Stopping,
    );
    assert_eq!((started.unwrap(), tries), (None, 1));
}

#[test]
fn a_project_argument_counts_from_the_folder_of_the_start() {
    const HERE: &str = "COLLAB_TEST_START_FOLDER";
    if std::env::var_os(HERE).is_some() {
        let start = std::env::current_dir().unwrap();
        assert_eq!(project_in(["one".into()].into_iter()).unwrap(), Some(start.join("one")));
        let now = std::env::current_dir().unwrap();
        assert_eq!(now, if cfg!(windows) { std::env::current_exe().unwrap().parent().unwrap().to_owned() } else { start });
        assert!(project_in(["one".into(), "two".into()].into_iter()).is_err());
        assert_eq!(project_in(std::iter::empty()).unwrap(), None);
        return;
    }
    // The current folder belongs to the whole process.
    let dir = tempfile::tempdir().unwrap();
    let mut test = std::process::Command::new(std::env::current_exe().unwrap());
    test.args(["--exact", "lifecycle::unit_tests::a_project_argument_counts_from_the_folder_of_the_start"]);
    let output = test.env(HERE, "1").current_dir(dir.path()).output().unwrap();
    assert!(output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"), "{output:?}");
}

/// How long a case waits for the app. A new page takes more than 10 seconds on a loaded machine.
#[cfg(target_os = "linux")]
pub(super) const LIMIT: Duration = Duration::from_secs(25);

#[cfg(target_os = "linux")]
#[track_caller]
pub(super) fn until(ready: impl FnMut() -> bool) {
    until_or(ready, || "desktop test did not reach the expected state".into());
}

/// `state` tells what there is in place of what the case waits for.
#[cfg(target_os = "linux")]
#[track_caller]
pub(super) fn until_or(mut ready: impl FnMut() -> bool, state: impl Fn() -> String) {
    let deadline = Instant::now() + LIMIT;
    while !ready() {
        assert!(Instant::now() < deadline, "{}", state());
        thread::sleep(Duration::from_millis(20));
    }
}
