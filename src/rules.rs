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

//! The group's rules (after omp's rulebook): a tool call a
//! member is about to make is checked against them before it runs, by
//! Claude Code's PreToolUse hook (`collab hook`), and one that matches is
//! refused with the rule's words, so a correction said once holds.
//!
//! The rules file is the group's (`rules` in its data directory), a rule a
//! line: `TOOL | TEXT | MESSAGE`. A call of TOOL whose input holds TEXT is
//! refused with MESSAGE; an empty TEXT refuses every call of TOOL. For Bash
//! the input is its command, for another tool its arguments as JSON. Lines
//! starting with `#` and blank lines are left out.

use std::path::{Component, Path, PathBuf};

pub const FILE: &str = "rules";

/// What a new group's rules file holds: the corrections said most often.
pub const DEFAULT: &str = "\
# A rule a line: TOOL | TEXT | MESSAGE. A member's call of TOOL whose input
# holds TEXT is refused with MESSAGE before it runs; an empty TEXT refuses
# every call of TOOL. For Bash the input is its command, for another tool its
# arguments as JSON. Members see a change from their next call on.
Bash | sed -i | Change files with your Edit or Write tool, not sed: each change then stays one exact, reviewable edit.
Bash | sed --in-place | Change files with your Edit or Write tool, not sed: each change then stays one exact, reviewable edit.
Bash | perl -pi | Change files with your Edit or Write tool, not perl: each change then stays one exact, reviewable edit.
Bash | git stash pop | Never pop the shared stash: another session's entry may be on top. Set work aside with a WIP commit.
";

/// The message of the first rule `tool`'s call with `input` breaks.
pub fn broken(rules: &str, tool: &str, input: &serde_json::Value) -> Option<String> {
    let text = match (tool, input["command"].as_str()) {
        ("Bash", Some(c)) => said(c).unwrap_or_else(|| c.to_owned()),
        _ => input.to_string(),
    };
    rules.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).find_map(|l| {
        let mut parts = l.splitn(3, '|').map(str::trim);
        let (t, needle, message) = (parts.next()?, parts.next()?, parts.next()?);
        (t == tool && text.contains(needle)).then(|| message.to_owned())
    })
}

/// A Bash `command` with git's or gh's text left out, its quoted words and
/// heredoc bodies (a commit message, a PR body): what they say about sed is
/// no call of it. None when it runs no git or gh: then all of it is read.
fn said(command: &str) -> Option<String> {
    let words = shell_words(command);
    let mut out = String::new();
    let (mut git, mut start, mut any) = (false, true, false);
    for w in &words {
        match w {
            Word::Op(op) => {
                start = matches!(op.as_str(), "|" | "||" | "&&" | ";" | "&" | "\n" | "(" | ")");
                if start {
                    git = false;
                }
                out.push_str(op);
            }
            Word::Text(t, quoted) => {
                if start {
                    git = t == "git" || t == "gh";
                    any |= git;
                }
                start = false;
                if git && *quoted {
                    continue;
                }
                out.push_str(t);
            }
        }
        out.push(' ');
    }
    any.then_some(out)
}

/// Why an edit of a file in collab's data `data` is refused: its rules,
/// check, allowed calls and database are the person's, and another
/// member's worktree is that member's; member `name` at `cwd` changes only
/// what is in its own worktree there (with no name, a hook of an older
/// collab, the tree `cwd` is in). None for a call that edits no file in it.
fn closed(data: &Path, name: Option<&str>, cwd: &Path, tool: &str, input: &serde_json::Value) -> Option<String> {
    let path = match tool {
        "Edit" | "Write" | "MultiEdit" => input["file_path"].as_str()?,
        "NotebookEdit" => input["notebook_path"].as_str()?,
        _ => return None,
    };
    let at = resolve(cwd, path);
    let trees = data.join("worktrees");
    let own = match name {
        Some(n) => Some(trees.join(n)),
        None => cwd.strip_prefix(&trees).ok().and_then(|r| r.components().next()).map(|c| trees.join(c)),
    };
    (at.starts_with(data) && !own.is_some_and(|o| at.starts_with(o)))
        .then(|| format!("{} is collab's, not yours to change: post what should change in it, or ask the person", at.display()))
}

