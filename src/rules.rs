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

/// What a new group's rules file holds: how to write one. A file changed in
/// place and the stash popped collab refuses itself (`runs`).
pub const DEFAULT: &str = "\
# A rule a line: TOOL | TEXT | MESSAGE. A member's call of TOOL whose input
# holds TEXT is refused with MESSAGE before it runs; an empty TEXT refuses
# every call of TOOL. For Bash the input is its command, its quoted words
# left out, for another tool its arguments as JSON. Members see a change from
# their next call on. sed -i, perl -i and git stash pop collab refuses itself.
";

/// The message of the first rule `tool`'s call with `input` breaks.
pub fn broken(rules: &str, tool: &str, input: &serde_json::Value) -> Option<String> {
    let text = match (tool, input["command"].as_str()) {
        ("Bash", Some(c)) => said(c),
        _ => input.to_string(),
    };
    rules.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).find_map(|l| {
        let mut parts = l.splitn(3, '|').map(str::trim);
        let (t, needle, message) = (parts.next()?, parts.next()?, parts.next()?);
        (t == tool && text.contains(needle)).then(|| message.to_owned())
    })
}

/// A Bash `command` a word at a time, its quoted words and heredoc bodies
/// left out (a commit message, a PR body, a grep's pattern): what they say
/// about sed is no call of it. A shell's or eval's quoted words are its
/// command, and stay.
fn said(command: &str) -> String {
    let words = shell_words(command);
    let mut out = String::new();
    let (mut shell, mut start) = (false, true);
    for w in &words {
        match w {
            Word::Op(op) => {
                start = starts(op);
                if start {
                    shell = false;
                }
                out.push_str(op);
            }
            Word::Text(t, quoted) => {
                if start {
                    shell = matches!(program(t), "bash" | "sh" | "zsh" | "dash" | "eval");
                }
                start = false;
                if *quoted && !shell {
                    continue;
                }
                out.push_str(t);
            }
        }
        out.push(' ');
    }
    out
}

/// Whether a shell operator starts a new command.
fn starts(op: &str) -> bool {
    matches!(op, "|" | "||" | "&&" | ";" | "&" | "\n" | "(" | ")")
}

/// A command's program as written, without its directory or `.exe`.
fn program(word: &str) -> &str {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    name.strip_suffix(".exe").unwrap_or(name)
}

/// Why a Bash `command` is refused for what it runs: a file changed in
/// place (sed -i, perl -i, ruby -i, awk -i inplace), a change no Edit shows,
/// or the shared stash popped. Read a word at a time, so `sed -Ei`,
/// `sudo sed -i`, `bash -c 'sed -i …'` and `find -exec sed -i` are found,
/// and `grep "sed -i"` is no call of sed.
fn runs(command: &str, depth: u32) -> Option<String> {
    let words = shell_words(command);
    words.split(|w| matches!(w, Word::Op(op) if starts(op))).find_map(|cmd| ran(&texts(cmd), depth))
}

/// A command's words, its operators (redirects) left out.
fn texts(cmd: &[Word]) -> Vec<&str> {
    cmd.iter()
        .filter_map(|w| match w {
            Word::Text(t, _) => Some(t.as_str()),
            Word::Op(_) => None,
        })
        .collect()
}

/// Why one command, its words `args`, is refused for what it runs.
fn ran(args: &[&str], depth: u32) -> Option<String> {
    let (first, rest) = args.get(command_at(args)..)?.split_first()?;
    let name = program(first);
    let in_place = match name {
        "sed" | "gsed" => sed_in_place(rest),
        "perl" | "ruby" => switch_in_place(rest),
        "awk" | "gawk" => rest.windows(2).any(|w| w == ["-i", "inplace"]) || rest.iter().any(|a| matches!(*a, "-iinplace" | "--include=inplace")),
        "bash" | "sh" | "zsh" | "dash" | "eval" if depth < 3 => return inner(name, rest).and_then(|c| runs(&c, depth + 1)),
        "find" if depth < 3 => return found_runs(rest).into_iter().find_map(|cmd| ran(cmd, depth + 1)),
        "git" if stash_popped(rest) => {
            return Some(
                "Never pop the shared stash, nor apply or drop it without naming your entry (git stash apply <sha>): another \
                 session's entry may be on top. Set work aside with a WIP commit."
                    .into(),
            );
        }
        _ => false,
    };
    in_place.then(|| format!("Change files with your Edit or Write tool, not {name} in place: each change then stays one exact, reviewable edit."))
}

