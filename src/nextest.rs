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

fn run_starts(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("Starting ") else { return false };
    let mut words = rest.split_ascii_whitespace();
    let is_count = |word: Option<&str>| word.is_some_and(|word| word.parse::<u32>().is_ok());
    is_count(words.next())
        && matches!(words.next(), Some("test" | "tests"))
        && words.next() == Some("across")
        && is_count(words.next())
        && matches!(words.next(), Some("binary" | "binaries"))
}

/// The lines of an output that comes in parts, without the over-long ones.
#[derive(Debug, Default)]
pub(crate) struct Lines {
    /// The bytes after the last line end.
    partial: Vec<u8>,
    /// Over-long: the rest of this line is skipped.
    skipping: bool,
}

impl Lines {
    /// Gives `read` each line that `bytes` end.
    pub(crate) fn feed(&mut self, bytes: &[u8], mut read: impl FnMut(&[u8])) {
        let mut rest = bytes;
        while let Some(end) = rest.iter().position(|&b| b == b'\n') {
            let (line, after) = rest.split_at(end);
            rest = &after[1..];
            if self.skipping {
                self.skipping = false;
            } else if self.partial.len() + line.len() > LINE_MAX {
                self.partial.clear();
            } else if self.partial.is_empty() {
                read(line);
            } else {
                self.partial.extend_from_slice(line);
                read(&self.partial);
                self.partial.clear();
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
    }
}

#[derive(Debug, Default)]
pub struct Nextest {
    lines: Lines,
    run: Run,
}

#[derive(Debug, Default)]
struct Run {
    /// Ignore places after a summary or missing bytes, until a new run starts.
    ended: bool,
    now: Option<Progress>,
}

impl Nextest {
    /// Wait for a new run. Its previous failure count cannot be recovered.
    pub(crate) fn after_gap() -> Self {
        Self { run: Run { ended: true, now: None }, ..Self::default() }
    }

    /// Reads `bytes` of output; true when the progress changed.
    pub fn feed(&mut self, bytes: &[u8]) -> bool {
        let before = self.run.now;
        self.lines.feed(bytes, |line| self.run.line(line));
        self.run.now != before
    }

    /// The run's progress, while one runs: none before its first finished
    /// test and none after its summary.
    pub fn progress(&self) -> Option<Progress> {
        self.run.now
    }
}

impl Run {
    fn line(&mut self, line: &[u8]) {
        let Ok(line) = std::str::from_utf8(line) else { return };
        let line = line.trim_start();
        // a new run starts again; the summary ends one, and the failures
        // it lists again do not count twice
        let ends = line.starts_with("Summary [");
        if ends || run_starts(line) {
            self.ended = ends;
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
        let (Ok(done), Ok(total)) = (done.trim().parse::<u32>(), total.trim().parse::<u32>()) else { return };
        if done == 0 || done > total {
            return;
        }
        // a final try is `TRY 2 PASS`; other words are not nextest's
        let word = match status.strip_prefix("TRY ").and_then(|t| t.split_once(' ')) {
            Some((n, word)) if n.parse::<u32>().is_ok() => word,
            Some(_) => return,
            None => status,
        };
        let signal = word.strip_prefix("SIG").is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_uppercase()));
        let failed = match word {
            "PASS" | "LEAK" => false,
            "FAIL" | "LEAK-FAIL" | "TIMEOUT" | "ABORT" => true,
            _ if signal => true,
            _ => return,
        };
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
        assert!(n.lines.partial.len() <= LINE_MAX);
        // the over-long line is skipped to its end, the next one counts
        assert!(!n.feed(b" (1/2)\n"));
        assert!(n.feed(b"    PASS [ 0.1s] (1/2) c a\n"));
    }

    #[test]
    fn only_a_nextest_status_with_a_place_in_its_run_counts() {
        let mut n = Nextest::default();
        assert!(n.feed(b"    PASS [ 0.1s] (1/4) c a\n"));
        let one = n.progress();
        for other in [
            "    Building [=======>    ] (3/5) crate\n",
            "    PASS [ 0.1s] (8/0) c a\n",
            "    PASS [ 0.1s] (5/4) c a\n",
            "    PASS [ 0.1s] (0/4) c a\n",
            "    TRY x PASS [ 0.1s] (2/4) c a\n",
            "    SIG [ 0.1s] (2/4) c a\n",
        ] {
            assert!(!n.feed(other.as_bytes()), "{other}");
            assert_eq!(n.progress(), one, "{other}");
        }
        assert!(n.feed(b"  TRY 2 PASS [ 0.1s] (2/4) c b\n"));
        assert!(n.feed(b"    SIGSEGV [ 0.1s] (3/4) c c\n"));
        assert!(n.feed(b"    LEAK-FAIL [ 0.1s] (4/4) c d\n"));
        assert_eq!(n.progress(), Some(Progress { done: 4, total: 4, failed: 2 }));
    }

    #[test]
    fn an_over_long_line_is_dropped_whole_or_in_parts_alike() {
        let line = [vec![b' '; LINE_MAX], b"PASS [ 0.1s] (1/2) c a\n".to_vec()].concat();
        let next = b"    PASS [ 0.1s] (2/2) c b\n";
        let mut whole = Nextest::default();
        assert!(!whole.feed(&line));
        let mut parts = Nextest::default();
        assert!(!parts.feed(&line[..LINE_MAX + 1]));
        assert!(!parts.feed(&line[LINE_MAX + 1..]));
        for n in [&mut whole, &mut parts] {
            assert!(n.feed(next));
            assert_eq!(n.progress(), Some(Progress { done: 2, total: 2, failed: 0 }));
        }
    }
}