/// `path` from `cwd` as written, ../ and all: the file need not exist yet.
fn resolve(cwd: &Path, path: &str) -> PathBuf {
    let mut at = PathBuf::new();
    for c in cwd.join(path).components() {
        match c {
            Component::ParentDir => {
                at.pop();
            }
            Component::CurDir => {}
            c => at.push(c),
        }
    }
    at
}

/// Why member `name`'s Bash `command` at `cwd` is refused: it writes a file
/// in its worktree (or in collab's data `data`) with a redirect (`>`, `>>`,
/// `&>`) or `tee`, a change no Edit shows, as `sed -i` is. Writing to
/// /dev/null, outside the tree (/tmp) or to a `$variable`'s path goes on;
/// so does fd plumbing (`2>&1`) and what a heredoc's body, a quote or a
/// comment holds. A `cd` in the command moves where a relative path is.
fn redirected(data: &Path, name: Option<&str>, cwd: &Path, command: &str) -> Option<String> {
    let words = shell_words(command);
    // each target with the directory it is from: none after a cd to
    // where this cannot tell ($dir, ~, -)
    let mut targets = Vec::new();
    let mut here = Some(cwd.to_path_buf());
    let (mut tee, mut cd, mut start) = (false, false, true);
    for (i, w) in words.iter().enumerate() {
        match w {
            Word::Op(op) if matches!(op.as_str(), ">" | ">>" | ">|" | "&>" | "&>>") => {
                if let Some(Word::Text(t, _)) = words.get(i + 1) {
                    targets.push((here.clone(), t.as_str()));
                }
            }
            Word::Op(op) => {
                start = matches!(op.as_str(), "|" | "||" | "&&" | ";" | "&" | "\n" | "(" | ")");
                if start {
                    // a cd with no directory goes home
                    if cd {
                        here = None;
                    }
                    (tee, cd) = (false, false);
                }
                continue;
            }
            Word::Text(t, _) if start => (tee, cd) = (t == "tee", t == "cd"),
            Word::Text(t, _) if tee && !t.starts_with('-') => targets.push((here.clone(), t)),
            Word::Text(t, _) if cd => {
                here = here.filter(|_| !t.starts_with(['$', '~', '-'])).map(|h| resolve(&h, t));
                cd = false;
            }
            Word::Text(..) => {}
        }
        start = false;
    }
    let own = name.map(|n| data.join("worktrees").join(n));
    let (_, t) = targets.into_iter().find(|(here, t)| {
        if t.starts_with(['$', '~']) || t.starts_with("/dev/") {
            return false;
        }
        let at = match here {
            Some(h) => resolve(h, t),
            // from where this cannot tell: only a whole path is known
            None if t.starts_with('/') => PathBuf::from(t),
            None => return false,
        };
        at.starts_with(cwd) || at.starts_with(data) || own.as_ref().is_some_and(|o| at.starts_with(o))
    })?;
    Some(format!(
        "this writes {t} with a shell redirect or tee. Change files with your Edit or Write tool: each change then stays one exact, \
         reviewable edit. Writing to /dev/null or outside your worktree (/tmp) is fine"
    ))
}

/// Why a Bash `command` is refused: it runs find (or bfs, Claude Code's)
/// from the disk's root, the `home` directory or one above it (/Users), a
/// search that takes every core for minutes (semih #6314), also behind
/// sudo, timeout 60 or X=1; one in the worktree goes on.
fn wide(command: &str, home: Option<&Path>) -> Option<String> {
    let (mut find, mut start) = (false, true);
    for w in shell_words(command) {
        match w {
            Word::Op(op) => {
                start = matches!(op.as_str(), "|" | "||" | "&&" | ";" | "&" | "\n" | "(" | ")");
                find = false;
                continue;
            }
            // a wrapper, its options and numbers, or X=1: the command is next
            Word::Text(t, _)
                if start
                    && (matches!(t.as_str(), "sudo" | "timeout" | "nice" | "nohup" | "time" | "env" | "xargs" | "command" | "exec")
                        || t.contains('=')
                        || t.starts_with(|c: char| c == '-' || c.is_ascii_digit())) =>
            {
                continue;
            }
            Word::Text(t, _) if start => find = t == "find" || t == "bfs",
            // find's options before its paths; its expression ends them
            Word::Text(t, _) if find && matches!(t.as_str(), "-H" | "-L" | "-P" | "-E" | "-X" | "-s" | "-x") => {}
            Word::Text(t, _) if find && (t.starts_with('-') || t == "!") => find = false,
            Word::Text(t, _) if find => {
                let p = t.trim_end_matches('/');
                let homed =
                    matches!(p, "" | "~" | "$HOME" | "${HOME}") || home.is_some_and(|h| p.starts_with('/') && h.starts_with(resolve(Path::new("/"), p)));
                if homed {
                    return Some(format!(
                        "find {t} searches the whole disk or home: it takes every core for minutes. Search in your worktree \
                         (`find . …`, or the Glob and Grep tools); where something else is, `query` the group's history \
                         or ask, do not hunt for it"
                    ));
                }
            }
            Word::Text(..) => {}
        }
        start = false;
    }
    None
}