/// Where in a command's words `args` its program is: past what only runs
/// it, a group's { or !, VAR=x, sudo, env, and their flags and their
/// flags' numbers or {} (timeout 10, nice -n 5, xargs -I {}).
fn command_at(args: &[&str]) -> usize {
    let mut at = 0;
    let mut prefixed = false;
    while let Some(w) = args.get(at) {
        let prefix = matches!(program(w), "sudo" | "command" | "env" | "nice" | "nohup" | "time" | "timeout" | "exec" | "xargs");
        let numeric = w.starts_with(|c: char| c.is_ascii_digit());
        if !(prefix || matches!(*w, "{" | "!") || (w.contains('=') && !w.starts_with('-')) || (prefixed && (w.starts_with('-') || numeric || *w == "{}"))) {
            break;
        }
        prefixed |= prefix;
        at += 1;
    }
    at
}

/// The command a shell's -c or eval runs, its words `rest`.
fn inner(name: &str, rest: &[&str]) -> Option<String> {
    match name {
        "eval" => Some(rest.join(" ")),
        _ => rest.iter().position(|a| a.starts_with('-') && !a.starts_with("--") && a.contains('c')).and_then(|i| rest.get(i + 1)).map(|s| s.to_string()),
    }
}

/// The commands find's -exec, -execdir, -ok and -okdir run, each to its
/// `;` or `+`.
fn found_runs<'a>(rest: &'a [&'a str]) -> Vec<&'a [&'a str]> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < rest.len() {
        if matches!(rest[i], "-exec" | "-execdir" | "-ok" | "-okdir") {
            let end = rest[i + 1..].iter().position(|a| matches!(*a, ";" | "+")).map_or(rest.len(), |p| i + 1 + p);
            out.push(&rest[i + 1..end]);
            i = end;
        }
        i += 1;
    }
    out
}

/// Whether sed's `args` hold -i, alone or in a cluster (-Ei, -ni, -i.bak),
/// or --in-place; -e, -f and -l take what follows, which is no flag.
fn sed_in_place(args: &[&str]) -> bool {
    let mut skip = false;
    for a in args {
        if std::mem::take(&mut skip) {
            continue;
        }
        if *a == "--in-place" || a.starts_with("--in-place=") {
            return true;
        }
        let Some(flags) = a.strip_prefix('-').filter(|f| !f.starts_with('-')) else {
            continue;
        };
        for (i, c) in flags.char_indices() {
            match c {
                'i' => return true,
                'e' | 'f' | 'l' => {
                    skip = i + 1 == flags.len();
                    break;
                }
                _ => {}
            }
        }
    }
    false
}

/// Whether perl's or ruby's switches, before its script, hold -i (-pi,
/// -i -pe, -0pi, -i.bak); -e, -M, -I, -r and the like take the rest of
/// their word, or the next one, so -Mstrict's i is none.
fn switch_in_place(args: &[&str]) -> bool {
    let mut skip = false;
    for a in args {
        if std::mem::take(&mut skip) {
            continue;
        }
        let Some(flags) = a.strip_prefix('-').filter(|f| !f.is_empty() && !f.starts_with('-')) else {
            // the script, or --: the switches end
            return false;
        };
        let mut chars = flags.char_indices().peekable();
        while let Some((i, c)) = chars.next() {
            match c {
                'i' => return true,
                // -0777, -l0: a number of its own
                '0' | 'l' => while chars.next_if(|(_, d)| d.is_ascii_digit()).is_some() {},
                'e' | 'E' | 'M' | 'm' | 'I' | 'r' | 'C' | 'x' | 'd' | 'D' => {
                    skip = i + 1 == flags.len() && matches!(c, 'e' | 'E' | 'M' | 'm' | 'I' | 'r');
                    break;
                }
                _ => {}
            }
        }
    }
    false
}

