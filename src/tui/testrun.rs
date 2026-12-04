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

//! A test run read from a shell command's output: cargo test, cargo
//! nextest, go test or pytest. The screen shows its counts and the tests
//! that failed above the output itself.

/// What a test run's output says.
#[derive(Debug, PartialEq)]
pub(super) struct TestRun {
    /// The runner, as tern names its view: "Cargo tests", "Go tests"…
    pub(super) lens: &'static str,
    /// Its counts as the runner words them: (41, "passed"), (1, "failed")…
    /// failures first, then passes, then the rest; no zeros.
    pub(super) counts: Vec<(u32, String)>,
    /// Each test that failed, and the first line of why, if the output has one.
    pub(super) failed: Vec<(String, String)>,
}

/// How many failed tests a run keeps: the rest are in its output.
const FAILED: usize = 8;

impl TestRun {
    /// The run in `out`, if it is the output of a test run.
    pub(super) fn read(out: &str) -> Option<TestRun> {
        cargo(out).or_else(|| nextest(out)).or_else(|| pytest(out)).or_else(|| go(out))
    }

    /// Its counts on one line: "1 failed · 41 passed".
    pub(super) fn summary(&self) -> String {
        self.counts.iter().map(|(n, w)| format!("{n} {w}")).collect::<Vec<_>>().join(" · ")
    }

    fn new(lens: &'static str, counts: Vec<(u32, String)>, mut failed: Vec<(String, String)>) -> Option<TestRun> {
        let mut counts: Vec<_> = counts.into_iter().filter(|c| c.0 > 0).collect();
        if counts.is_empty() {
            return None;
        }
        counts.sort_by_key(|(_, w)| match w.as_str() {
            "failed" | "error" | "errors" | "packages failed" => 0,
            "passed" | "packages ok" => 1,
            _ => 2,
        });
        failed.truncate(FAILED);
        Some(TestRun { lens, counts, failed })
    }
}

/// Adds "N word" to the counts, summing a word already there.
fn add(counts: &mut Vec<(u32, String)>, n: u32, word: &str) {
    match counts.iter_mut().find(|c| c.1 == word) {
        Some(c) => c.0 += n,
        None => counts.push((n, word.to_owned())),
    }
}

/// "41 passed; 1 failed" or "41 passed, 1 failed": each part's number and word.
fn parts(s: &str, sep: char) -> impl Iterator<Item = (u32, &str)> {
    s.split(sep).filter_map(|p| {
        let (n, w) = p.trim().split_once(' ')?;
        Some((n.parse().ok()?, w.trim()))
    })
}

/// cargo test: a "test result:" line for each test binary.
fn cargo(out: &str) -> Option<TestRun> {
    let mut counts = Vec::new();
    for l in out.lines() {
        let Some(r) = l.strip_prefix("test result: ") else { continue };
        let r = r.split_once(". ").map_or(r, |(_, r)| r);
        for (n, w) in parts(r, ';').filter(|(_, w)| matches!(*w, "passed" | "failed" | "ignored")) {
            add(&mut counts, n, w);
        }
    }
    if counts.is_empty() {
        return None;
    }
    // the names under each binary's last "failures:", -q or not
    let mut names = Vec::new();
    let mut lines = out.lines();
    while let Some(l) = lines.next() {
        if l == "failures:" {
            names.extend(lines.by_ref().map_while(|l| l.strip_prefix("    ")));
        }
    }
    let failed = names
        .into_iter()
        .map(|name| {
            // its panic's message, under "---- name stdout ----"
            let head = format!("---- {name} stdout ----");
            let why = out
                .split_once(&head)
                .and_then(|(_, rest)| rest.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("thread '")))
                .unwrap_or_default();
            (name.to_owned(), why.to_owned())
        })
        .collect();
    TestRun::new("Cargo tests", counts, failed)
}

/// cargo nextest: "Summary [ 0.1s] 42 tests run: 41 passed, 1 failed, 2 skipped".
fn nextest(out: &str) -> Option<TestRun> {
    let line = out.lines().rev().find(|l| l.trim_start().starts_with("Summary ["))?;
    let (_, r) = line.split_once(" run: ")?;
    let mut counts = Vec::new();
    for (n, w) in parts(r, ',') {
        add(&mut counts, n, w.split(' ').next().unwrap_or(w));
    }
    let mut failed: Vec<(String, String)> = Vec::new();
    for l in out.lines() {
        // "FAIL [   0.004s] crate::bin name", in the run and again under the summary
        if let Some(name) = l.trim_start().strip_prefix("FAIL [").and_then(|r| r.split_once("] ")).map(|(_, n)| n.trim())
            && !failed.iter().any(|f| f.0 == name)
        {
            failed.push((name.to_owned(), String::new()));
        }
    }
    TestRun::new("Cargo tests", counts, failed)
}