/// A shell command's words and operators, as far as a redirect's target
/// needs: quotes keep a word whole, a heredoc's body is left out, a
/// digit before `>` (2>) is part of the operator, and `>&` takes its fd. A
/// word says whether any of it was quoted.
enum Word {
    Text(String, bool),
    Op(String),
}

fn shell_words(command: &str) -> Vec<Word> {
    let mut out = Vec::new();
    let mut word = String::new();
    let (mut in_word, mut quoted) = (false, false);
    // heredoc delimiters whose bodies start at the next line end
    let mut heredocs: Vec<String> = Vec::new();
    let mut chars = command.chars().peekable();
    let end = |out: &mut Vec<Word>, word: &mut String, in_word: &mut bool, quoted: &mut bool| {
        if *in_word {
            out.push(Word::Text(std::mem::take(word), *quoted));
            (*in_word, *quoted) = (false, false);
        }
    };
    while let Some(c) = chars.next() {
        match c {
            // a comment, to the line's end
            '#' if !in_word => {
                while chars.peek().is_some_and(|n| *n != '\n') {
                    chars.next();
                }
            }
            '\'' | '"' => {
                (in_word, quoted) = (true, true);
                for q in chars.by_ref() {
                    if q == c {
                        break;
                    }
                    word.push(q);
                }
            }
            '\\' => {
                in_word = true;
                if let Some(n) = chars.next() {
                    word.push(n);
                }
            }
            ' ' | '\t' => end(&mut out, &mut word, &mut in_word, &mut quoted),
            '\n' => {
                end(&mut out, &mut word, &mut in_word, &mut quoted);
                out.push(Word::Op("\n".into()));
                // each heredoc's body, in order, to its delimiter's line
                for d in std::mem::take(&mut heredocs) {
                    let mut line = String::new();
                    for l in chars.by_ref() {
                        if l != '\n' {
                            line.push(l);
                        } else if line.trim() == d {
                            break;
                        } else {
                            line.clear();
                        }
                    }
                }
            }
            '>' | '<' | '|' | '&' | ';' | '(' | ')' => {
                // 2> and 1>>: the fd is the operator's
                if c == '>' && in_word && word.chars().all(|d| d.is_ascii_digit()) {
                    word.clear();
                    in_word = false;
                }
                end(&mut out, &mut word, &mut in_word, &mut quoted);
                let mut op = c.to_string();
                while let Some(&n) = chars.peek() {
                    let two = matches!((op.as_str(), n), (">", '>' | '|' | '&') | ("&", '>' | '&') | ("&>", '>') | ("<", '<') | ("<<", '<' | '-') | ("|", '|'));
                    if !two {
                        break;
                    }
                    op.push(n);
                    chars.next();
                }
                match op.as_str() {
                    // >&2, >&-: an fd, no file
                    ">&" => {
                        while chars.peek().is_some_and(|n| n.is_ascii_digit() || *n == '-') {
                            chars.next();
                        }
                    }
                    "<<" | "<<-" => {
                        while chars.peek() == Some(&' ') {
                            chars.next();
                        }
                        let mut d = String::new();
                        while let Some(&n) = chars.peek() {
                            if n.is_whitespace() || matches!(n, ';' | '|' | '&' | '<' | '>' | ')') {
                                break;
                            }
                            if n != '\'' && n != '"' {
                                d.push(n);
                            }
                            chars.next();
                        }
                        heredocs.push(d);
                    }
                    _ => out.push(Word::Op(op)),
                }
            }
            c => {
                in_word = true;
                word.push(c);
            }
        }
    }
    end(&mut out, &mut word, &mut in_word, &mut quoted);
    out
}

/// How many times in a row a member makes the same call with the same
/// result before its hook refuses that call once (omp's loop guard).
pub const LOOP: u32 = 3;

