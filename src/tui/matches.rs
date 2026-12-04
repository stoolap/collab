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

//! A search's matches read from a shell command's output: grep, rg or git
//! grep, as "path:line:text", "path:text", "path:count" (-c) or paths only
//! (-l). The screen shows them by file above the output itself.

/// What a search's output says, file by file in the order it found them.
#[derive(Debug, PartialEq)]
pub(super) struct Matches {
    pub(super) files: Vec<File>,
}

#[derive(Debug, PartialEq)]
pub(super) struct File {
    pub(super) path: String,
    /// Its matches; with -c the count only.
    pub(super) count: u32,
    /// Its matching lines, as (line number if given, text); the first few.
    pub(super) lines: Vec<(Option<u32>, String)>,
}

/// How many lines of a file it keeps: the rest are in the output.
const LINES: usize = 5;

/// Whether `command` is a search, its output then one to read: its last
/// stage, past head, tail and sort, is grep, rg or git grep.
pub(super) fn search(command: &str) -> bool {
    let stages = command.split(['|', ';', '&', '\n']).map(str::trim).filter(|s| !s.is_empty());
    let mut last = stages.filter(|s| !matches!(s.split(' ').next(), Some("head" | "tail" | "sort" | "uniq")));
    last.next_back().is_some_and(|s| matches!(s.split(' ').next(), Some("grep" | "rg" | "egrep")) || s.starts_with("git grep "))
}

impl Matches {
    /// The matches in `out`, if every line of it is one: a file's, or the
    /// "--" between grep's context groups. Context lines ("path-12-text")
    /// are left to Raw.
    pub(super) fn read(out: &str) -> Option<Matches> {
        let mut files: Vec<File> = Vec::new();
        for l in out.lines().filter(|l| !l.is_empty() && *l != "--" && !context(l)) {
            let (path, rest) = match l.split_once(':') {
                // grep -c names files with no match too
                Some((_, "0")) => continue,
                Some((p, r)) if is_path(p) => (p, Some(r)),
                // -l: a path only
                None if is_path(l) => (l, None),
                _ => return None,
            };
            let i = match files.iter().position(|f| f.path == path) {
                Some(i) => i,
                None => {
                    files.push(File { path: path.to_owned(), count: 0, lines: Vec::new() });
                    files.len() - 1
                }
            };
            let f = &mut files[i];
            match rest {
                // -c: "path:3"
                Some(r) if !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()) => f.count += r.parse::<u32>().ok()?,
                Some(r) => {
                    f.count += 1;
                    let (n, text) = match r.split_once(':') {
                        Some((n, t)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => (n.parse().ok(), t),
                        _ => (None, r),
                    };
                    if f.lines.len() < LINES {
                        f.lines.push((n, text.trim().to_owned()));
                    }
                }
                None => {}
            }
        }
        (!files.is_empty()).then_some(Matches { files })
    }

    /// Its counts on one line: "12 matches in 3 files", or "3 files" for -l.
    pub(super) fn summary(&self) -> String {
        let files = match self.files.len() {
            1 => "1 file".to_owned(),
            n => format!("{n} files"),
        };
        match self.files.iter().map(|f| f.count).sum::<u32>() {
            0 => files,
            1 => format!("1 match in {files}"),
            n => format!("{n} matches in {files}"),
        }
    }
}

/// Whether `p` reads as a file's path: no spaces, and a dot or a slash in it.
fn is_path(p: &str) -> bool {
    !p.is_empty() && !p.contains(char::is_whitespace) && p.contains(['.', '/'])
}

/// Whether `l` is a context line (-A, -B, -C): "path-12-text"; a match's
/// path ends at its first colon, so a context line's has none. A numbered
/// match ("src/v-2-x.rs:3:hit") is one even when its path holds "-2-".
fn context(l: &str) -> bool {
    let numbered = l.split_once(':').and_then(|(p, r)| Some((p, r.split_once(':')?.0)));
    if numbered.is_some_and(|(p, n)| is_path(p) && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) {
        return false;
    }
    l.match_indices('-').any(|(i, _)| {
        let n = l[i + 1..].split_once('-').map_or("", |(n, _)| n);
        is_path(&l[..i]) && !l[..i].contains(':') && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_is_grep_or_rg_as_its_last_stage() {
        assert!(search("grep -rn foo src"));
        assert!(search("cd ../bob && rg -n 'fn main' src | head -20"));
        assert!(search("git grep -n TODO"));
        assert!(!search("grep -c x a.txt | wc -l"));
        assert!(!search("ls src"));
    }

    #[test]
    fn reads_matches_by_file_with_and_without_line_numbers() {
        let out = "src/a.rs:12:    let x = foo();\nsrc/a.rs:40:foo(1)\nsrc/b.rs:7:// foo: here\n";
        let m = Matches::read(out).unwrap();
        assert_eq!(m.summary(), "3 matches in 2 files");
        assert_eq!(m.files[0].lines, vec![(Some(12), "let x = foo();".to_owned()), (Some(40), "foo(1)".to_owned())]);
        // a colon in the text stays in it
        assert_eq!(m.files[1].lines, vec![(Some(7), "// foo: here".to_owned())]);
        let m = Matches::read("src/a.rs:fn foo() {}\n").unwrap();
        assert_eq!((m.summary().as_str(), &m.files[0].lines[..]), ("1 match in 1 file", &[(None, "fn foo() {}".to_owned())][..]));
    }

    #[test]
    fn reads_counts_paths_and_context() {
        let m = Matches::read("src/a.rs:3\nsrc/b.rs:0\nsrc/c.rs:1\n").unwrap();
        assert_eq!((m.summary().as_str(), m.files.len()), ("4 matches in 2 files", 2));
        assert_eq!(Matches::read("src/a.rs\nsrc/b.rs\n").unwrap().summary(), "2 files");
        let m = Matches::read("src/a.rs-11-before\nsrc/a.rs:12:hit\nsrc/a.rs-13-after\n--\nsrc/b.rs:2:hit\n").unwrap();
        assert_eq!(m.summary(), "2 matches in 2 files");
        // a path with "-2-" in it is still a match's
        assert_eq!(Matches::read("src/v-2-x.rs:3:hit\n").unwrap().files[0].path, "src/v-2-x.rs");
    }

    #[test]
    fn output_that_is_not_matches_is_none() {
        // one file's matches have no path; an error is no match
        assert_eq!(Matches::read("    let x = foo();\n"), None);
        assert_eq!(Matches::read("grep: src: Is a directory\n"), None);
        assert_eq!(Matches::read(""), None);
        // a filter's lines, as cargo's through grep, have no path
        assert_eq!(Matches::read("test result: ok. 3 passed; 0 failed\n"), None);
        // a match whose text holds "-12-" is still a match
        assert_eq!(Matches::read("src/a.rs:3:x-12-y\n").unwrap().files[0].lines, vec![(Some(3), "x-12-y".to_owned())]);
    }
}
