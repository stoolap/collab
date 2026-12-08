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

//! A native member's apply_patch (semih #8684): the `*** Begin Patch`
//! format Codex models write, parsed borrowing from the patch, matched as
//! Codex does (exact, then trailing space, then all space, then fancy
//! punctuation), and written only once every file of it applies: a patch
//! that fails, or names a path outside the worktree, changes nothing.

use std::fs;
use std::path::{Component, Path, PathBuf};

/// One file's change.
#[derive(Debug, PartialEq, Eq)]
enum Hunk<'a> {
    Add { path: &'a str, lines: Vec<&'a str> },
    Delete { path: &'a str },
    Update { path: &'a str, to: Option<&'a str>, chunks: Vec<Chunk<'a>> },
}

/// A run of an update: the lines it replaces and with what.
#[derive(Debug, Default, PartialEq, Eq)]
struct Chunk<'a> {
    /// The `@@ …` line to find first, if any.
    at: Option<&'a str>,
    old: Vec<&'a str>,
    new: Vec<&'a str>,
    /// `*** End of File`: matched at the file's end.
    eof: bool,
}

fn parse(patch: &str) -> Result<Vec<Hunk<'_>>, String> {
    let mut lines = patch.trim().lines().enumerate().peekable();
    match lines.next() {
        Some((_, l)) if l.trim() == "*** Begin Patch" => {}
        _ => return Err("the patch does not start with '*** Begin Patch'".into()),
    }
    let mut hunks = Vec::new();
    loop {
        let Some((n, line)) = lines.next() else { return Err("the patch does not end with '*** End Patch'".into()) };
        let line = line.trim_end();
        let n = n + 1;
        if line.trim() == "*** End Patch" {
            if lines.next().is_some() {
                return Err(format!("line {n}: text after '*** End Patch'"));
            }
            break;
        }
        if let Some(path) = line.strip_prefix("*** Add File: ") {
            let mut add = Vec::new();
            while let Some((_, l)) = lines.next_if(|(_, l)| l.starts_with('+')) {
                add.push(&l[1..]);
            }
            hunks.push(Hunk::Add { path: path.trim(), lines: add });
        } else if let Some(path) = line.strip_prefix("*** Delete File: ") {
            hunks.push(Hunk::Delete { path: path.trim() });
        } else if let Some(path) = line.strip_prefix("*** Update File: ") {
            let to = lines.next_if(|(_, l)| l.starts_with("*** Move to: ")).map(|(_, l)| l["*** Move to: ".len()..].trim());
            let mut chunks: Vec<Chunk> = Vec::new();
            while let Some((m, l)) = lines.next_if(|(_, l)| !l.starts_with("*** ") || l.trim_end() == "*** End of File") {
                if l.trim_end() == "*** End of File" {
                    match chunks.last_mut() {
                        Some(c) => c.eof = true,
                        None => return Err(format!("line {}: '*** End of File' before any change", m + 1)),
                    }
                } else if let Some(at) = l.strip_prefix("@@") {
                    let at = at.trim();
                    chunks.push(Chunk { at: (!at.is_empty()).then_some(at), ..Chunk::default() });
                } else {
                    if chunks.last().is_none_or(|c| c.eof) {
                        chunks.push(Chunk::default());
                    }
                    let Some(c) = chunks.last_mut() else { continue };
                    match l.as_bytes().first() {
                        Some(b' ') => {
                            c.old.push(&l[1..]);
                            c.new.push(&l[1..]);
                        }
                        Some(b'-') => c.old.push(&l[1..]),
                        Some(b'+') => c.new.push(&l[1..]),
                        // an empty line: an empty line of context
                        None => {
                            c.old.push("");
                            c.new.push("");
                        }
                        Some(_) => return Err(format!("line {}: '{l}' starts with none of ' ', '-', '+'", m + 1)),
                    }
                }
            }
            if chunks.iter().all(|c| c.old.is_empty() && c.new.is_empty()) && to.is_none() {
                return Err(format!("line {n}: an update of {} with no change", path.trim()));
            }
            hunks.push(Hunk::Update { path: path.trim(), to, chunks });
        } else {
            return Err(format!("line {n}: '{line}' is not a file's header (*** Add File:, *** Delete File:, *** Update File:)"));
        }
    }
    if hunks.is_empty() {
        return Err("the patch changes no file".into());
    }
    Ok(hunks)
}

