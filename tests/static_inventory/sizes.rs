use std::collections::{BTreeMap, BTreeSet};

const LIMIT: usize = 1200;

pub(super) fn check(lines: &BTreeMap<String, usize>) {
    let errors = differences(lines, &listed(include_str!("../rust-file-sizes.txt")));
    assert!(errors.is_empty(), "Rust file sizes:\n{}", errors.join("\n"));
}

fn listed(list: &str) -> BTreeMap<&str, usize> {
    let mut listed = BTreeMap::new();
    for line in list.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#')) {
        let entry = line.split_once('#').filter(|(_, reason)| !reason.trim().is_empty()).and_then(|(record, _)| {
            let (file, count) = record.trim().split_once(' ')?;
            Some((file, count.parse().ok()?))
        });
        let Some((file, count)) = entry else { panic!("invalid rust-file-sizes.txt entry: {line}") };
        assert!(listed.insert(file, count).is_none(), "duplicate file: {line}");
    }
    listed
}

fn test_file(file: &str) -> bool {
    let (folders, name) = file.rsplit_once('/').unwrap_or(("", file));
    name == "tests.rs" || name.ends_with("_tests.rs") || name.ends_with("_cases.rs") || folders.split('/').any(|folder| folder == "tests")
}

fn differences(lines: &BTreeMap<String, usize>, listed: &BTreeMap<&str, usize>) -> Vec<String> {
    let mut errors = Vec::new();
    let production = lines.iter().map(|(file, count)| (file.as_str(), *count)).filter(|(file, _)| !test_file(file));
    let large: BTreeMap<_, _> = production.filter(|(_, count)| *count > LIMIT).collect();
    let files: BTreeSet<_> = large.keys().chain(listed.keys()).copied().collect();
    for file in files {
        match (large.get(file), listed.get(file)) {
            (Some(count), None) => {
                errors.push(format!("{file}: {count} lines, the limit is {LIMIT}. Move part of the code to a new module."));
            }
            (Some(count), Some(limit)) if count > limit => {
                errors.push(format!("{file}: {count} lines, its limit in rust-file-sizes.txt is {limit}. Move the added code to another module."));
            }
            (None, Some(_)) => {
                let now = lines.get(file).map_or("the file does not exist".to_owned(), |count| format!("{count} lines"));
                errors.push(format!("{file}: {now}, the limit is {LIMIT}. Remove its line from rust-file-sizes.txt."));
            }
            _ => {}
        }
    }
    errors
}

#[test]
fn file_sizes_reject_growth_and_stale_lines() {
    let lines = [
        ("src/at_limit.rs", 1200),
        ("src/new.rs", 1201),
        ("src/same.rs", 1500),
        ("src/smaller.rs", 1400),
        ("src/grown.rs", 1501),
        ("src/split.rs", 1200),
        ("src/a/tests.rs", 5000),
        ("src/a/site_tests.rs", 5000),
        ("src/a/open_cases.rs", 5000),
        ("src/a/tests/open.rs", 5000),
        ("src/contests.rs", 1300),
    ]
    .map(|(file, count)| (file.to_owned(), count))
    .into();
    let list = "# note\nsrc/same.rs 1500 # a\nsrc/smaller.rs 1500 # b\nsrc/grown.rs 1500 # c\nsrc/split.rs 1500 # d\nsrc/gone.rs 1500 # e\n";
    assert_eq!(
        differences(&lines, &listed(list)),
        [
            "src/contests.rs: 1300 lines, the limit is 1200. Move part of the code to a new module.",
            "src/gone.rs: the file does not exist, the limit is 1200. Remove its line from rust-file-sizes.txt.",
            "src/grown.rs: 1501 lines, its limit in rust-file-sizes.txt is 1500. Move the added code to another module.",
            "src/new.rs: 1201 lines, the limit is 1200. Move part of the code to a new module.",
            "src/split.rs: 1200 lines, the limit is 1200. Remove its line from rust-file-sizes.txt.",
        ]
    );
}

#[test]
#[should_panic(expected = "invalid rust-file-sizes.txt entry")]
fn file_sizes_need_a_reason() {
    listed("src/large.rs 1500");
}
