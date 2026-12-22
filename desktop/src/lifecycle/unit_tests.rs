use std::fs;
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

use super::*;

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

    let cli = bin.join("collab.exe");
    fs::create_dir(&cli).unwrap();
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

#[cfg(target_os = "linux")]
#[track_caller]
pub(super) fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < deadline, "desktop test did not reach the expected state");
        thread::sleep(Duration::from_millis(20));
    }
}