/// `rel` in `root`, refused if it could leave it: absolute, `..`, or
/// through a link that leads out.
fn inside(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let p = Path::new(rel);
    if rel.is_empty() || !p.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)) {
        return Err(format!("{rel}: only a path inside the worktree, relative and with no '..', can be patched"));
    }
    let full = root.join(p);
    // the deepest part that exists, as the system resolves it
    let real_root = fs::canonicalize(root).map_err(|e| format!("{}: {e}", root.display()))?;
    let mut probe = full.as_path();
    loop {
        if let Ok(real) = fs::canonicalize(probe) {
            if !real.starts_with(&real_root) {
                return Err(format!("{rel}: leads out of the worktree"));
            }
            return Ok(full);
        }
        probe = probe.parent().ok_or_else(|| format!("{rel}: leads out of the worktree"))?;
    }
}

/// Whether `a` and `b` are one line at `level`: 0 exact, 1 but trailing
/// space, 2 but space at either end, 3 and fancy dashes, quotes, spaces.
fn same(a: &str, b: &str, level: u8) -> bool {
    match level {
        0 => a == b,
        1 => a.trim_end() == b.trim_end(),
        2 => a.trim() == b.trim(),
        _ => {
            let plain = |c| match c {
                '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
                '\u{2018}'..='\u{201B}' => '\'',
                '\u{201C}'..='\u{201F}' => '"',
                '\u{00A0}' | '\u{2002}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => ' ',
                c => c,
            };
            a.trim().chars().map(plain).eq(b.trim().chars().map(plain))
        }
    }
}

/// Where `pat` is in `lines` from `from`, at the end first if `eof`.
fn seek(lines: &[&str], pat: &[&str], from: usize, eof: bool) -> Option<usize> {
    if pat.len() > lines.len() {
        return None;
    }
    let last = lines.len() - pat.len();
    for level in 0..4 {
        let hit = |i: usize| pat.iter().zip(&lines[i..]).all(|(p, l)| same(l, p, level));
        if eof && last >= from && hit(last) {
            return Some(last);
        }
        if let Some(i) = (from..=last).find(|&i| hit(i)) {
            return Some(i);
        }
    }
    None
}

/// `text` with `chunks` applied; `path` names it in an error.
fn update(text: &str, chunks: &[Chunk], path: &str) -> Result<String, String> {
    let crlf = text.contains("\r\n");
    let mut lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    // the empty piece after the last line end is no line
    if lines.last() == Some(&"") {
        lines.pop();
    }
    let mut edits: Vec<(usize, usize, &[&str])> = Vec::with_capacity(chunks.len());
    let mut from = 0;
    for c in chunks {
        if let Some(at) = c.at {
            let i = seek(&lines, &[at], from, false).ok_or_else(|| format!("{path}: no line '{at}' to change after"))?;
            from = i + 1;
        }
        if c.old.is_empty() {
            edits.push((lines.len(), 0, &c.new));
            continue;
        }
        let mut old: &[&str] = &c.old;
        let mut new: &[&str] = &c.new;
        let mut found = seek(&lines, old, from, c.eof);
        // a last empty line of context is the file's last line end
        if found.is_none() && old.last() == Some(&"") {
            old = &old[..old.len() - 1];
            if new.last() == Some(&"") {
                new = &new[..new.len() - 1];
            }
            found = seek(&lines, old, from, c.eof);
        }
        let i = found.ok_or_else(|| format!("{path}: the lines to change were not found:\n{}", c.old.join("\n")))?;
        edits.push((i, old.len(), new));
        from = i + old.len();
    }
    edits.sort_by_key(|e| e.0);
    let eol = if crlf { "\r\n" } else { "\n" };
    let mut out = String::with_capacity(text.len() + chunks.iter().map(|c| c.new.iter().map(|l| l.len() + 2).sum::<usize>()).sum::<usize>());
    let mut at = 0;
    let mut push = |l: &str| {
        out.push_str(l);
        out.push_str(eol);
    };
    for (i, n, new) in edits {
        if i < at {
            return Err(format!("{path}: two changes overlap"));
        }
        lines[at..i].iter().for_each(|l| push(l));
        new.iter().for_each(|l| push(l));
        at = i + n;
    }
    lines[at..].iter().for_each(|l| push(l));
    Ok(out)
}

