use super::*;

// Each is one run of a small crate or module whose failing test prints lines
// that look like the tool's own.
const CARGO: &str = include_str!("../../../../tests/fixtures/cargo-test-1.101.0.txt");
const CARGO_QUIET: &str = include_str!("../../../../tests/fixtures/cargo-test-quiet-1.101.0.txt");
const GO: &str = include_str!("../../../../tests/fixtures/go-test-1.27.4.txt");
const GO_JSON: &str = include_str!("../../../../tests/fixtures/go-test-1.27.4.jsonl");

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
    assert_eq!((seen.last(), last), (last.as_ref(), tests(&[(7, 7, 1)]).pop()));
}
