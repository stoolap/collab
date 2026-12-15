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

//! How far a `cargo nextest run` has got, read from its output as it
//! comes. Out of a terminal nextest writes a line per finished test with
//! its place in the run, `PASS [   0.002s] (  7/121) crate test`; a
//! try that is retried has no place yet, `(───────)`.

/// The tests finished of the run's total, and how many of them failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub done: u32,
    pub total: u32,
    pub failed: u32,
}

/// A line longer than this is no nextest status line: dropped, so output
/// without line ends cannot grow the buffer.
const LINE_MAX: usize = 4096;

#[derive(Debug, Default)]
pub struct Nextest {
    /// The bytes after the last line end.
    partial: Vec<u8>,
    /// Over-long: the rest of this line is skipped.
    skipping: bool,
    /// After a summary: what it lists again is no new place.
    ended: bool,
    now: Option<Progress>,
}

impl Nextest {
    /// Reads `bytes` of output; true when the progress changed.
    pub fn feed(&mut self, bytes: &[u8]) -> bool {
        let before = self.now;
        let mut rest = bytes;
        while let Some(end) = rest.iter().position(|&b| b == b'\n') {
            let (line, after) = rest.split_at(end);
            rest = &after[1..];
            if self.skipping {
                self.skipping = false;
            } else if self.partial.is_empty() {
                self.line(line);
            } else {
                let mut whole = std::mem::take(&mut self.partial);
                whole.extend_from_slice(line);
                self.line(&whole);
                whole.clear();
                self.partial = whole;
            }
        }
        if !self.skipping {
            if self.partial.len() + rest.len() > LINE_MAX {
                self.partial.clear();
                self.skipping = true;
            } else {
                self.partial.extend_from_slice(rest);
            }
        }
        self.now != before
    }

    /// The run's progress, while one runs: none before its first finished
    /// test and none after its summary.
    pub fn progress(&self) -> Option<Progress> {
        self.now
    }

    fn line(&mut self, line: &[u8]) {
        let Ok(line) = std::str::from_utf8(line) else { return };
        let line = line.trim_start();
        // a new run starts again; the summary ends one, and the failures
        // it lists again do not count twice
        if line.starts_with("Starting ") || line.starts_with("Summary [") {
            self.ended = line.starts_with("Summary [");
            self.now = None;
            return;
        }
        if self.ended {
            return;
        }
        let Some((status, after)) = line.split_once(" [") else { return };
        let Some((_, after)) = after.split_once("] (") else { return };
        let Some((place, _)) = after.split_once(')') else { return };
        let Some((done, total)) = place.split_once('/') else { return };
        let (Ok(done), Ok(total)) = (done.trim().parse(), total.trim().parse()) else { return };
        let word = status.rsplit(' ').next().unwrap_or_default();
        let failed = matches!(word, "FAIL" | "TIMEOUT" | "ABORT") || word.starts_with("SIG");
        let was = self.now.map_or(0, |p| p.failed);
        self.now = Some(Progress { done, total, failed: was + u32::from(failed) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUN: &str = include_str!("../tests/fixtures/nextest-0.9.152.txt");

    #[test]
    fn a_recorded_run_counts_each_place_and_its_one_failure_then_ends_at_the_summary() {
        let mut n = Nextest::default();
        let mut seen = Vec::new();
        for line in RUN.split_inclusive('\n') {
            if n.feed(line.as_bytes()) {
                seen.push(n.progress());
            }
        }
        let places: Vec<_> = seen.iter().flatten().collect();
        // the padded first places count; a retried try's `(───────)` does not
        assert_eq!(places.first(), Some(&&Progress { done: 1, total: 121, failed: 0 }));
        assert_eq!(places.len(), 121);
        assert_eq!(places.last().map(|p| (p.done, p.failed)), Some((121, 1)));
        assert!(places.windows(2).all(|w| w[1].done == w[0].done + 1));
        // the summary clears it; FLAKY and FAIL repeated after it do not come back
        assert_eq!(seen.last(), Some(&None));
        assert_eq!(n.progress(), None);
    }

    #[test]
    fn a_line_split_across_reads_counts_once_whole() {
        let mut n = Nextest::default();
        assert!(!n.feed(b"        PASS [   0.002s] (  "));
        assert!(n.feed(b"3/1710) collab a\n   "));
        assert_eq!(n.progress(), Some(Progress { done: 3, total: 1710, failed: 0 }));
        assert!(n.feed(b"     FAIL [   0.1s] (  4/1710) collab b\n"));
        assert_eq!(n.progress(), Some(Progress { done: 4, total: 1710, failed: 1 }));
    }

    #[test]
    fn a_second_run_in_the_same_command_starts_again() {
        let mut n = Nextest::default();
        n.feed(b"    FAIL [ 0.1s] (1/2) c a\n    Summary [ 1s] 2 tests run\n    Starting 3 tests across 1 binary\n");
        assert_eq!(n.progress(), None);
        n.feed(b"    PASS [ 0.1s] (1/3) c a\n");
        assert_eq!(n.progress(), Some(Progress { done: 1, total: 3, failed: 0 }));
    }

    #[test]
    fn other_output_and_a_line_without_an_end_give_no_progress() {
        let mut n = Nextest::default();
        let build = "   Compiling collab v0.7.0\nwarning: unused (1/2)\nerror[E0425]: cannot find value `x` (3/4)\n    Finished `test` profile\n";
        assert!(!n.feed(build.as_bytes()));
        assert!(!n.feed(&vec![b'x'; LINE_MAX * 3]));
        assert!(n.partial.len() <= LINE_MAX);
        // the over-long line is skipped to its end, the next one counts
        assert!(!n.feed(b" (1/2)\n"));
        assert!(n.feed(b"    PASS [ 0.1s] (1/2) c a\n"));
    }
}