/// What a file is to be once the patch applies: its text, or none to
/// delete it.
type Write_ = (PathBuf, Option<String>);

/// Applies `patch` in `root`, the worktree: every file is worked out
/// first, and only then written; if a write fails, those written are put
/// back. The model reads what it says.
pub fn apply(patch: &str, root: &Path) -> Result<String, String> {
    let hunks = parse(patch)?;
    let mut writes: Vec<Write_> = Vec::with_capacity(hunks.len() + 1);
    let mut said = String::from("Success. Updated the following files:");
    let mut lines = |mark: char, path: &str| {
        said.push('\n');
        said.push(mark);
        said.push(' ');
        said.push_str(path);
    };
    for h in &hunks {
        match h {
            Hunk::Add { path, lines: add } => {
                let mut text = String::with_capacity(add.iter().map(|l| l.len() + 1).sum());
                for l in add {
                    text.push_str(l);
                    text.push('\n');
                }
                writes.push((inside(root, path)?, Some(text)));
                lines('A', path);
            }
            Hunk::Delete { path } => {
                let p = inside(root, path)?;
                if !p.is_file() {
                    return Err(format!("{path}: no such file to delete"));
                }
                writes.push((p, None));
                lines('D', path);
            }
            Hunk::Update { path, to, chunks } => {
                let p = inside(root, path)?;
                let text = fs::read_to_string(&p).map_err(|e| format!("{path}: {e}"))?;
                let text = update(&text, chunks, path)?;
                match to {
                    Some(to) => {
                        writes.push((inside(root, to)?, Some(text)));
                        writes.push((p, None));
                        lines('M', to);
                    }
                    None => {
                        writes.push((p, Some(text)));
                        lines('M', path);
                    }
                }
            }
        }
    }
    write(writes)?;
    Ok(said)
}