/// A call as the loop guard compares it: its tool and its input, whose keys
/// serde_json keeps sorted, on one line.
pub fn call_key(tool: &str, input: &serde_json::Value) -> String {
    format!("{tool} {input}")
}

/// Where the call member `name` loops on waits for its hook.
fn loop_file(data: &Path, name: &str) -> PathBuf {
    data.join("loops").join(name)
}

/// Keeps the call `key` member `name` loops on, with its `result`, for its
/// hook to refuse; None forgets it.
pub fn keep_loop(data: &Path, name: &str, looped: Option<(&str, &str)>) -> std::io::Result<()> {
    let file = loop_file(data, name);
    let Some((key, result)) = looped else {
        return match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    };
    std::fs::create_dir_all(data.join("loops"))?;
    let short: String = result.chars().take(200).collect::<String>().replace('\n', " ");
    std::fs::write(file, format!("{key}\n{short}"))
}

/// Why member `name`'s call is refused: it is the one it loops on.
fn looped(data: &Path, name: &str, tool: &str, input: &serde_json::Value) -> Option<String> {
    let kept = std::fs::read_to_string(loop_file(data, name)).ok()?;
    let (key, result) = kept.split_once('\n')?;
    (key == call_key(tool, input)).then(|| {
        format!(
            "you made this {tool} call {LOOP} times in a row and it gave the same result each time ({result}). Do not make it again: \
             change the call or try another way; if you are stuck, drop your task with reopen and a handoff note"
        )
    })
}

