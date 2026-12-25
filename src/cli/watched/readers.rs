//! The counts of `cargo test` and `go test`, read from their output as it
//! comes. Text that a test prints can look like the tool's own lines, so
//! each reader takes only what fits the place in the run.

use std::borrow::Cow;

use serde::Deserialize;

use crate::nextest::{Lines, Nextest};
use crate::runtime::runs::Progress;

/// What reads one stream of a run: the new progress when `bytes` change it.
pub(super) trait Counter: Send {
    fn feed(&mut self, bytes: &[u8]) -> Option<Progress>;
}

impl Counter for Nextest {
    fn feed(&mut self, bytes: &[u8]) -> Option<Progress> {
        let now = self.feed(bytes).then(|| self.progress())??;
        Some(Progress::Testing { done: now.done, total: Some(now.total), failed: now.failed })
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Counts {
    done: u32,
    failed: u32,
}

impl Counts {
    fn add(&mut self, other: Counts) {
        self.done += other.done;
        self.failed += other.failed;
    }

    fn one(&mut self, failed: bool) {
        self.add(Counts { done: 1, failed: failed.into() });
    }
}

/// `cargo test`: the tests of the binaries that have started. With `-q` the
/// tests of a binary count together, at its result.
#[derive(Default)]
pub(super) struct CargoTest {
    lines: Lines,
    now: Tests,
}

#[derive(Default)]
struct Tests {
    /// Of the binaries that have ended.
    before: Counts,
    /// Of the binary that runs.
    binary: Counts,
    /// Its tests.
    size: u32,
    /// All binaries' tests.
    total: u32,
    /// The binary repeats what its failed tests wrote, until its result.
    repeats: bool,
}

impl Counter for CargoTest {
    fn feed(&mut self, bytes: &[u8]) -> Option<Progress> {
        let before = self.now.progress();
        self.lines.feed(bytes, |line| self.now.line(line));
        Some(self.now.progress()).filter(|now| *now != before)
    }
}

impl Tests {
    fn progress(&self) -> Progress {
        let mut now = self.before;
        now.add(self.binary);
        Progress::Testing { done: now.done, total: Some(self.total), failed: now.failed }
    }

    fn line(&mut self, line: &[u8]) {
        if !matches!(line.first(), Some(b'r' | b't' | b'f')) {
            return;
        }
        let Ok(line) = std::str::from_utf8(line) else { return };
        if let Some(result) = line.strip_prefix("test result: ") {
            if let Some(binary) = result_of(result).filter(|binary| binary.done == self.size) {
                self.end(binary);
            }
        } else if self.repeats {
        } else if let Some(size) = line.strip_prefix("running ").and_then(size_of) {
            // One that crashed has no result.
            self.end(self.binary);
            if let Some(total) = self.total.checked_add(size) {
                (self.size, self.total) = (size, total);
            }
        } else if line == "failures:" {
            self.repeats = self.size > 0;
        } else if self.binary.done < self.size
            && let Some(failed) = line.strip_prefix("test ").and_then(failed)
        {
            self.binary.one(failed);
        }
    }

    fn end(&mut self, binary: Counts) {
        self.before.add(binary);
        (self.binary, self.size, self.repeats) = (Counts::default(), 0, false);
    }
}

/// `4 tests`
fn size_of(count: &str) -> Option<u32> {
    count.strip_suffix(" tests").or_else(|| count.strip_suffix(" test"))?.parse().ok()
}

/// `NAME ... ok`, `NAME ... ignored, REASON`
fn failed(test: &str) -> Option<bool> {
    let (_, outcome) = test.split_once(" ... ")?;
    match outcome.split([' ', ',', ':']).next()? {
        "ok" | "ignored" | "bench" => Some(false),
        "FAILED" => Some(true),
        _ => None,
    }
}

/// `ok. 2 passed; 0 failed; 1 ignored; 0 measured; …`: all tests of a binary.
fn result_of(result: &str) -> Option<Counts> {
    let mut counts = result.split_once(". ")?.1.split("; ");
    let mut count = |name| counts.next()?.strip_suffix(name)?.parse::<u32>().ok();
    let (passed, failed, ignored, measured) = (count(" passed")?, count(" failed")?, count(" ignored")?, count(" measured")?);
    let done = [failed, ignored, measured].into_iter().try_fold(passed, u32::checked_add)?;
    Some(Counts { done, failed })
}

/// `go test`: the packages that have ended, also with `-v`. One without
/// tests does not count.
#[derive(Default)]
pub(super) struct GoPackages {
    lines: Lines,
    now: Counts,
}

impl Counter for GoPackages {
    fn feed(&mut self, bytes: &[u8]) -> Option<Progress> {
        let before = self.now;
        self.lines.feed(bytes, |line| {
            if let Some(failed) = go_package(line) {
                self.now.one(failed);
            }
        });
        let Counts { done, failed } = self.now;
        (self.now != before).then_some(Progress::Packages { done, failed })
    }
}

/// Whether the package failed whose end `line` tells:
/// `ok  \tPACKAGE\t0.1s`, `FAIL\tPACKAGE\t0.1s`, `FAIL\tPACKAGE [build failed]`.
fn go_package(line: &[u8]) -> Option<bool> {
    let (failed, rest) = match line.strip_prefix(b"ok  \t") {
        Some(rest) => (false, rest),
        None => (true, line.strip_prefix(b"FAIL\t")?),
    };
    let end = rest.iter().position(|b| matches!(b, b'\t' | b' ')).filter(|end| *end > 0)?;
    (rest[end] == b'\t' || (failed && rest[end..].starts_with(b" ["))).then_some(failed)
}

/// `go test -json`: the tests that have ended, subtests too.
#[derive(Default)]
pub(super) struct GoTests {
    lines: Lines,
    now: Counts,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct GoEvent<'a> {
    #[serde(borrow)]
    action: Cow<'a, str>,
    /// None: the event is of the package.
    #[serde(borrow)]
    test: Option<Cow<'a, str>>,
}

impl Counter for GoTests {
    fn feed(&mut self, bytes: &[u8]) -> Option<Progress> {
        let before = self.now;
        self.lines.feed(bytes, |line| match serde_json::from_slice(line) {
            Ok(GoEvent { action, test: Some(_) }) if matches!(&*action, "pass" | "skip" | "fail") => self.now.one(action == "fail"),
            _ => {}
        });
        let Counts { done, failed } = self.now;
        (self.now != before).then_some(Progress::Testing { done, total: None, failed })
    }
}

#[cfg(test)]
mod tests;
