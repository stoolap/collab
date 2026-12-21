use std::fs;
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
fn startup_choice_ids_reject_stale_and_unknown_answers_and_close_wakes_the_question() {
    let lifecycle = Lifecycle::default();
    lifecycle.lock().phase = Phase::Starting;
    let wait = || {
        let lifecycle = lifecycle.clone();
        thread::spawn(move || lifecycle.ask(Question::new(NeedsDecision::Setup, Path::new("/project")).view, |_| {}))
    };
    let first = wait();
    until(|| lifecycle.view().is_some());
    assert!(lifecycle.answer(1, "bad").is_err());
    assert!(lifecycle.answer(1, "claude").is_ok());
    assert_eq!(first.join().unwrap(), Some("claude"));
    assert!(lifecycle.answer(1, "claude").is_err());
    let second = wait();
    until(|| lifecycle.view().is_some_and(|view| view.id == 2));
    assert!(lifecycle.answer(1, "claude").is_err());
    lifecycle.cancel_prompt(1);
    assert_eq!(lifecycle.view().unwrap().id, 2);
    assert!(matches!(lifecycle.lock().begin_stop(), Ok(None)));
    assert_eq!(second.join().unwrap(), None);
    assert!(lifecycle.answer(2, "claude").is_err());
    assert_eq!(wait().join().unwrap(), None, "a stop before a question must not wait for an answer");
}

#[test]
fn runtime_worker_errors_and_panics_keep_their_text() {
    let error = guarded(|| Err(io::Error::other("runtime error"))).err().unwrap();
    assert_eq!(error.to_string(), "runtime error");
    let panic = guarded(|| panic!("runtime panic")).err().unwrap();
    assert_eq!(panic.to_string(), "Collab runtime panicked: runtime panic");
}

#[test]
fn force_dialog_only_targets_the_project_that_is_still_stopping() {
    let lifecycle = Lifecycle::default();
    lifecycle.lock().control = Some(Control::default());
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
        assert_eq!(lifecycle.finish_force_dialog(choice).is_some(), force);
        assert!(lifecycle.finish_force_dialog(DialogChoice::Force).is_none());
    }
}

#[track_caller]
pub(super) fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < deadline, "desktop test did not reach the expected state");
        thread::sleep(Duration::from_millis(20));
    }
}