/// The hook: Claude Code's PreToolUse event in, a refusal out when a rule
/// is broken, a file of collab's is edited by member `name`, a find
/// searches the whole disk, or `name`
/// makes the call it loops on once more; nothing (the
/// call goes on) otherwise, also when the rules or the event cannot be
/// read: a rule never stops the work by failing.
pub fn hook(data: &Path, name: Option<&str>, event: &str) -> Option<String> {
    let e: serde_json::Value = serde_json::from_str(event).ok()?;
    let tool = e["tool_name"].as_str()?;
    let cwd = Path::new(e["cwd"].as_str().unwrap_or(""));
    let message = closed(data, name, cwd, tool, &e["tool_input"])
        .or_else(|| match (tool, e["tool_input"]["command"].as_str()) {
            ("Bash", Some(c)) if !cwd.as_os_str().is_empty() => redirected(data, name, cwd, c),
            _ => None,
        })
        .or_else(|| match (tool, e["tool_input"]["command"].as_str()) {
            ("Bash", Some(c)) => wide(c, std::env::var_os("HOME").as_deref().map(Path::new)),
            _ => None,
        })
        .or_else(|| looped(data, name?, tool, &e["tool_input"]))
        .or_else(|| {
            let rules = std::fs::read_to_string(data.join(FILE)).ok()?;
            broken(&rules, tool, &e["tool_input"])
        })?;
    Some(
        serde_json::json!({"hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": format!("collab's rule: {message}"),
        }})
        .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_call_that_holds_a_rule_s_text_is_refused_with_its_words() {
        let bash = |c: &str| json!({ "command": c });
        assert!(broken(DEFAULT, "Bash", &bash("sed -i 's/a/b/' src/x.rs")).is_some_and(|m| m.contains("not sed")));
        // reading with sed is no change
        assert_eq!(broken(DEFAULT, "Bash", &bash("sed -n 1,20p src/x.rs")), None);
        // what git or gh is given to say is no call of sed: a commit
        // message, a PR body; a call around it still is
        for c in [
            "git commit -qm \"hook: no sed -i on files\"",
            "git add -A && git commit -m 'sed -i is refused'",
            "gh pr create --title x --body-file - <<EOF\nwhy: sed -i was used\nEOF",
        ] {
            assert_eq!(broken(DEFAULT, "Bash", &bash(c)), None, "{c}");
        }
        for c in ["sed -i x f", "bash -c 'sed -i x f'", "git commit -qm x && sed -i x f", "git stash pop", "cd a; git stash pop"] {
            assert!(broken(DEFAULT, "Bash", &bash(c)).is_some(), "{c}");
        }
        // only the rule's tool: an edit whose text says "sed -i" goes on
        assert_eq!(broken(DEFAULT, "Edit", &json!({ "new_string": "sed -i" })), None);
        // an empty text refuses every call of its tool; comments are no rules
        let rules = "# Bash | ls | no\nmcp__collab__wait |  | End your turn instead.";
        assert_eq!(broken(rules, "mcp__collab__wait", &json!({})).as_deref(), Some("End your turn instead."));
        assert_eq!(broken(rules, "Bash", &bash("ls")), None);
    }

    #[test]
    fn the_hook_refuses_the_call_a_member_loops_on_and_only_that() {
        let dir = tempfile::tempdir().unwrap();
        let event = |c: &str| json!({ "tool_name": "Bash", "tool_input": { "command": c } }).to_string();
        let key = call_key("Bash", &json!({ "command": "cargo test" }));
        keep_loop(dir.path(), "bob", Some((&key, "test lexer ... FAILED\nerror"))).unwrap();
        let out: serde_json::Value = serde_json::from_str(&hook(dir.path(), Some("bob"), &event("cargo test")).unwrap()).unwrap();
        let why = out["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap();
        assert!(why.contains("Bash call 3 times in a row") && why.contains("(test lexer ... FAILED error)"), "{why}");
        // another call, another member, or the loop forgotten: it goes on
        assert_eq!(hook(dir.path(), Some("bob"), &event("cargo test -q")), None);
        assert_eq!(hook(dir.path(), Some("alice"), &event("cargo test")), None);
        keep_loop(dir.path(), "bob", None).unwrap();
        keep_loop(dir.path(), "bob", None).unwrap();
        assert_eq!(hook(dir.path(), Some("bob"), &event("cargo test")), None);
    }

    #[test]
    fn the_hook_refuses_as_claude_code_reads_it_and_else_says_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let event = json!({ "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": { "command": "git stash pop" } }).to_string();
        // no rules file: the call goes on
        assert_eq!(hook(dir.path(), None, &event), None);
        std::fs::write(dir.path().join(FILE), DEFAULT).unwrap();
        let out: serde_json::Value = serde_json::from_str(&hook(dir.path(), None, &event).unwrap()).unwrap();
        assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "deny");
        assert!(out["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().starts_with("collab's rule: Never pop"));
        assert_eq!(hook(dir.path(), None, "not json"), None);
    }

    #[test]
    fn a_redirect_or_tee_into_the_worktree_is_a_change_refused() {
        let data = Path::new("/h/.collab/p/1");
        let cwd = Path::new("/h/.collab/p/1/worktrees/bob");
        let said = |c: &str| redirected(data, Some("bob"), cwd, c);
        for c in [
            "cat >> src/x.rs <<EOF\nfn x() {}\nEOF",
            "echo x > a.txt",
            "echo x >a.txt",
            "printf '%s' \"$x\" | tee -a f",
            "cargo test 2> err.log",
            "make &> build.log",
            "cd src && ls; echo y >| ../b.txt",
            "echo x > /h/.collab/p/1/worktrees/bob/c",
            "echo x > ../../check",
            "cat <<'EOF' > notes.md\na > b\nEOF",
            // a cd moves where a relative path is, into the tree too
            "cd /tmp && cd /h/.collab/p/1/worktrees/bob/src && echo x > a.rs",
            "cd $HOME; echo x > /h/.collab/p/1/worktrees/bob/a",
            "ls # a > b\necho y > c",
        ] {
            assert!(said(c).is_some_and(|m| m.contains("Edit or Write")), "{c}");
        }
        for c in [
            "cargo test 2>&1 | tail -5",
            "cmd > /dev/null 2>&1",
            "cargo build >/tmp/out 2>&1",
            "echo x | tee /tmp/log",
            "out=$(mktemp); echo x > \"$out\"",
            "git commit -m \"a > b\"",
            "echo 'x' >&2",
            "cat > /tmp/p.rs <<EOF\nlet a = b > c;\necho > here.txt\nEOF\nrustc /tmp/p.rs",
            "grep -n tee src/x.rs",
            "cat a <<< \"x > y\"",
            // where a cd went, and a comment's text
            "cd /tmp && echo x > out",
            "cd /tmp/w; cd sub && cargo build > log",
            "cd $TMPDIR && echo x > out",
            "cd && echo x > out",
            "ls # a > b",
            "echo a#b",
        ] {
            assert_eq!(said(c), None, "{c}");
        }
        // through the hook, as Claude Code gives it
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("worktrees/bob");
        let event = json!({ "tool_name": "Bash", "cwd": cwd, "tool_input": { "command": "echo x >> src/a.rs" } }).to_string();
        assert!(hook(dir.path(), Some("bob"), &event).is_some_and(|o| o.contains("deny") && o.contains("src/a.rs")));
    }

    #[test]
    fn a_find_over_the_whole_disk_or_home_is_refused() {
        let home = Some(Path::new("/Users/semih"));
        for c in [
            "find / -name \"capturing_block.test\" -path \"*Fixtures*\" 2>/dev/null | head; ls ../chris",
            "find / -name 'block_with_template*'",
            "cd src && find ~ -name x",
            "find ~/ -type f",
            "find $HOME -name x",
            "find -L /Users/semih/ -name x",
            "bfs / -name x",
            "find . /",
            // above home, and behind a wrapper (alice's review of task 666)
            "find /Users -name x",
            "find /Users/semih/.. -name x",
            "sudo find / -name x",
            "timeout 60 find / -name x",
            "nice -n 10 find ~ -name x",
            "LC_ALL=C find / -name x",
        ] {
            assert!(wide(c, home).is_some_and(|m| m.contains("whole disk") && m.contains("query")), "{c}");
        }
        for c in [
            "find . -name x",
            "find src -name '*.rs'",
            "find /tmp -name x",
            "find ~/go/src/x -name y",
            "find /Users/semih/go -name y",
            "timeout 60 cargo test",
            "X=1 make",
            "find . -path / -prune",
            "grep -rn find /",
            "git commit -m \"refuse find / in the hook\"",
            "ls /",
        ] {
            assert_eq!(wide(c, home), None, "{c}");
        }
        // through the hook, as Claude Code gives it, with no cwd nor rules
        let event = json!({ "tool_name": "Bash", "tool_input": { "command": "find / -name x" } }).to_string();
        assert!(hook(Path::new("/nonexistent"), Some("carol"), &event).is_some_and(|o| o.contains("deny")));
    }

    #[test]
    fn a_member_edits_only_its_own_worktree_of_collab_s_data() {
        let data = Path::new("/h/.collab/p/1");
        let cwd = Path::new("/h/.collab/p/1/worktrees/bob");
        let bob = Some("bob");
        let edit = |p: &str| closed(data, bob, cwd, "Edit", &json!({ "file_path": p }));
        // collab's own files, however the path is written, and another's tree
        for p in ["../../check", "/h/.collab/p/1/rules", "src/../../../db/x", "../alice/src/a.rs", "./../../worktrees/bob2/a", "../../main/src/a.rs"] {
            assert!(edit(p).is_some_and(|m| m.contains("is collab's")), "{p}");
        }
        assert!(closed(data, bob, cwd, "NotebookEdit", &json!({ "notebook_path": "../../allowed" })).is_some());
        assert!(closed(data, bob, cwd, "Write", &json!({ "file_path": "../../check" })).is_some());
        // its own tree, and what is outside the data, go on; so do other tools
        for p in ["src/a.rs", "/h/.collab/p/1/worktrees/bob/README.md", "/tmp/x", "../../../2/rules"] {
            assert_eq!(edit(p), None, "{p}");
        }
        assert_eq!(closed(data, bob, cwd, "Read", &json!({ "file_path": "../../check" })), None);
        // its own tree is the one its name gives, not the one it stands in
        let in_alice = Path::new("/h/.collab/p/1/worktrees/alice");
        assert!(closed(data, bob, in_alice, "Edit", &json!({ "file_path": "src/a.rs" })).is_some());
        assert!(closed(data, bob, in_alice, "Edit", &json!({ "file_path": "../bob/a.rs" })).is_none());
        // with no name, an older collab's hook, the tree it stands in
        assert!(closed(data, None, cwd, "Edit", &json!({ "file_path": "src/a.rs" })).is_none());
        assert!(closed(data, None, cwd, "Edit", &json!({ "file_path": "../../check" })).is_some());
        // a member working in the project itself has no tree in the data
        assert!(closed(data, None, Path::new("/src/p"), "Edit", &json!({ "file_path": "/h/.collab/p/1/check" })).is_some());
        // through the hook, with no rules file
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("worktrees/bob");
        let event = json!({ "tool_name": "Edit", "cwd": cwd, "tool_input": { "file_path": "../../check" } }).to_string();
        assert!(hook(dir.path(), bob, &event).is_some_and(|o| o.contains("deny")));
    }
}
