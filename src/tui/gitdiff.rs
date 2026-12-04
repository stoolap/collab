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

//! A unified diff read from a shell command's output (git diff, git show,
//! diff -u): each file's hunks, for the screen to draw as an edit's.

use tern_sdk::ui::Hunk;

/// One file's change.
#[derive(Debug, PartialEq)]
pub(super) struct FileDiff {
    pub(super) path: String,
    pub(super) added: usize,
    pub(super) removed: usize,
    pub(super) hunks: Vec<Hunk>,
}

/// How many lines of hunks a diff keeps, over all its files: the rest are
/// in its output.
const LINES: usize = 400;

/// The files a unified diff in `out` changes; none if it holds no hunk.
pub(super) fn read(out: &str) -> Vec<FileDiff> {
    let mut files: Vec<FileDiff> = Vec::new();
    // the "--- a/path" before a "+++": a deleted file's only name
    let mut old = "";
    // the lines the open hunk still has on its old and new side
    let (mut old_n, mut new_n) = (0usize, 0usize);
    let mut kept = 0;
    for l in out.lines() {
        if old_n > 0 || new_n > 0 {
            let Some(f) = files.last_mut() else { break };
            let side = l.chars().next().unwrap_or(' ');
            match side {
                '+' => {
                    new_n = new_n.saturating_sub(1);
                    f.added += 1;
                }
                '-' => {
                    old_n = old_n.saturating_sub(1);
                    f.removed += 1;
                }
                ' ' => {
                    old_n = old_n.saturating_sub(1);
                    new_n = new_n.saturating_sub(1);
                }
                // "\ No newline at end of file"
                '\\' => continue,
                // an empty context line some tools write without its space
                _ if l.is_empty() => {
                    old_n = old_n.saturating_sub(1);
                    new_n = new_n.saturating_sub(1);
                }
                // the hunk was shorter than its head said
                _ => {
                    (old_n, new_n) = (0, 0);
                    continue;
                }
            }
            if kept < LINES
                && let Some(h) = f.hunks.last_mut()
            {
                h.lines.push(if l.is_empty() { " ".into() } else { l.to_owned() });
                kept += 1;
            }
        } else if let Some(p) = l.strip_prefix("--- ") {
            old = p;
        } else if let Some(p) = l.strip_prefix("+++ ") {
            let p = if p == "/dev/null" { old } else { p };
            let p = p.split('\t').next().unwrap_or(p);
            let p = p.strip_prefix("b/").or_else(|| p.strip_prefix("a/")).unwrap_or(p);
            files.push(FileDiff { path: p.to_owned(), added: 0, removed: 0, hunks: Vec::new() });
        } else if let Some(r) = l.strip_prefix("@@ -")
            && let Some(f) = files.last_mut()
        {
            // "@@ -12,5 +12,7 @@ fn x": a side's start and its count, 1 if left out
            let side = |s: &str| {
                let (start, n) = s.split_once(',').unwrap_or((s, "1"));
                Some((start.parse::<u64>().ok()?, n.parse::<usize>().ok()?))
            };
            let Some((o, n)) = r.split_once(" @@").and_then(|(r, _)| r.split_once(" +")) else { continue };
            let (Some((os, on)), Some((ns, nn))) = (side(o), side(n)) else { continue };
            (old_n, new_n) = (on, nn);
            f.hunks.push(Hunk { old_start: Some(os), new_start: Some(ns), lines: Vec::new() });
        }
    }
    files.retain(|f| !f.hunks.is_empty());
    files
}

/// The files' sum on one line: "2 files +12 −3".
pub(super) fn summary(files: &[FileDiff]) -> String {
    let (a, r) = files.iter().fold((0, 0), |(a, r), f| (a + f.added, r + f.removed));
    let n = files.len();
    format!("{n} file{} +{a} −{r}", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_show_gives_each_files_hunks() {
        let out = "commit 1234
Author: ann

    Lexer: numbers

diff --git a/src/lexer.rs b/src/lexer.rs
index 1..2 100644
--- a/src/lexer.rs
+++ b/src/lexer.rs
@@ -10,3 +10,4 @@ fn next
 let a = 1;
--- a line that starts with two dashes
+let b = 2;
+let c = 3;
 }
diff --git a/old.txt b/old.txt
deleted file mode 100644
--- a/old.txt
+++ /dev/null
@@ -1 +0,0 @@
-gone
";
        let files = read(out);
        assert_eq!(files.iter().map(|f| (f.path.as_str(), f.added, f.removed)).collect::<Vec<_>>(), [("src/lexer.rs", 2, 1), ("old.txt", 0, 1)]);
        assert_eq!(files[0].hunks[0].old_start, Some(10));
        assert_eq!(files[0].hunks[0].lines.len(), 5);
        assert_eq!(summary(&files), "2 files +2 −2");
    }

    #[test]
    fn a_stat_or_a_log_is_no_diff() {
        assert!(read(" src/a.rs | 3 ++-\n 1 file changed, 2 insertions(+), 1 deletion(-)\n").is_empty());
        assert!(read("abc123 Lexer: numbers\n").is_empty());
    }
}
