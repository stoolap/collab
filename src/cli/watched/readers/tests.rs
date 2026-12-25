use super::*;

// Each is one run of a small crate or module whose failing test prints lines
// that look like the tool's own.
const CARGO: &str = include_str!("../../../../tests/fixtures/cargo-test-1.101.0.txt");
const CARGO_QUIET: &str = include_str!("../../../../tests/fixtures/cargo-test-quiet-1.101.0.txt");
const GO: &str = include_str!("../../../../tests/fixtures/go-test-1.27.4.txt");
const GO_JSON: &str = include_str!("../../../../tests/fixtures/go-test-1.27.4.jsonl");
// Of small crates with a warning, and with an error.
const CLIPPY: &str = include_str!("../../../../tests/fixtures/cargo-clippy-1.101.0.txt");
const CLIPPY_QUIET: &str = include_str!("../../../../tests/fixtures/cargo-clippy-quiet-1.101.0.txt");
const CHECK: &str = include_str!("../../../../tests/fixtures/cargo-check-1.101.0.txt");
// Of one crate with two warnings and a denied lint, without colors and with them.
const CLIPPY_MIXED: &str = include_str!("../../../../tests/fixtures/cargo-clippy-mixed-1.101.0.txt");
const CLIPPY_COLOR: &str = include_str!("../../../../tests/fixtures/cargo-clippy-color-1.101.0.txt");