/// Whether git's `args` pop the stash, past git's own options (-C dir), or
/// apply or drop it naming no entry, which is its top: someone else's, it
/// may be.
fn stash_popped(args: &[&str]) -> bool {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match *a {
            "-C" | "-c" => {
                it.next();
            }
            a if a.starts_with('-') => {}
            "stash" => {
                let mut sub = it.filter(|a| !a.starts_with('-'));
                return match sub.next() {
                    Some(&"pop") => true,
                    Some(&"apply" | &"drop") => sub.next().is_none(),
                    _ => false,
                };
            }
            _ => return false,
        }
    }
    false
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
/// What `bash -c` or `eval` runs is read too, and a `cp` or `mv` into
/// collab's data, past the member's own tree, is refused as an Edit there
/// is (`closed`).
fn redirected(data: &Path, name: Option<&str>, cwd: &Path, command: &str) -> Option<String> {
    let own = name.map(|n| data.join("worktrees").join(n));
    writes(data, own.as_deref(), cwd, Some(cwd.to_path_buf()), command, 0)
}

/// `redirected` for `command` run from `here`: none after a cd to where
/// this cannot tell ($dir, ~, -).
fn writes(data: &Path, own: Option<&Path>, cwd: &Path, mut here: Option<PathBuf>, command: &str, depth: u32) -> Option<String> {
    // where `t` from `here` is, when it is a file this can tell
    let at = |here: &Option<PathBuf>, t: &str| {
        if t.starts_with(['$', '~']) || t.starts_with("/dev/") {
            return None;
        }
        match here {
            Some(h) => Some(resolve(h, t)),
            // from where this cannot tell: only a whole path is known
            None if t.starts_with('/') => Some(PathBuf::from(t)),
            None => None,
        }
    };
    let ours = |at: &Path| at.starts_with(cwd) || at.starts_with(data) || own.is_some_and(|o| at.starts_with(o));
    let refused = |t: &str| {
        format!(
            "this writes {t} with a shell redirect or tee. Change files with your Edit or Write tool: each change then stays one \
             exact, reviewable edit. Writing to /dev/null or outside your worktree (/tmp) is fine"
        )
    };
    let words = shell_words(command);
    for cmd in words.split(|w| matches!(w, Word::Op(op) if starts(op))) {
        for (i, w) in cmd.iter().enumerate() {
            if let (Word::Op(op), Some(Word::Text(t, _))) = (w, cmd.get(i + 1))
                && matches!(op.as_str(), ">" | ">>" | ">|" | "&>" | "&>>")
                && at(&here, t).is_some_and(|a| ours(&a))
            {
                return Some(refused(t));
            }
        }
        let args = texts(cmd);
        let Some((first, rest)) = args.get(command_at(&args)..).and_then(|a| a.split_first()) else {
            continue;
        };
        let name = program(first);
        match name {
            // a cd with no directory goes home
            "cd" => here = rest.first().and_then(|t| here.as_ref().filter(|_| !t.starts_with(['$', '~', '-'])).map(|h| resolve(h, t))),
            "tee" => {
                if let Some(t) = rest.iter().filter(|t| !t.starts_with('-')).find(|t| at(&here, t).is_some_and(|a| ours(&a))) {
                    return Some(refused(t));
                }
            }
            "cp" | "mv" => {
                if let Some(t) = copied_to(rest)
                    && let Some(a) = at(&here, t)
                    && a.starts_with(data)
                    && !own.is_some_and(|o| a.starts_with(o))
                {
                    return Some(format!(
                        "this {name} writes {}, which is collab's, not yours to change: post what should change in it, or ask the person",
                        a.display()
                    ));
                }
            }
            "bash" | "sh" | "zsh" | "dash" | "eval" if depth < 3 => {
                if let Some(why) = inner(name, rest).and_then(|c| writes(data, own, cwd, here.clone(), &c, depth + 1)) {
                    return Some(why);
                }
            }
            _ => {}
        }
    }
    None
}

