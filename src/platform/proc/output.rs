//! A command run to its end in a group of its own, with its output read and a
//! stop that ends the group.

use super::{ended, group_left, kill_group, spawn_group};
use std::io;
use std::process::{Command, Stdio};

/// Runs `cmd` in its own process group, its stdout read whole: its output
/// and how it ended; None once `cancelled`, the group killed. The caller
/// decides where stderr goes.
pub(crate) fn run_command(cmd: &mut Command, cancelled: &dyn Fn() -> bool) -> io::Result<Option<(Vec<u8>, std::process::ExitStatus)>> {
    run_command_polling(cmd, cancelled, std::time::Duration::from_millis(50))
}

/// A caller that runs many short commands can check for exit sooner.
pub(crate) fn run_command_polling(
    cmd: &mut Command,
    cancelled: &dyn Fn() -> bool,
    interval: std::time::Duration,
) -> io::Result<Option<(Vec<u8>, std::process::ExitStatus)>> {
    Ok(run_command_capped(cmd, cancelled, interval, usize::MAX)?.map(|(out, status)| (out.kept, status)))
}

/// The same, keeping at most `limit` bytes of stdout: `more` counts the
/// rest.
pub(crate) fn run_command_capped(
    cmd: &mut Command,
    cancelled: &dyn Fn() -> bool,
    interval: std::time::Duration,
    limit: usize,
) -> io::Result<Option<(crate::platform::capture::Output, std::process::ExitStatus)>> {
    Ok(run_piped(cmd.stdout(Stdio::piped()), cancelled, interval, limit)?.map(|(out, _, status)| (out, status)))
}

/// What a command wrote and how it ended.
pub struct Ran {
    pub out: Vec<u8>,
    pub errors: Vec<u8>,
    pub status: std::process::ExitStatus,
}

/// The same with stderr too, at most `limit` bytes of each.
pub fn run_with_errors(cmd: &mut Command, cancelled: &dyn Fn() -> bool, limit: usize) -> io::Result<Option<Ran>> {
    run_errors(cmd.stdout(Stdio::piped()), cancelled, limit)
}

/// The same for a command whose stdout nobody may read: `out` is empty.
pub fn run_only_errors(cmd: &mut Command, cancelled: &dyn Fn() -> bool, limit: usize) -> io::Result<Option<Ran>> {
    run_errors(cmd.stdout(Stdio::null()), cancelled, limit)
}

fn run_errors(cmd: &mut Command, cancelled: &dyn Fn() -> bool, limit: usize) -> io::Result<Option<Ran>> {
    let ran = run_piped(cmd.stderr(Stdio::piped()), cancelled, std::time::Duration::from_millis(5), limit)?;
    Ok(ran.map(|(out, errors, status)| Ran { out: out.kept, errors: errors.kept, status }))
}

/// Its stdout, then its stderr, each empty unless `cmd` pipes it.
fn run_piped(
    cmd: &mut Command,
    cancelled: &dyn Fn() -> bool,
    interval: std::time::Duration,
    limit: usize,
) -> io::Result<Option<(super::capture::Output, super::capture::Output, std::process::ExitStatus)>> {
    use super::capture::Capture;

    if cancelled() {
        return Ok(None);
    }
    let mut child = spawn_group(cmd.stdin(Stdio::null()))?;
    let pid = child.id();
    let capture = (|| {
        let out = child.stdout.take().map(|stdout| Capture::start(stdout, limit)).transpose()?;
        io::Result::Ok((out, child.stderr.take().map(|stderr| Capture::start(stderr, limit)).transpose()?))
    })();
    let finished = |capture: &Option<Capture>| capture.as_ref().is_none_or(Capture::is_finished);
    // The command and its pipes all end, or the stop comes: a
    // process it left behind can hold a pipe after it exits.
    let status = if let Ok((out, errors)) = &capture {
        let mut status = None;
        loop {
            if cancelled() {
                break Ok(None);
            }
            if status.is_none() {
                match child.try_wait() {
                    Ok(next) => status = next,
                    Err(e) => break Err(e),
                }
            }
            if status.is_some() && finished(out) && finished(errors) {
                break Ok(status);
            }
            std::thread::sleep(interval);
        }
    } else {
        Ok(None)
    };
    // What it left behind ends with it, before its job is closed.
    if !matches!(status, Ok(Some(_))) || group_left(pid) {
        let _ = kill_group(pid);
    }
    let _ = child.wait();
    ended(pid);
    let (out, errors) = capture?;
    let (out, errors) = (out.map(Capture::finish).transpose(), errors.map(Capture::finish).transpose());
    let Some(status) = status? else { return Ok(None) };
    // Success requires is_finished above, before finish can cut capture short.
    Ok(Some((out?.unwrap_or_default(), errors?.unwrap_or_default(), status)))
}