type Line = (Option<Step>, Option<&'static str>, u32, u32);

fn builds(lines: &[Line]) -> Vec<Progress> {
    lines.iter().map(|&(step, name, warnings, errors)| Progress::Building { step, name: name.map(str::to_owned), warnings, errors }).collect()
}

#[test]
fn a_build_shows_its_last_crate_and_each_warning_and_error_once() {
    let (compiling, checking) = (Some(Step::Compiling), Some(Step::Checking));
    let expected = [
        (compiling, Some("dep-one"), 0, 0),
        (checking, Some("dep_two"), 0, 0),
        (checking, Some("dep_two"), 1, 0),
        // The build script's own.
        (checking, Some("dep_two"), 2, 0),
        (checking, Some("app"), 2, 0),
        (checking, Some("app"), 3, 0),
        (checking, Some("app"), 4, 0),
        (checking, Some("app"), 5, 0),
        (Some(Step::Finished), None, 5, 0),
    ];
    assert_eq!(read(Build::default(), CLIPPY), builds(&expected));
    let failed = [(checking, Some("bad"), 0, 0), (checking, Some("bad"), 0, 1), (checking, Some("bad"), 0, 2), (Some(Step::Failed), None, 0, 2)];
    assert_eq!(read(Build::default(), CHECK), builds(&failed));
    assert_eq!(read(Build::default(), CLIPPY_QUIET), builds(&[(None, None, 1, 0), (None, None, 2, 0), (None, None, 3, 0)]));
    let mixed = [
        (checking, Some("mixed"), 0, 0),
        (checking, Some("mixed"), 1, 0),
        (checking, Some("mixed"), 2, 0),
        (checking, Some("mixed"), 2, 1),
        (Some(Step::Failed), None, 2, 1),
    ];
    assert_eq!(read(Build::default(), CLIPPY_MIXED), builds(&mixed));
    assert_eq!(read(Build::default(), CLIPPY_COLOR), builds(&mixed));
    assert_eq!(read(Build::json(), CLIPPY_MIXED), builds(&[(checking, Some("mixed"), 0, 0), (Some(Step::Failed), None, 0, 0)]));
}

#[test]
fn a_failed_build_stays_failed_while_other_crates_go_on() {
    let more = "error: could not compile `a` (lib) due to 1 previous error\n   Compiling b v1.0.0\nwarning: unused\nerror: linking failed\n    Finished `dev` profile\n";
    let failed = Some(Step::Failed);
    assert_eq!(read(Build::default(), more), builds(&[(failed, None, 0, 0), (failed, None, 1, 0), (failed, None, 1, 1)]));
}

#[test]
fn a_build_s_short_messages_count_and_other_lines_do_not() {
    let short = "app/src/lib.rs:1:51: warning: unused variable: `y`: help: prefix it\nbad/src/lib.rs:1:34: error[E0308]: mismatched types: expected `u32`\nerror: could not compile `bad` (lib) due to 1 previous error\nwarning: build failed, waiting for other jobs to finish...\nwarning: `app` (lib) generated 1 warning\nwarning: 1 warning emitted\nwarning: 2 warnings emitted\nerror: aborting due to 2 previous errors\n";
    assert_eq!(read(Build::default(), short), builds(&[(None, None, 1, 0), (None, None, 1, 1), (Some(Step::Failed), None, 1, 1)]));
    let other = "    Updating crates.io index\n    Blocking waiting for file lock on build directory\n    Checking a b v1.0.0\n    Checking app version\n    Finished\n      Checking inner v0.1.0 (DIR)\n12 | error: text\nnote: warning: text\nerrors: 3\n\nsrc/a.rs:1: error: text\n   Compiling ";
    assert_eq!(read(Build::default(), other), []);
}

/// What each line of `text` changes the progress to.
fn read(mut counter: impl Counter, text: &str) -> Vec<Progress> {
    text.split_inclusive('\n').filter_map(|line| counter.feed(line.as_bytes())).collect()
}

fn tests(counts: &[(u32, u32, u32)]) -> Vec<Progress> {
    counts.iter().map(|&(done, total, failed)| Progress::Testing { done, total: Some(total), failed }).collect()
}

#[test]
fn cargo_test_counts_each_test_and_the_total_of_the_binaries_that_started() {
    let seen = read(CargoTest::default(), CARGO);
    assert_eq!(seen, tests(&[(0, 4, 0), (1, 4, 0), (2, 4, 0), (3, 4, 0), (4, 4, 1), (4, 6, 1), (5, 6, 1), (6, 6, 1), (6, 7, 1), (7, 7, 1)]));
}

#[test]
fn a_quiet_cargo_test_counts_a_binary_at_its_result() {
    let seen = read(CargoTest::default(), CARGO_QUIET);
    assert_eq!(seen, tests(&[(0, 4, 0), (4, 4, 1), (4, 6, 1), (6, 6, 1), (6, 7, 1), (7, 7, 1)]));
}

#[test]
fn a_test_binary_without_a_result_leaves_the_next_one_its_place() {
    let crashed = "running 3 tests\ntest a ... ok\nrunning 2 tests\ntest b ... FAILED\ntest c ... bench:  1 ns/iter (+/- 0)\ntest d ... ok\n";
    assert_eq!(read(CargoTest::default(), crashed).last(), tests(&[(3, 5, 1)]).last());
    // Neither a wrong line nor counts that cannot be go past the total.
    let odd = "test a ... ok\ntest result: ok. 5 passed; 0 failed; 0 ignored; 0 measured;\nrunning x tests\nrunning 1 test\ntest a ... maybe\ntest a\ntest result: ok. 4294967295 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out\nrunning 4294967295 tests\n";
    assert_eq!(read(CargoTest::default(), odd), tests(&[(0, 1, 0)]));
}

#[test]
fn go_test_counts_the_packages_that_have_tests() {
    let packages = |counts: &[(u32, u32)]| counts.iter().map(|&(done, failed)| Progress::Packages { done, failed }).collect::<Vec<_>>();
    assert_eq!(read(GoPackages::default(), GO), packages(&[(1, 0), (2, 1), (3, 2)]));
    // The tests' own lines of `-v` do not count.
    let more = "=== RUN   TestA\n--- PASS: TestA (0.00s)\nPASS\nok  \tm/a\t(cached)\nok  \tm/b\t0.1s\tcoverage: 80.0% of statements\nFAIL\tm/c [setup failed]\n\tm/d\t\tcoverage: 0.0% of statements\nok  \t\t1s\nFAIL\tm/e\nFAIL\nok  \tno package\n";
    assert_eq!(read(GoPackages::default(), more), packages(&[(1, 0), (2, 0), (3, 1)]));
}

#[test]
fn go_test_json_counts_the_tests_and_no_text_of_theirs() {
    let tests = [(1, 1), (2, 1), (3, 1), (4, 1), (5, 1)].map(|(done, failed)| Progress::Testing { done, total: None, failed });
    assert_eq!(read(GoTests::default(), GO_JSON), tests);
}

#[test]
fn a_line_in_parts_counts_once() {
    let mut whole = CargoTest::default();
    let last = whole.feed(CARGO.as_bytes());
    let mut parts = CargoTest::default();
    let seen: Vec<_> = CARGO.as_bytes().chunks(7).filter_map(|part| parts.feed(part)).collect();
    assert_eq!(last, tests(&[(7, 7, 1)]).pop());
    assert_eq!(seen.last(), last.as_ref());
}