/// Where a cp's or mv's words `rest` write: its -t directory, else its
/// last path.
fn copied_to<'a>(rest: &[&'a str]) -> Option<&'a str> {
    let mut it = rest.iter();
    let mut last = None;
    while let Some(a) = it.next() {
        if *a == "-t" {
            return it.next().copied();
        }
        if let Some(d) = a.strip_prefix("--target-directory=") {
            return Some(d);
        }
        if !a.starts_with('-') {
            last = Some(*a);
        }
    }
    last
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
                while let Some(q) = chars.next() {
                    if q == c {
                        break;
                    }
                    // in double quotes a backslash keeps " \ $ ` as they are
                    if c == '"' && q == '\\' && chars.peek().is_some_and(|n| matches!(n, '"' | '\\' | '$' | '`')) {
                        word.extend(chars.next());
                        continue;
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
/// is broken, a file of collab's is edited by member `name`, or `name`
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
        .or_else(|| runs(e["tool_input"]["command"].as_str().filter(|_| tool == "Bash")?, 0))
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
        // an older group's rules file, with the substrings it had
        let old = "Bash | sed -i | not sed\nBash | git stash pop | Never pop";
        assert_eq!(broken(old, "Bash", &bash("sed -i 's/a/b/' src/x.rs")).as_deref(), Some("not sed"));
        // reading with sed is no change
        assert_eq!(broken(old, "Bash", &bash("sed -n 1,20p src/x.rs")), None);
        // what a quote, a heredoc says is no call of sed: a commit message, a
        // PR body, a grep's pattern; a call around it still is
        for c in [
            "git commit -qm \"hook: no sed -i on files\"",
            "git add -A && git commit -m 'sed -i is refused'",
            "gh pr create --title x --body-file - <<EOF\nwhy: sed -i was used\nEOF",
            "grep -rn \"sed -i\" src",
            "echo \"use sed -i here\"",
        ] {
            assert_eq!(broken(old, "Bash", &bash(c)), None, "{c}");
        }
        for c in ["sed  -i x f", "bash -c 'sed -i x f'", "git commit -qm x && sed -i x f", "git stash pop", "cd a; git stash pop"] {
            assert!(broken(old, "Bash", &bash(c)).is_some(), "{c}");
        }
        // only the rule's tool: an edit whose text says "sed -i" goes on
        assert_eq!(broken(old, "Edit", &json!({ "new_string": "sed -i" })), None);
        // a new group's file is only how to write one
        assert_eq!(broken(DEFAULT, "Bash", &bash("sed -i x f")), None);
        // an empty text refuses every call of its tool; comments are no rules
        let rules = "# Bash | ls | no\nmcp__collab__wait |  | End your turn instead.";
        assert_eq!(broken(rules, "mcp__collab__wait", &json!({})).as_deref(), Some("End your turn instead."));
        assert_eq!(broken(rules, "Bash", &bash("ls")), None);
    }

    #[test]
    fn a_file_changed_in_place_or_the_stash_popped_is_refused_however_it_is_written() {
        for c in [
            "sed -i 's/a/b/' f",
            "sed -E -i 's/a/b/' f",
            "sed -Ei 's/a/b/' f",
            "sed -ni '1p' f",
            "sed  -i x f",
            "sed -e 's/a/b/' -i f",
            "sed 's/a/b/' -i f",
            "sed -i.bak x f",
            "sed --in-place=.bak x f",
            "gsed -i x f",
            "/usr/bin/sed -i x f",
            "perl -pi -e 's/a/b/' f",
            "perl -i -pe 's/a/b/' f",
            "perl -0pi -e 's/a/b/' f",
            "perl -p -i -e x f",
            "ruby -pi -e x f",
            "awk -i inplace '{print}' f",
            "sudo sed -i x f",
            "command sed -i x f",
            "env LC_ALL=C sed -i x f",
            "LC_ALL=C sed -i x f",
            "find . -name '*.rs' | xargs sed -i x",
            "bash -c 'sed -i x f'",
            "sh -c \"perl -pi -e x f\"",
            "eval \"sed -i x f\"",
            "cargo fmt && sed -i x f",
            "git stash pop",
            "git -C . stash pop",
            "git -c core.x=y stash pop -q",
            "cd a; git stash pop",
            "{ sed -i x f; }",
            "! sed -i x f",
            "find . | xargs -I {} sed -i x {}",
            "xargs -n 1 sed -i x",
            "timeout 10 sed -i x f",
            "nice -n 5 perl -pi -e x f",
            // what find runs, and the stash's top applied or dropped
            "find . -name '*.rs' -exec sed -i x {} \\;",
            "find src -type f -execdir perl -pi -e x {} +",
            "git stash apply && git stash drop",
            "git stash apply --index",
            "git stash drop -q",
        ] {
            assert!(runs(c, 0).is_some(), "{c}");
        }
        assert!(runs("sed -Ei x f", 0).is_some_and(|m| m.contains("not sed in place")));
        assert!(runs("git -C . stash pop", 0).is_some_and(|m| m.starts_with("Never pop")));
        for c in [
            "sed -n 1,20p f",
            "sed -e 's/i/x/' f",
            "sed -f script.sed f",
            "sed -n '/-i/p' f",
            "grep -rn \"sed -i\" src",
            "echo \"use sed -i here\"",
            "git commit -m 'no sed -i'",
            "perl -ne 'print if /i/' f",
            "perl -Mstrict -e 'print 1'",
            "perl -I lib script.pl -i",
            "ruby -e 'puts 1'",
            "awk '{print}' f",
            "git stash push -m wip",
            "git stash apply abc123",
            "git log --oneline -i",
            "rg -i sed src",
            "grep -n \"fn a\\|\\\"sed -i\\\" x\" src",
            "find . -name '*.rs' -exec grep -n sed {} +",
            "find . -exec sed -n 1p {} \\; -print",
            "git stash drop stash@{1}",
            "git stash list",
        ] {
            assert_eq!(runs(c, 0), None, "{c}");
        }
        // an escaped quote does not end a double-quoted word, so what
        // follows it in the quotes is no redirect
        let dir = tempfile::tempdir().unwrap();
        let quoted = "grep -n \"fn a\\|\\\"review\\\" =>\" src/*.rs src/tui/*.rs | head";
        assert_eq!(redirected(dir.path(), Some("bob"), dir.path(), quoted), None);
        // through the hook, with no rules file
        let event = json!({ "tool_name": "Bash", "tool_input": { "command": "sed -Ei x f" } }).to_string();
        assert!(hook(dir.path(), Some("bob"), &event).is_some_and(|o| o.contains("deny") && o.contains("not sed in place")));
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
        let event = json!({ "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": { "command": "cargo publish" } }).to_string();
        // no rules file: the call goes on
        assert_eq!(hook(dir.path(), None, &event), None);
        std::fs::write(dir.path().join(FILE), "Bash | cargo publish | Never publish: the person releases.").unwrap();
        let out: serde_json::Value = serde_json::from_str(&hook(dir.path(), None, &event).unwrap()).unwrap();
        assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "deny");
        assert!(out["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().starts_with("collab's rule: Never publish"));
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
            // a shell's or eval's command, and tee past sudo or command
            "bash -c 'echo x > src/a.rs'",
            "eval \"cat a >> b\"",
            "sh -c \"cd src && tee a.rs\"",
            "sudo tee src/a.rs",
            "command tee -a f",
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
            "bash -c 'cargo build > /tmp/log 2>&1'",
            "sudo tee /tmp/x",
            "bash -c 'cd /tmp && echo x > out'",
        ] {
            assert_eq!(said(c), None, "{c}");
        }
        // a cp or mv into collab's files or another member's tree, however
        // it names the target; into its own tree or out of the data it goes on
        for c in ["cp /tmp/r ../../rules", "mv x ../alice/src/a.rs", "cp -t ../../ x", "cp --target-directory=../alice a", "sudo cp a /h/.collab/p/1/check"] {
            assert!(said(c).is_some_and(|m| m.contains("is collab's")), "{c}");
        }
        for c in ["cp /tmp/a src/a.rs", "mv a b", "cp a /tmp/b", "cp ../../check /tmp/c", "git mv a b"] {
            assert_eq!(said(c), None, "{c}");
        }
        // through the hook, as Claude Code gives it
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("worktrees/bob");
        let event = json!({ "tool_name": "Bash", "cwd": cwd, "tool_input": { "command": "echo x >> src/a.rs" } }).to_string();
        assert!(hook(dir.path(), Some("bob"), &event).is_some_and(|o| o.contains("deny") && o.contains("src/a.rs")));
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