/// pytest: its last line, "==== 1 failed, 41 passed in 0.12s ====", and a
/// "FAILED path::test - why" line for each failure.
fn pytest(out: &str) -> Option<TestRun> {
    let line = out.lines().rev().find(|l| l.starts_with('=') && l.ends_with('=') && l.contains(" in "))?;
    let (r, _) = line.trim_matches(|c| c == '=' || c == ' ').rsplit_once(" in ")?;
    let mut counts = Vec::new();
    for (n, w) in parts(r, ',') {
        add(&mut counts, n, w);
    }
    let failed = out
        .lines()
        .filter_map(|l| l.strip_prefix("FAILED ").or_else(|| l.strip_prefix("ERROR ")))
        .map(|f| {
            let (name, why) = f.split_once(" - ").unwrap_or((f, ""));
            (name.to_owned(), why.to_owned())
        })
        .collect();
    TestRun::new("pytest", counts, failed)
}

/// go test: "--- PASS: TestX (0.00s)" for each test with -v, "--- FAIL:"
/// for each failure with its log under it; without -v only the packages:
/// "ok  \tpkg\t0.01s", "FAIL\tpkg".
fn go(out: &str) -> Option<TestRun> {
    let mut counts = Vec::new();
    let mut failed = Vec::new();
    let mut lines = out.lines().peekable();
    while let Some(l) = lines.next() {
        let t = l.trim_start();
        let Some((word, rest)) = t.strip_prefix("--- ").and_then(|r| r.split_once(": ")) else {
            if t.starts_with("ok  \t") {
                add(&mut counts, 1, "packages ok");
            } else if t.starts_with("FAIL\t") {
                add(&mut counts, 1, "packages failed");
            }
            continue;
        };
        let word = match word {
            "PASS" => "passed",
            "FAIL" => "failed",
            "SKIP" => "skipped",
            _ => continue,
        };
        add(&mut counts, 1, word);
        if word == "failed" {
            let name = rest.split(" (").next().unwrap_or(rest);
            // its log's first line: "    x_test.go:12: want 1, got 2"
            let why = lines.peek().map(|l| l.trim()).filter(|l| !l.starts_with("---") && !l.starts_with("===") && !l.starts_with("FAIL"));
            failed.push((name.to_owned(), why.unwrap_or_default().to_owned()));
        }
    }
    // a package's count says no more than its tests'
    if counts.iter().any(|c| matches!(c.1.as_str(), "passed" | "failed" | "skipped")) {
        counts.retain(|c| !c.1.starts_with("packages"));
    }
    TestRun::new("Go tests", counts, failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cargo_sums_each_binary_and_names_the_failures() {
        let out = "running 3 tests
F.i

failures:

---- lexer::eof stdout ----

thread 'lexer::eof' panicked at src/lexer.rs:40:9:
assertion `left == right` failed
  left: 1
 right: 2

failures:
    lexer::eof

test result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.01s

running 2 tests
test a ... ok
test b ... ok

test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
";
        let r = TestRun::read(out).unwrap();
        assert_eq!((r.lens, r.summary().as_str()), ("Cargo tests", "1 failed · 3 passed · 1 ignored"));
        assert_eq!(r.failed, vec![("lexer::eof".to_owned(), "assertion `left == right` failed".to_owned())]);
    }

    #[test]
    fn a_build_error_is_no_test_run() {
        assert_eq!(TestRun::read("error[E0425]: cannot find value `x` in this scope\n"), None);
        assert_eq!(TestRun::read("test result: ok. 0 passed; 0 failed; 0 ignored\n"), None);
    }

    #[test]
    fn nextest_reads_its_summary_once_for_each_failure() {
        let out = "        PASS [   0.003s] collab store::tests::a
        FAIL [   0.004s] collab lexer::eof
------------
     Summary [   0.120s] 42 tests run: 41 passed, 1 failed, 2 skipped
        FAIL [   0.004s] collab lexer::eof
";
        let r = TestRun::read(out).unwrap();
        assert_eq!(r.summary(), "1 failed · 41 passed · 2 skipped");
        assert_eq!(r.failed, vec![("collab lexer::eof".to_owned(), String::new())]);
    }

    #[test]
    fn pytest_reads_its_last_line_and_failed_lines() {
        let out = "tests/test_x.py .F.                                   [100%]
=========================== short test summary info ============================
FAILED tests/test_x.py::test_y - AssertionError: assert 1 == 2
========================= 1 failed, 2 passed in 0.12s ==========================
";
        let r = TestRun::read(out).unwrap();
        assert_eq!((r.lens, r.summary().as_str()), ("pytest", "1 failed · 2 passed"));
        assert_eq!(r.failed, vec![("tests/test_x.py::test_y".to_owned(), "AssertionError: assert 1 == 2".to_owned())]);
    }

    #[test]
    fn go_counts_tests_with_v_and_packages_without() {
        let out = "=== RUN   TestA
--- PASS: TestA (0.00s)
=== RUN   TestB
--- FAIL: TestB (0.00s)
    x_test.go:12: want 1, got 2
FAIL
FAIL\texample.com/x\t0.01s
";
        let r = TestRun::read(out).unwrap();
        assert_eq!((r.lens, r.summary().as_str()), ("Go tests", "1 failed · 1 passed"));
        assert_eq!(r.failed, vec![("TestB".to_owned(), "x_test.go:12: want 1, got 2".to_owned())]);
        let r = TestRun::read("ok  \texample.com/a\t0.01s\nok  \texample.com/b\t(cached)\n").unwrap();
        assert_eq!(r.summary(), "2 packages ok");
    }
}