/// Each write done in turn; on a failure, each done is put back as it was.
fn write(writes: Vec<Write_>) -> Result<(), String> {
    let mut done: Vec<(PathBuf, Option<Vec<u8>>)> = Vec::with_capacity(writes.len());
    for (path, text) in writes {
        let before = fs::read(&path).ok();
        let r = match &text {
            Some(t) => path.parent().map_or(Ok(()), fs::create_dir_all).and_then(|()| fs::write(&path, t)),
            None => fs::remove_file(&path),
        };
        if let Err(e) = r {
            for (p, was) in done.into_iter().rev() {
                let _ = match was {
                    Some(b) => fs::write(&p, b),
                    None => fs::remove_file(&p),
                };
            }
            return Err(format!("{}: {e}; the files written before it were put back", path.display()));
        }
        done.push((path, before));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for (p, t) in files {
            let p = d.path().join(p);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, t).unwrap();
        }
        d
    }

    fn read(d: &tempfile::TempDir, p: &str) -> Option<String> {
        fs::read_to_string(d.path().join(p)).ok()
    }

    #[test]
    fn a_patch_adds_updates_moves_and_deletes() {
        let d = tree(&[("a.txt", "one\ntwo\nthree\nfour\n"), ("b.txt", "gone\n"), ("c.txt", "x\ny\n")]);
        let patch = "*** Begin Patch
*** Add File: new/n.txt
+hello
+world
*** Update File: a.txt
@@ one
-two
+2
 three
@@
-four
+4
*** Delete File: b.txt
*** Update File: c.txt
*** Move to: d.txt
 x
-y
+z
*** End Patch";
        let said = apply(patch, d.path()).unwrap();
        assert_eq!(said, "Success. Updated the following files:\nA new/n.txt\nM a.txt\nD b.txt\nM d.txt");
        assert_eq!(read(&d, "new/n.txt").unwrap(), "hello\nworld\n");
        assert_eq!(read(&d, "a.txt").unwrap(), "one\n2\nthree\n4\n");
        assert_eq!(read(&d, "b.txt"), None);
        assert_eq!(read(&d, "c.txt"), None);
        assert_eq!(read(&d, "d.txt").unwrap(), "x\nz\n");
    }

    #[test]
    fn lines_match_past_space_and_fancy_punctuation_and_crlf_stays() {
        let d = tree(&[("a.txt", "fn a() {  \r\n    let s = \u{201C}hi\u{201D};\r\n}\r\n")]);
        let patch = "*** Begin Patch\n*** Update File: a.txt\n fn a() {\n-let s = \"hi\";\n+    let s = \"bye\";\n }\n*** End Patch\n";
        apply(patch, d.path()).unwrap();
        // as Codex: the patch's context lines are written, its own spaces
        assert_eq!(read(&d, "a.txt").unwrap(), "fn a() {\r\n    let s = \"bye\";\r\n}\r\n");
    }

    #[test]
    fn end_of_file_matches_the_last_lines() {
        let d = tree(&[("a.txt", "x\nend\nx\nend\n")]);
        let patch = "*** Begin Patch\n*** Update File: a.txt\n x\n-end\n+last\n*** End of File\n*** End Patch";
        apply(patch, d.path()).unwrap();
        assert_eq!(read(&d, "a.txt").unwrap(), "x\nend\nx\nlast\n");
    }

    #[test]
    fn a_failing_patch_changes_no_file() {
        let d = tree(&[("a.txt", "one\n"), ("b.txt", "two\n")]);
        // the first file applies, the second does not: neither is written
        let patch = "*** Begin Patch\n*** Update File: a.txt\n-one\n+1\n*** Add File: c.txt\n+c\n*** Update File: b.txt\n-nope\n+2\n*** End Patch";
        let e = apply(patch, d.path()).unwrap_err();
        assert!(e.contains("b.txt: the lines to change were not found"), "{e}");
        assert_eq!((read(&d, "a.txt").unwrap(), read(&d, "c.txt")), ("one\n".into(), None));
        assert!(apply("*** Begin Patch\n*** Delete File: none.txt\n*** End Patch", d.path()).unwrap_err().contains("no such file"));
        for bad in [
            "just text",
            "*** Begin Patch\n*** Update File: a.txt\n-one\n+1",
            "*** Begin Patch\n*** Frob File: a\n*** End Patch",
            "*** Begin Patch\n*** End Patch",
        ] {
            assert!(apply(bad, d.path()).is_err(), "{bad}");
        }
        assert_eq!(read(&d, "a.txt").unwrap(), "one\n");
    }

    #[test]
    fn a_path_out_of_the_worktree_is_refused() {
        let outer = tempfile::tempdir().unwrap();
        let d = tree(&[("a.txt", "one\n")]);
        let out = outer.path().join("o.txt");
        for p in ["../o.txt", "/tmp/o.txt", "sub/../../o.txt", ""] {
            let patch = format!("*** Begin Patch\n*** Update File: a.txt\n-one\n+1\n*** Add File: {p}\n+x\n*** End Patch");
            assert!(apply(&patch, d.path()).is_err(), "{p}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outer.path(), d.path().join("link")).unwrap();
            let patch = "*** Begin Patch\n*** Update File: a.txt\n-one\n+1\n*** Add File: link/o.txt\n+x\n*** End Patch";
            assert!(apply(patch, d.path()).unwrap_err().contains("leads out of the worktree"));
        }
        assert!(!out.exists());
        assert_eq!(read(&d, "a.txt").unwrap(), "one\n");
    }

    #[test]
    fn a_failed_write_puts_back_the_files_written_before_it() {
        let d = tree(&[("a.txt", "one\n")]);
        // a directory where the file is to be written: the write fails
        fs::create_dir(d.path().join("dir.txt")).unwrap();
        let writes =
            vec![(d.path().join("a.txt"), Some("1\n".into())), (d.path().join("new.txt"), Some("n\n".into())), (d.path().join("dir.txt"), Some("x".into()))];
        assert!(write(writes).unwrap_err().contains("put back"));
        assert_eq!(read(&d, "a.txt").unwrap(), "one\n");
        assert_eq!(read(&d, "new.txt"), None);
    }
}
