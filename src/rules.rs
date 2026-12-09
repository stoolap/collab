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

/// Whether a shell `command` only reads: each of its commands one `reads`
/// lets into another's tree (cat, grep, git log, cargo test …), no output
/// into a file but /dev/null. What an OpenAI member may run while it plans;
/// any doubt (a substitution, a program not known here) is no.
pub fn reads_only(command: &str) -> bool {
    // sed -i and the like `reads` leaves to `runs`
    if ["`", "$(", "<(", ">("].iter().any(|s| command.contains(s)) || runs(command, 0).is_some() {
        return false;
    }
    let words = shell_words(command);
    words.split(|w| matches!(w, Word::Op(op) if starts(op))).all(|cmd| {
        let to_file = cmd.iter().enumerate().any(|(i, w)| {
            matches!(w, Word::Op(op) if matches!(op.as_str(), ">" | ">>" | ">|" | "&>" | "&>>"))
                && !matches!(cmd.get(i + 1), Some(Word::Text(t, _)) if t == "/dev/null")
        });
        let args = texts(cmd);
        let start = command_at(&args);
        // only assignments run nothing
        !to_file && args.get(start).is_none_or(|first| program(first) == "cd" || reads(program(first), &args[start + 1..]))
    })
}

/// Why a Bash `command` is refused for what it runs: a file changed in
/// place (sed -i, perl -i, ruby -i, awk -i inplace), a change no Edit shows,
/// or the shared stash popped. Read a word at a time, so `sed -Ei`,
/// `sudo sed -i`, `bash -c 'sed -i …'` and `find -exec sed -i` are found,
/// and `grep "sed -i"` is no call of sed.
fn runs(command: &str, depth: u32) -> Option<String> {
    let words = shell_words(command);
    // a program named by a variable set before (s=sed; $s -i) is that one
    let mut vars: Vec<(&str, &str)> = Vec::new();
    words.split(|w| matches!(w, Word::Op(op) if starts(op))).find_map(|cmd| {
        let mut args = texts(cmd);
        let at = command_at(&args);
        if at == args.len() {
            vars.extend(args.iter().filter_map(|a| a.split_once('=')));
            return None;
        }
        if let Some(name) = args[at].strip_prefix('$').map(|v| v.trim_matches(['{', '}']))
            && let Some(&(_, value)) = vars.iter().rev().find(|(n, _)| *n == name)
        {
            args[at] = value;
        }
        ran(&args, depth)
    })
}

/// Why an OpenAI member's `command` is refused for what it leaves open: one
/// of its commands is a shell or an interpreter with no script and no
/// input of its own (`sh`, `bash -i`, `python3`), or one kept open after
/// its script (`python3 -i x.py`), there to be typed into, with nothing to
/// type into it (task 802's live run). One fed by a pipe, a heredoc or a
/// file (`python3 - <<EOF`) ends by itself. Only these programs are known:
/// it says why to the member, and what holds the rest (`cat | sh`, a
/// screen editor, another REPL) is its shell, which gives no command a
/// terminal.
fn waits(command: &str) -> Option<String> {
    let words = shell_words(command);
    let mut from = 0;
    (0..=words.len()).find_map(|i| {
        if matches!(words.get(i), Some(Word::Text(..))) || matches!(words.get(i), Some(Word::Op(op)) if !starts(op)) {
            return None;
        }
        let (cmd, piped) = (&words[from..i], matches!(from.checked_sub(1).map(|p| &words[p]), Some(Word::Op(op)) if op == "|"));
        from = i + 1;
        // a heredoc leaves no word behind: any in the command counts
        let fed = piped || command.contains("<<") || cmd.iter().any(|w| matches!(w, Word::Op(op) if op.starts_with('<')));
        // a redirect's target (sh 2> err) is no script of its
        let args: Vec<&str> = cmd
            .iter()
            .enumerate()
            .filter_map(|(k, w)| match w {
                Word::Text(t, _) if !matches!(k.checked_sub(1).map(|p| &cmd[p]), Some(Word::Op(_))) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        let (first, rest) = args.get(command_at(&args)..)?.split_first()?;
        let name = program(first);
        let shell = matches!(name, "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish");
        if let Some(run) = inner(name, rest).filter(|_| shell) {
            return waits(&run);
        }
        let typed = shell || matches!(name, "python" | "python3" | "node" | "perl" | "ruby" | "ed" | "ex");
        let flags = rest.iter().take_while(|a| a.starts_with('-')).count();
        // -i keeps it open after its script: a shell's anywhere, python's
        // and node's before the script (-Wignore and -X's value are no -i)
        let kept = match name {
            _ if shell => rest.contains(&"-i"),
            "python" | "python3" | "node" => {
                rest[..flags].iter().any(|a| !a.starts_with("--") && !a.starts_with("-W") && !a.starts_with("-X") && a.contains('i'))
            }
            // a line editor reads its commands of its input, file or not
            "ed" | "ex" => true,
            _ => false,
        };
        // python's -VV is its version with the build: no other program's flag
        let python = matches!(name, "python" | "python3");
        let bare = flags == rest.len() && !rest.iter().any(|a| matches!(*a, "--version" | "--help" | "-V" | "-v") || (python && *a == "-VV"));
        (typed && !fed && (bare || kept)).then(|| {
            format!("Do not leave {name} open to type into: no rule sees what is typed into a running command. Run each command as a call of its own.")
        })
    })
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
        // a scratch file in /tmp is no change to review (Fable #7099 §3)
        "sed" | "gsed" => sed_in_place(rest) && !scratch(rest, "ef", "ef"),
        "perl" | "ruby" => switch_in_place(rest) && !scratch(rest, "eEMmIr", "eE"),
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
        // past the review: main is what collab merges, and only main itself
        // goes to origin, with the person's OK (Fable via semih #6834 §3)
        "git" if pushes_main(rest) => {
            return Some("Never push another branch onto main, nor force main: main moves only by collab's merge of an approved branch.".into());
        }
        "gh" if rest.windows(2).any(|w| w == ["pr", "merge"]) && rest.contains(&"--admin") => {
            return Some("Never merge past a pull request's checks and review with --admin: ask the person.".into());
        }
        _ => false,
    };
    in_place.then(|| {
        format!("Change files with your Edit or Write tool (apply_patch on Codex), not {name} in place: each change then stays one exact, reviewable edit.")
    })
}

/// Where in a command's words `args` its program is: past what only runs
/// it, a group's { or !, VAR=x, sudo, env, and their flags and their
/// flags' numbers or {} (timeout 10, nice -n 5, xargs -I {}).
fn command_at(args: &[&str]) -> usize {
    let mut at = 0;
    let mut prefixed = false;
    while let Some(w) = args.get(at) {
        let prefix = matches!(program(w), "sudo" | "command" | "env" | "nice" | "nohup" | "time" | "timeout" | "exec" | "xargs" | "busybox" | "taskset");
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

/// Whether every file a sed's or perl's `args` change is in /tmp: the
/// words past its script, the first word that is no flag unless a flag in
/// `script` gave it (-e). A flag of `takes` at a cluster's end takes the
/// next word.
fn scratch(args: &[&str], takes: &str, script: &str) -> bool {
    let (mut given, mut skip, mut files) = (false, false, Vec::new());
    for a in args {
        if std::mem::take(&mut skip) {
            continue;
        }
        match a.strip_prefix('-').filter(|f| !f.is_empty()) {
            Some(flags) if !flags.starts_with('-') => {
                if let Some((i, c)) = flags.char_indices().find(|&(_, c)| takes.contains(c)) {
                    given |= script.contains(c);
                    skip = i + c.len_utf8() == flags.len();
                }
            }
            Some(_) => {}
            None if !given => given = true,
            None => files.push(*a),
        }
    }
    !files.is_empty() && files.iter().all(|f| f.starts_with("/tmp/") && !f.contains("/../"))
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

/// Whether git's `args` push onto main (or master) what is not main
/// (collab/bob:main, :main) or push main by force (--force, -f, +main).
fn pushes_main(args: &[&str]) -> bool {
    let mut it = args.iter().copied();
    loop {
        match it.next() {
            Some("-C" | "-c") => {
                it.next();
            }
            Some(a) if a.starts_with('-') => {}
            Some("push") => break,
            _ => return false,
        }
    }
    let rest: Vec<&str> = it.collect();
    let force = rest.iter().any(|a| a.starts_with("--force") || (a.starts_with('-') && !a.starts_with("--") && a.contains('f')));
    let base = |r: &str| matches!(r.strip_prefix("refs/heads/").unwrap_or(r), "main" | "master");
    // the remote first, then the refspecs
    rest.iter().filter(|a| !a.starts_with('-')).skip(1).any(|r| {
        let plus = r.starts_with('+');
        let r = r.trim_start_matches('+');
        let (src, dst) = r.split_once(':').unwrap_or((r, r));
        base(dst) && (plus || force || src.strip_prefix("refs/heads/").unwrap_or(src) != dst.strip_prefix("refs/heads/").unwrap_or(dst))
    })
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
/// Codex's `apply_patch` edits every file its patch names.
fn closed(data: &Path, name: Option<&str>, cwd: &Path, tool: &str, input: &serde_json::Value) -> Option<String> {
    let paths = match tool {
        "Edit" | "Write" | "MultiEdit" => vec![input["file_path"].as_str()?],
        "NotebookEdit" => vec![input["notebook_path"].as_str()?],
        "apply_patch" => patched(input["command"].as_str()?),
        "move_lines" | "mcp__collab__move_lines" => vec![input["source"].as_str()?, input["target"].as_str()?],
        _ => return None,
    };
    let own = own_tree(data, name, cwd);
    let at = paths.into_iter().map(|p| cwd.join(p)).find(|at| shut(data, own.as_deref(), at))?;
    Some(format!("{} is collab's, not yours to change: post what should change in it, or ask the person", lexical(&at).display()))
}

/// The files a Codex patch adds, updates, deletes or moves one to.
fn patched(patch: &str) -> Vec<&str> {
    let heads = ["*** Add File: ", "*** Update File: ", "*** Delete File: ", "*** Move to: "];
    let mut hunk = false;
    patch
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim_start();
            if trimmed.starts_with("@@") {
                hunk = true;
            }
            // Inside a hunk a single leading space marks a context line.
            if hunk && line.starts_with(' ') && !line.starts_with("  ") {
                return None;
            }
            let path = heads.iter().find_map(|h| trimmed.strip_prefix(h))?;
            hunk = false;
            Some(path.trim())
        })
        .collect()
}

/// Member `name`'s worktree in collab's data `data`; with no name, a hook
/// of an older collab, the tree `cwd` is in.
fn own_tree(data: &Path, name: Option<&str>, cwd: &Path) -> Option<PathBuf> {
    let trees = data.join("worktrees");
    match name {
        Some(n) => Some(trees.join(n)),
        None => cwd.strip_prefix(&trees).ok().and_then(|r| r.components().next()).map(|c| trees.join(c)),
    }
}

/// Whether `at` is `base` or under it; on Windows in any letter case, as
/// NTFS takes a path (/c/users/u is C:\Users\u).
fn under(at: &Path, base: &Path) -> bool {
    if cfg!(windows) {
        let low = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
        low(at).starts_with(low(base))
    } else {
        at.starts_with(base)
    }
}

/// Whether path `at`, as given (../ and all), is collab's or another
/// member's: in the data `data`, past the member's own tree `own`; as
/// written, or as the file system has it, so a symlink in its own tree to
/// past it (`ln -s ../.. up`) does not open the rest (Fable #7819). Each
/// starts from `at` as given: after a symlink, its ../ is the file
/// system's (alice #7909). A path whose links this cannot follow (a loop)
/// is shut when it is in the data as written.
fn shut(data: &Path, own: Option<&Path>, at: &Path) -> bool {
    let shut_in = |at: &Path, data: &Path, own: Option<&Path>| under(at, data) && !own.is_some_and(|o| under(at, o));
    let written = lexical(at);
    if shut_in(&written, data, own) {
        return true;
    }
    match real(at, 0) {
        Some(r) => shut_in(&r, &real(data, 0).unwrap_or_else(|| data.to_path_buf()), own.and_then(|o| real(o, 0)).as_deref()),
        None => under(&written, data),
    }
}

/// `at` as the file system has it: its deepest part that is there with
/// its symlinks followed, the rest as written (the file need not exist);
/// a symlink whose target is not there yet (a write makes it) is followed
/// too. None past 40 links, as a loop is.
fn real(at: &Path, links: u32) -> Option<PathBuf> {
    let parts: Vec<Component> = at.components().collect();
    for n in (1..=parts.len()).rev() {
        let base: PathBuf = parts[..n].iter().collect();
        let rest: PathBuf = parts[n..].iter().collect();
        if let Ok(r) = std::fs::canonicalize(&base) {
            // a ../ past a part not there may climb back to a link
            return if parts[n..].contains(&Component::ParentDir) { real(&lexical(&r.join(rest)), links) } else { Some(r.join(rest)) };
        }
        if let Ok(to) = std::fs::read_link(&base) {
            if links >= 40 {
                return None;
            }
            return real(&base.parent().unwrap_or(&base).join(to).join(rest), links + 1);
        }
    }
    Some(at.to_path_buf())
}

/// `path` from `cwd` as written, ../ and all: the file need not exist yet.
fn resolve(cwd: &Path, path: &str) -> PathBuf {
    lexical(&cwd.join(path))
}

/// `path` with its ../ and ./ taken as written.
fn lexical(path: &Path) -> PathBuf {
    let mut at = PathBuf::new();
    for c in path.components() {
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
/// `&>`) or `tee`, a change no Edit shows, as `sed -i` is. A leading `~`,
/// `$HOME` (`home`) or a variable set earlier in the command is put in
/// first. Writing to /dev/null, outside the tree (/tmp) or to another
/// variable's path goes on;
/// so does fd plumbing (`2>&1`) and what a heredoc's body, a quote or a
/// comment holds. A `cd` in the command moves where a relative path is.
/// What `bash -c` or `eval` runs is read too, and a `cp` or `mv` into
/// collab's data, past the member's own tree, is refused as an Edit there
/// is (`closed`).
fn redirected(data: &Path, name: Option<&str>, cwd: &Path, home: Option<&Path>, command: &str) -> Option<String> {
    let own = own_tree(data, name, cwd);
    writes(data, own.as_deref(), cwd, home, Some(cwd.to_path_buf()), command, 0)
}

/// Word `t` with a leading `~`, `$HOME`, `${HOME}` or `$NAME` set earlier
/// in the command (`vars`) put in, as the shell would; none when it starts
/// with a variable this cannot tell (Fable via semih #6921 §1). On Windows
/// `$USERPROFILE` is the home too, and Git Bash's /c/ is C:/.
fn expand(t: &str, vars: &[(String, String)], home: Option<&Path>) -> Option<String> {
    let home = || home.map(|h| h.to_string_lossy().into_owned());
    let t = if t == "~" || t.starts_with("~/") {
        format!("{}{}", home()?, &t[1..])
    } else if let Some(v) = t.strip_prefix('$') {
        let (var, rest) = match v.strip_prefix('{') {
            Some(b) => b.split_once('}')?,
            None => v.split_at(v.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(v.len())),
        };
        let homes = |var: &str| var == "HOME" || cfg!(windows) && var == "USERPROFILE";
        let value = vars.iter().rev().find(|(n, _)| n == var).map(|(_, v)| v.clone()).or_else(|| if homes(var) { home() } else { None })?;
        value + rest
    } else {
        t.to_owned()
    };
    Some(drive(t))
}

/// On Windows, a Git Bash path's drive (/c/Users) as Windows names it
/// (C:/Users); else `t` as it is.
fn drive(t: String) -> String {
    match t.as_bytes() {
        [b'/', d, rest @ ..] if cfg!(windows) && d.is_ascii_alphabetic() && rest.first().is_none_or(|&b| b == b'/') => {
            format!("{}:/{}", d.to_ascii_uppercase() as char, t.get(3..).unwrap_or(""))
        }
        _ => t,
    }
}

/// `redirected` for `command` run from `here`: none after a cd to where
/// this cannot tell ($dir, ~, -).
#[allow(clippy::too_many_arguments)]
fn writes(data: &Path, own: Option<&Path>, cwd: &Path, home: Option<&Path>, mut here: Option<PathBuf>, command: &str, depth: u32) -> Option<String> {
    // the variables the command set so far (A=../../rules; rm $A)
    let mut vars: Vec<(String, String)> = Vec::new();
    // where `t` from `here` is, when it is a file this can tell
    let at = |here: &Option<PathBuf>, t: &str, vars: &[(String, String)]| {
        let t = expand(t, vars, home)?;
        if t.starts_with("/dev/") || t.starts_with(['~', '$']) {
            return None;
        }
        // a glob reaches what is under the part before it (~/.collab/*/*/rules)
        let t = match t.find(['*', '?', '[']) {
            Some(g) => t[..t[..g].rfind('/').map_or(0, |s| s + 1)].to_owned(),
            None => t,
        };
        match here {
            // as given, ../ and all: `shut` reads it past a symlink
            Some(h) => Some(h.join(&t)),
            // from where this cannot tell: only a whole path is known
            None if Path::new(&t).is_absolute() => Some(PathBuf::from(t)),
            None => None,
        }
    };
    let ours = |at: &Path| {
        let at = lexical(at);
        under(&at, cwd) || under(&at, data) || own.is_some_and(|o| under(&at, o))
    };
    // collab's or another member's: in the data, past its own tree
    let shut = |at: &Path| shut(data, own, at);
    let refused = |t: &str| {
        format!(
            "this writes {t} with a shell redirect or tee. Change files with your Edit or Write tool (apply_patch on Codex): each change then stays one \
             exact, reviewable edit. Writing to /dev/null or outside your worktree (/tmp) is fine"
        )
    };
    let words = shell_words(command);
    for cmd in words.split(|w| matches!(w, Word::Op(op) if starts(op))) {
        for (i, w) in cmd.iter().enumerate() {
            if let (Word::Op(op), Some(Word::Text(t, _))) = (w, cmd.get(i + 1))
                && matches!(op.as_str(), ">" | ">>" | ">|" | "&>" | "&>>")
                && at(&here, t, &vars).is_some_and(|a| ours(&a))
            {
                return Some(refused(t));
            }
        }
        let args = texts(cmd);
        let start = command_at(&args);
        // only assignments: what a later $NAME is
        if start == args.len() {
            for (n, v) in args.iter().filter_map(|a| a.split_once('=')) {
                // D=~/.collab/p: what ~ or $HOME is, as the shell puts it in
                let v = expand(v, &vars, home).unwrap_or_else(|| v.to_owned());
                vars.push((n.to_owned(), v));
            }
            continue;
        }
        let (prefix, first, rest) = (&args[..start], args[start], &args[start + 1..]);
        let name = program(first);
        match name {
            // a cd with no directory goes home; cd - goes where this cannot tell
            "cd" => here = rest.first().map_or(home.map(Path::to_path_buf), |t| if t.starts_with('-') { None } else { at(&here, t, &vars) }),
            "tee" => {
                if let Some(t) = rest.iter().filter(|t| !t.starts_with('-')).find(|t| at(&here, t, &vars).is_some_and(|a| ours(&a))) {
                    return Some(refused(t));
                }
            }
            // PowerShell's own writers (Set-Content, Out-File), as tee is
            _ if ps_writer(name) => {
                if let Some(t) = ps_written(rest).filter(|t| at(&here, t, &vars).is_some_and(|a| ours(&a))) {
                    return Some(refused(t));
                }
            }
            // a copy reads its sources: only where it writes counts
            "cp" => {
                if let Some(t) = copied_to(rest)
                    && let Some(a) = at(&here, t, &vars)
                    && shut(&a)
                {
                    return Some(format!(
                        "this cp writes {}, which is collab's, not yours to change: post what should change in it, or ask the person",
                        lexical(&a).display()
                    ));
                }
            }
            "bash" | "sh" | "zsh" | "dash" | "eval" if depth < 3 && inner(name, rest).is_some() => {
                if let Some(why) = inner(name, rest).and_then(|c| writes(data, own, cwd, home, here.clone(), &c, depth + 1)) {
                    return Some(why);
                }
            }
            // another member's branch made, moved or deleted from here
            "git" if !git_reads(rest) && others_branch(own, rest).is_some() => {
                return Some(format!(
                    "this git changes {}, main or another member's branch: not yours to change. Post what should change in it, or ask the \
                     person",
                    others_branch(own, rest).unwrap_or_default()
                ));
            }
            // anything else that reaches collab's data or another's tree,
            // by a path (its own, an assignment before it: GIT_DIR=) or by
            // a cd there, runs only if it reads (Fable via semih #6834 §3):
            // rm, ln, dd of=, git -C ../alice reset; so does one that names
            // what holds the data (rm -rf ~/.collab, ~) (Fable via semih #7099 §3)
            _ if !reads(name, rest) && !built(first) => {
                let hit = here.clone().filter(|h| shut(h)).or_else(|| {
                    let sed = if name == "sed" { sed_written(rest) } else { Vec::new() };
                    prefix
                        .iter()
                        .chain(std::iter::once(&first))
                        .chain(rest.iter())
                        .copied()
                        .flat_map(paths)
                        .chain(sed)
                        .find_map(|t| at(&here, t, &vars).filter(|a| shut(a) || under(data, &lexical(a))))
                });
                if let Some(a) = hit {
                    return Some(format!(
                        "this {name} reaches {}, which is collab's, not yours to change: there only a read runs (cat, ls, grep, \
                         sed -n, head, diff, find, git log/show/diff/status, cargo build/test). Post what should change in it, or \
                         ask the person",
                        lexical(&a).display()
                    ));
                }
            }
            _ => {}
        }
    }
    None
}

/// The paths a word may name: itself, what follows its `=` (of=x,
/// --target-directory=x) and a short flag's joined value (-t../x, -C../x).
fn paths(word: &str) -> Vec<&str> {
    let mut out = vec![word];
    if let Some((_, v)) = word.split_once('=') {
        out.push(v);
    }
    if word.starts_with('-') && !word.starts_with("--") && word.len() > 2 && word.is_char_boundary(2) {
        out.push(&word[2..]);
    }
    out
}

/// The files sed's script in `rest` writes with its w and W commands (`w
/// file`, `s/a/b/w file`), each to its line's end.
fn sed_written<'a>(rest: &[&'a str]) -> Vec<&'a str> {
    let mut out = Vec::new();
    for a in rest {
        for (i, _) in a.match_indices(['w', 'W']) {
            let command = a[..i].chars().next_back().is_none_or(|c| matches!(c, ';' | '/' | '}' | '{' | '$' | ' ' | '\n') || c.is_ascii_digit());
            if command && let Some(file) = a[i + 1..].strip_prefix(' ') {
                out.push(file.split('\n').next().unwrap_or(file).trim());
            }
        }
    }
    out
}

/// Whether program `name` with words `rest` only reads: what may run in
/// collab's data or another member's tree. A build writes only its target
/// (collab asks to build and measure in main); sed -i is refused anyway.
fn reads(name: &str, rest: &[&str]) -> bool {
    let sub = || rest.iter().copied().find(|a| !a.starts_with(['-', '+']));
    match name {
        "cat" | "ls" | "grep" | "rg" | "egrep" | "fgrep" | "head" | "tail" | "wc" | "diff" | "cmp" | "file" | "stat" | "du" | "tree" | "realpath"
        | "readlink" | "basename" | "dirname" | "pwd" | "echo" | "printf" | "test" | "[" | "true" | "cut" | "jq" | "less" | "nl" | "sha256sum" | "md5sum"
        | "xxd" | "od" | "strings" | "tac" | "column" | "bat" | "batcat" | "tr" => true,
        // fd lists, unless it runs a command on what it found
        // (-x or -X, alone or in a cluster such as -Hx)
        "fd" | "fdfind" => !rest.iter().any(|a| a.starts_with("--exec") || (!a.starts_with("--") && a.starts_with('-') && a.contains(['x', 'X']))),
        "sed" => sed_written(rest).is_empty(),
        // sort -o FILE writes it; so does uniq's second file
        "sort" => !rest.iter().any(|a| a.starts_with("-o") || a.starts_with("--output")),
        "uniq" => rest.iter().filter(|a| !a.starts_with('-')).count() <= 1,
        // a program that prints: none that writes (>), pipes or runs
        "awk" | "gawk" | "mawk" => !rest.iter().any(|a| a.starts_with("-f") || a.starts_with("-i") || a.contains(['>', '|']) || a.contains("system")),
        // a script of one's own in /tmp, reading what it is given
        "python" | "python3" => {
            rest.iter().find(|a| !a.starts_with('-')).is_some_and(|s| s.starts_with("/tmp/")) && !rest.contains(&"-c") && !rest.contains(&"-m")
        }
        "find" => !rest.iter().any(|a| a.starts_with("-exec") || a.starts_with("-ok") || a.starts_with("-fprint") || matches!(*a, "-delete" | "-fls")),
        "cargo" => {
            matches!(sub(), Some("build" | "b" | "check" | "c" | "test" | "t" | "clippy" | "run" | "r" | "bench" | "doc" | "tree" | "metadata"))
                || (sub() == Some("fmt") && rest.contains(&"--check"))
        }
        "git" => git_reads(rest),
        // PowerShell's own readers, in any letter case
        _ => ["get-content", "get-childitem", "get-item", "select-string", "test-path", "resolve-path", "select-object", "measure-object"]
            .iter()
            .any(|r| name.eq_ignore_ascii_case(r)),
    }
}

/// Whether git's `args`, past its own options (-C dir), only read.
fn git_reads(args: &[&str]) -> bool {
    let mut it = args.iter().copied();
    while let Some(a) = it.next() {
        match a {
            "-C" | "-c" => {
                it.next();
            }
            a if a.starts_with('-') => {}
            "log" | "show" | "diff" | "status" | "blame" | "rev-parse" | "rev-list" | "ls-files" | "ls-tree" | "cat-file" | "grep" | "shortlog"
            // diff --output=FILE and log --output write a file
            | "describe" | "merge-base" => return !it.any(|a| a.starts_with("--output")),
            // a listing: a bare name makes a branch, unless --list (or a
            // filter) makes it a pattern
            "branch" => {
                let rest: Vec<&str> = it.collect();
                let listed = rest.iter().any(|f| matches!(*f, "-l" | "--list" | "--contains" | "--no-contains" | "--merged" | "--no-merged" | "--points-at"));
                return !rest.iter().any(|f| {
                    matches!(*f, "-d" | "-D" | "-m" | "-M" | "-c" | "-C" | "-f" | "-u" | "--delete" | "--move" | "--copy" | "--force")
                        || f.starts_with("--set-upstream")
                        || (!listed && !f.starts_with('-'))
                });
            }
            "worktree" => return it.next() == Some("list"),
            "stash" => return matches!(it.next(), Some("list" | "show")),
            _ => return false,
        }
    }
    true
}

/// The other member's branch (collab/alice) git's `args` name, when they
/// make, move, delete or push one: `git branch -D collab/alice`,
/// `git checkout -B collab/alice`; a member's own tree `own` names its own.
/// Main (or master) made, moved or deleted counts too (`git branch -f main`,
/// `git update-ref refs/heads/main HEAD`); its push is `pushes_main`'s.
fn others_branch<'a>(own: Option<&Path>, args: &[&'a str]) -> Option<&'a str> {
    let mine = own.and_then(Path::file_name).and_then(|n| n.to_str());
    let sub = args.iter().position(|a| matches!(*a, "branch" | "update-ref" | "push" | "checkout" | "switch"))?;
    let rest = &args[sub + 1..];
    let name = |a: &str| -> String {
        let r = a.trim_start_matches(['+', ':']);
        let r = r.rsplit_once(':').map_or(r, |(_, dst)| dst);
        r.strip_prefix("refs/heads/").unwrap_or(r).to_owned()
    };
    let others = |a: &&str| name(a).strip_prefix("collab/").is_some_and(|n| Some(n) != mine);
    let main = |a: &&str| matches!(name(a).as_str(), "main" | "master");
    let words: Vec<&str> = rest.iter().copied().filter(|a| !a.starts_with('-')).collect();
    match args[sub] {
        // a checkout or switch moves a branch only when it makes one (-B, -c)
        "checkout" | "switch" => {
            let made = rest.iter().position(|a| matches!(*a, "-b" | "-B" | "-c" | "-C" | "--create" | "--force-create"))?;
            rest.get(made + 1).copied().filter(|a| others(a) || main(a))
        }
        "push" => rest.iter().copied().find(others),
        // the branch it makes, moves or deletes comes first (a rename's or
        // copy's second too); a start point named after it is only read
        _ => {
            let renamed = rest.iter().any(|a| matches!(*a, "-m" | "-M" | "-c" | "-C" | "--move" | "--copy"));
            let moved = &words[..words.len().min(if renamed { 2 } else { 1 })];
            rest.iter().copied().find(others).or_else(|| moved.iter().copied().find(main))
        }
    }
}

/// Whether a program is one a build made (target/release/collab): running
/// what was built in main is how it is tried.
fn built(program: &str) -> bool {
    Path::new(program).components().any(|c| c.as_os_str() == "target")
}

/// Where a cp's words `rest` write: its -t directory (-t dir, -tdir), else
/// its last path.
fn copied_to<'a>(rest: &[&'a str]) -> Option<&'a str> {
    let mut it = rest.iter();
    let mut last = None;
    while let Some(a) = it.next() {
        if *a == "-t" {
            return it.next().copied();
        }
        if let Some(d) = a.strip_prefix("--target-directory=").or_else(|| a.strip_prefix("-t")) {
            return Some(d);
        }
        if !a.starts_with('-') {
            last = Some(*a);
        }
    }
    last
}

/// The message of the group's rule a call breaks: by its input as the
/// member `written` it, or, for a PowerShell command, as it is `read`,
/// with the rules' own \ and $env: read the same way.
fn ruled(rules: &str, tool: &str, written: &serde_json::Value, read: &serde_json::Value) -> Option<String> {
    broken(rules, tool, written).or_else(|| broken(&powershell(rules), tool, read).filter(|_| !std::ptr::eq(written, read)))
}

/// A PowerShell `command` as the rules read a shell's: its \ is a path's /
/// (PowerShell escapes with a backtick, not \), and $env:NAME is $NAME.
fn powershell(command: &str) -> String {
    let mut out = String::with_capacity(command.len());
    let mut rest = command;
    while let Some(c) = rest.chars().next() {
        if c == '$' && rest.get(1..5).is_some_and(|e| e.eq_ignore_ascii_case("env:")) {
            out.push('$');
            rest = &rest[5..];
            continue;
        }
        out.push(if c == '\\' { '/' } else { c });
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// Whether `name` is a PowerShell command that writes the file it names,
/// as tee does; PowerShell takes a name in any letter case.
fn ps_writer(name: &str) -> bool {
    ["set-content", "add-content", "out-file", "tee-object"].iter().any(|w| name.eq_ignore_ascii_case(w))
}

/// The file a PowerShell writer's words `rest` name: what follows -Path,
/// -LiteralPath or -FilePath, else its first word that is no flag nor
/// follows one (-Value x).
fn ps_written<'a>(rest: &[&'a str]) -> Option<&'a str> {
    let flag = |a: &str| ["-path", "-literalpath", "-filepath"].iter().any(|f| a.eq_ignore_ascii_case(f));
    let after = rest.iter().position(|a| flag(a)).and_then(|i| rest.get(i + 1));
    let free = |i: &usize| !rest[*i].starts_with('-') && !i.checked_sub(1).is_some_and(|p| rest[p].starts_with('-'));
    after.copied().or_else(|| (0..rest.len()).find(free).map(|i| rest[i])).or_else(|| rest.iter().copied().find(|a| !a.starts_with('-')))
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
    shell_words_with_patches(command, |_| {})
}

fn shell_words_with_patches(command: &str, mut patch: impl FnMut(&str)) -> Vec<Word> {
    let mut out = Vec::new();
    let mut word = String::new();
    let (mut in_word, mut quoted) = (false, false);
    // heredoc delimiters whose bodies start at the next line end
    let mut heredocs = Vec::new();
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
                for (d, is_patch) in std::mem::take(&mut heredocs) {
                    let mut line = String::new();
                    let mut body = String::new();
                    for l in chars.by_ref() {
                        if l != '\n' {
                            line.push(l);
                        } else if line.trim() == d {
                            break;
                        } else {
                            if is_patch {
                                body.push_str(&line);
                                body.push('\n');
                            }
                            line.clear();
                        }
                    }
                    if is_patch {
                        patch(&body);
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
                        let segment = out.rsplit(|w| matches!(w, Word::Op(op) if starts(op))).next().unwrap_or_default();
                        let args = texts(segment);
                        heredocs.push((d, args.get(command_at(&args)).is_some_and(|p| program(p) == "apply_patch")));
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

/// Why Claude Code's PreToolUse event for a Move Lines call is refused
/// before any rule: it is not a main turn's call, or its mode is plan or
/// unknown (Claude Code 2.1.340 sends `permission_mode` and `tool_use_id`
/// with each event, and `agent_id` in a subagent's).
fn move_refusal(event: &serde_json::Value) -> Option<&'static str> {
    let present = |key: &str| event[key].as_str().is_some_and(|v| !v.is_empty());
    if event["hook_event_name"] != "PreToolUse" || !present("session_id") || !present("tool_use_id") {
        return Some("Move Lines requires a verified main turn.");
    }
    if !event["agent_id"].is_null() || !event["agent_type"].is_null() {
        return Some("Use Move Lines in the main turn, not in a subagent.");
    }
    match event["permission_mode"].as_str() {
        Some("default" | "acceptEdits" | "auto") => None,
        Some("plan") => Some("Move Lines cannot edit files in plan mode."),
        _ => Some("Move Lines cannot verify the edit permission mode."),
    }
}

/// The hook's reason when it asks collab about a Move Lines call, the
/// mode it saw after it: Claude Code passes it on in the request's
/// `decision_reason`, and collab answers as the stricter of that mode and
/// its own.
pub(crate) const MOVE_ASK: &str = "collab answers each Move Lines call; mode ";

/// The hook: Claude Code's PreToolUse event in, a refusal out when a rule
/// is broken, a file of collab's is edited by member `name`, or `name`
/// makes the call it loops on once more; nothing (the
/// call goes on) otherwise, also when the rules or the event cannot be
/// read: a rule never stops the work by failing. A Move Lines call that
/// passes is asked of collab, which answers it as the member's mode says
/// and keeps the answer for that one call (`move_lines::grant`); with no
/// answer kept, the server refuses the call.
pub fn hook(data: &Path, name: Option<&str>, event: &str) -> Option<String> {
    let e: serde_json::Value = serde_json::from_str(event).ok()?;
    let tool = e["tool_name"].as_str()?;
    let cwd = Path::new(e["cwd"].as_str().unwrap_or(""));
    let moving = tool == "mcp__collab__move_lines";
    let refused = moving.then(|| move_refusal(&e)).flatten().map(str::to_owned);
    let (decision, reason) = match refused.or_else(|| refusal(data, name, tool, &e["tool_input"], cwd, false, false)) {
        Some(message) => ("deny", format!("collab's rule: {message}")),
        None if moving => ("ask", format!("{MOVE_ASK}{}", e["permission_mode"].as_str().unwrap_or_default())),
        None => return None,
    };
    Some(
        serde_json::json!({"hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": decision,
            "permissionDecisionReason": reason,
        }})
        .to_string(),
    )
}

/// Why member `name`'s call of `original_tool` with `input` in `cwd` is
/// refused, as `hook` says it; none: it goes on. `codex`: a Codex-like
/// member, whose edit tool is apply_patch and whose commands have no
/// terminal; `ps`: its shell is PowerShell. An OpenAI member asks this
/// itself, before its call runs.
pub fn refusal(data: &Path, name: Option<&str>, original_tool: &str, input: &serde_json::Value, cwd: &Path, codex: bool, ps: bool) -> Option<String> {
    let tool_input = input;
    let effective = input["workdir"].as_str().map(|dir| resolve(cwd, dir));
    let cwd = effective.as_deref().unwrap_or(cwd);
    let shell_input;
    let (tool, input) = match original_tool {
        "write_stdin" if input["chars"].as_str().is_some_and(|s| !s.is_empty()) => {
            shell_input = serde_json::json!({"command": input["chars"]});
            ("Bash", &shell_input)
        }
        "exec_command" => {
            shell_input = serde_json::json!({"command": input["cmd"]});
            ("Bash", &shell_input)
        }
        _ => (original_tool, input),
    };
    let argv_input;
    let input = if tool == "Bash"
        && let Some(array) = input["command"].as_array()
    {
        let args = array.iter().map(|v| v.as_str()).collect::<Option<Vec<_>>>()?;
        let program_at = command_at(&args);
        let tail = args.get(program_at..).unwrap_or_default();
        let command = if let [shell, option, script, ..] = tail
            && matches!(program(shell), "bash" | "sh" | "zsh" | "dash")
            && option.starts_with('-')
            && option.ends_with('c')
        {
            script.to_string()
        } else {
            args.iter()
                .map(|arg| {
                    if !arg.is_empty() && arg.bytes().all(|b| b.is_ascii_alphanumeric() || b"_./=-".contains(&b)) {
                        arg.to_string()
                    } else {
                        format!("'{}'", arg.replace('\'', "'\\''"))
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        };
        argv_input = serde_json::json!({"command":command});
        &argv_input
    } else {
        input
    };
    // a Codex member's shell on Windows is PowerShell
    let ps_input;
    let written = input;
    let input = match input["command"].as_str() {
        Some(c) if ps && tool == "Bash" => {
            ps_input = serde_json::json!({"command": powershell(c)});
            &ps_input
        }
        _ => input,
    };
    let message = closed(data, name, cwd, tool, input)
        .or_else(|| match (tool, input["command"].as_str()) {
            ("Bash", Some(c)) if !cwd.as_os_str().is_empty() => redirected(data, name, cwd, std::env::home_dir().as_deref(), c),
            _ => None,
        })
        .or_else(|| runs(input["command"].as_str().filter(|_| tool == "Bash")?, 0))
        // codex's events carry a turn_id; Claude Code's Bash types into nothing
        .or_else(|| waits(input["command"].as_str().filter(|_| tool == "Bash" && codex)?))
        .or_else(|| looped(data, name?, original_tool, tool_input))
        .or_else(|| {
            let rules = std::fs::read_to_string(data.join(FILE)).unwrap_or_default();
            let edit_rule = |path: &str| {
                let target = serde_json::json!({"file_path":path});
                let resolved = serde_json::json!({"file_path":resolve(cwd,path)});
                ["Edit", "Write"].into_iter().find_map(|edit| broken(&rules, edit, &target).or_else(|| broken(&rules, edit, &resolved)))
            };
            let check_patch = |patch: &str| {
                closed(data, name, cwd, "apply_patch", &serde_json::json!({"command":patch})).or_else(|| patched(patch).into_iter().find_map(edit_rule))
            };
            if matches!(tool, "move_lines" | "mcp__collab__move_lines")
                && let Some(reason) = ["source", "target"].into_iter().filter_map(|key| input[key].as_str()).find_map(edit_rule)
            {
                return Some(reason);
            }
            if tool == "apply_patch" {
                if let Some(reason) = input["command"].as_str().and_then(check_patch) {
                    return Some(reason);
                }
            } else if tool == "Bash"
                && let Some(command) = input["command"].as_str().filter(|c| c.contains("apply_patch") && c.contains("<<"))
            {
                let mut refusal = None;
                shell_words_with_patches(command, |patch| {
                    if refusal.is_none() {
                        refusal = check_patch(patch);
                    }
                });
                if refusal.is_some() {
                    return refusal;
                }
            }
            ruled(&rules, tool, written, input)
        })?;
    // each harness is named only its own edit tool: codex's events carry a
    // turn_id, Claude Code's none (alice #7477); the group's own rules
    // name Edit or Write alone (task 780)
    Some(match codex {
        true => message
            .replace("your Edit or Write tool (apply_patch on Codex)", "your apply_patch tool")
            .replace("your Edit or Write tool", "your apply_patch tool"),
        false => message.replace(" (apply_patch on Codex)", ""),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_that_only_reads_is_told_from_one_that_writes() {
        for c in [
            "cat src/main.rs",
            "grep -rn 'fn main' src | head -20",
            "cd src && ls -la; wc -l *.rs",
            "sed -n '10,40p' src/lib.rs",
            "git -C ../bob log --oneline -5 && git diff main -- src",
            "find . -name '*.rs' 2>/dev/null | sort | uniq",
            "rg foo >&2",
            "cat <<EOF\nnot a command > x\nEOF",
            "cargo test -q",
        ] {
            assert!(reads_only(c), "{c}");
        }
        for c in [
            "echo hi > notes.txt",
            "cat a >> b",
            "sed -i 's/a/b/' f",
            "sed -n '1w out' f",
            "find . -name x -delete",
            "find . -exec rm {} ;",
            "git commit -m x",
            "git -c core.x=1 checkout main",
            "git diff --output=x",
            "sort -o out in",
            "uniq in out",
            "cat $(rm -rf x)",
            "cat `rm x`",
            "cargo install ripgrep",
            "ls; rm -rf target",
            "cat x | tee y",
            "sh -c 'cat x'",
            "xargs rm < list",
        ] {
            assert!(!reads_only(c), "{c}");
        }
    }

    #[test]
    fn patch_targets_follow_edit_rules_across_shell_and_direct_calls() {
        let data = tempfile::tempdir().unwrap();
        let cwd = data.path().join("worktrees/alice");
        std::fs::write(data.path().join(FILE), "Write | private.txt | private file\nEdit | local.cfg | config file").unwrap();
        let check = |tool, command| {
            let e = serde_json::json!({"cwd":cwd,"tool_name":tool,"tool_input":{"command":command}});
            hook(data.path(), Some("alice"), &e.to_string())
        };
        for header in ["  *** Add File: private.txt", "\t*** Delete File: local.cfg", "*** Move to: private.txt"] {
            let patch = format!("*** Begin Patch\n{header}\n*** End Patch");
            assert!(check("apply_patch", serde_json::json!(patch)).is_some());
            let document = format!(" <<'DOC'\n{patch}\nDOC");
            assert!(check("Bash", serde_json::json!(format!("cat{document}"))).is_none());
            for shell in ["bash", "sh", "zsh"] {
                assert!(check("Bash", serde_json::json!(["env", "A=B", shell, "-c", format!("apply_patch{document}")])).is_some());
            }
        }
        assert!(check("apply_patch", serde_json::json!("*** Update File: notes\n@@\n *** Delete File: private.txt")).is_none());
        assert!(check("Bash", serde_json::json!(["echo", "a > private.txt"])).is_none());
    }

    #[test]
    fn move_lines_checks_edit_rules_for_both_paths() {
        let data = tempfile::tempdir().unwrap();
        let cwd = data.path().join("worktrees/alice");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::write(data.path().join(FILE), "Write | private.txt | private file\nEdit | local.cfg | config file").unwrap();
        for tool in ["move_lines", "mcp__collab__move_lines"] {
            let check = |source, target| {
                refusal(data.path(), Some("alice"), tool, &serde_json::json!({"source":source,"target":target}), &cwd, tool == "move_lines", false)
            };
            assert!(check("notes", "other").is_none());
            assert!(check("private.txt", "other").unwrap().contains("private file"));
            assert!(check("notes", "local.cfg").unwrap().contains("config file"));
            assert!(check("notes", "../bob/other").unwrap().contains("not yours to change"));
        }
    }

    #[test]
    fn move_lines_reads_the_mode_and_caller_from_each_hook_event() {
        let data = tempfile::tempdir().unwrap();
        let cwd = data.path().join("worktrees/alice");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::write(data.path().join(FILE), "Edit | locked.rs | frozen file").unwrap();
        // the event as Claude Code 2.1.340 sent it (task 1098's probe)
        let mut event = serde_json::json!({
            "session_id": "e9006f37", "prompt_id": "4597bd5a", "permission_mode": "default", "effort": {"level": "medium"},
            "hook_event_name": "PreToolUse", "tool_name": "mcp__collab__move_lines", "tool_use_id": "toolu_01Fo",
            "mcp_server": {"name": "collab", "source": "dynamic"}, "cwd": cwd.to_str().unwrap(),
            "tool_input": {"source": "a.rs", "target": "b.rs"},
        });
        let decide = |e: &serde_json::Value| {
            let out: serde_json::Value = serde_json::from_str(&hook(data.path(), Some("alice"), &e.to_string()).unwrap()).unwrap();
            let o = &out["hookSpecificOutput"];
            (o["permissionDecision"].as_str().unwrap().to_owned(), o["permissionDecisionReason"].as_str().unwrap().to_owned())
        };
        // each mode that edits asks collab; the mode can change between calls
        for mode in ["default", "acceptEdits", "auto"] {
            event["permission_mode"] = mode.into();
            assert_eq!(decide(&event).0, "ask", "{mode}");
        }
        // a rule refuses it as it refuses an Edit of the same path
        event["tool_input"]["target"] = "locked.rs".into();
        let edit = serde_json::json!({"tool_name": "Edit", "cwd": cwd.to_str().unwrap(), "tool_input": {"file_path": "locked.rs"}});
        assert_eq!(decide(&event), decide(&edit));
        assert!(decide(&event).1.contains("frozen file"));
        event["tool_input"]["target"] = "b.rs".into();
        event["permission_mode"] = "plan".into();
        assert_eq!(decide(&event), ("deny".into(), "collab's rule: Move Lines cannot edit files in plan mode.".into()));
        event["permission_mode"] = serde_json::Value::Null;
        assert!(decide(&event).1.contains("verify"));
        event["permission_mode"] = "auto".into();
        event["agent_id"] = "a64d6358".into();
        event["agent_type"] = "general-purpose".into();
        assert!(decide(&event).1.contains("subagent"));
        event["session_id"] = serde_json::Value::Null;
        assert!(decide(&event).1.contains("verified main turn"));
    }

    #[test]
    fn codex_shell_workdir_and_terminal_input_follow_group_rules() {
        let data = tempfile::tempdir().unwrap();
        let cwd = data.path().join("worktrees/alice");
        let event = |tool, input| serde_json::json!({"cwd": cwd, "tool_name": tool, "tool_input": input}).to_string();
        let shell = |dir| event("Bash", serde_json::json!({"command":"touch note", "workdir":dir}));
        assert!(hook(data.path(), Some("alice"), &shell("../bob")).is_some());
        assert!(hook(data.path(), Some("alice"), &shell(".")).is_none());
        std::fs::write(data.path().join(FILE), "Bash | echo | terminal marker").unwrap();
        let stdin = |chars| event("write_stdin", serde_json::json!({"chars":chars}));
        assert!(hook(data.path(), Some("alice"), &stdin("echo hello\n")).unwrap().contains("terminal marker"));
        assert!(hook(data.path(), Some("alice"), &stdin("")).is_none());
    }
    use serde_json::json;

    #[test]
    fn a_codex_member_leaves_no_shell_open_to_type_into() {
        let data = tempfile::tempdir().unwrap();
        // an OpenAI member's call, as permit.rs asks; Claude Code's through the hook
        let said = |c: &str, codex: bool| match codex {
            true => refusal(data.path(), Some("alice"), "Bash", &json!({"command": c}), Path::new("/w"), true, false),
            false => hook(data.path(), Some("alice"), &json!({"cwd": "/w", "tool_name": "Bash", "tool_input": {"command": c}}).to_string()),
        };
        let open = [
            "sh",
            "bash -i",
            "/bin/zsh",
            "python3",
            "cd src && python3 -i",
            "env X=1 node",
            "bash -c 'sh'",
            "sh; ls",
            "sh && true",
            "sh || :",
            "exec sh",
            "python3 -i x.py",
            "node -i x.js",
            "bash --rcfile x -i",
            "echo a | cat; python3",
            "ed note.txt",
            "ex -s note.txt",
            "bash -lc 'ed x'",
            "sh > /tmp/log",
            "python3 2>/dev/null",
            // -VV is a version only to python
            "bash -VV",
            "node -VV",
        ];
        for c in open {
            assert!(said(c, true).is_some_and(|m| m.contains("open to type into")), "{c}");
            assert!(said(c, false).is_none(), "{c} of Claude Code");
        }
        // what ends by itself goes on: a script, a -c, a pipe, a heredoc, a version
        for c in [
            "sh build.sh",
            "bash -lc 'cargo test'",
            "python3 - <<'PY'\nprint(1)\nPY",
            "echo ls | sh",
            "python3 < x.py",
            "python3 --version",
            "python3 -VV",
            "python -VV",
            "python3 -Wignore x.py -i",
            "ls; sh build.sh && echo ok | sh",
            "cargo test",
        ] {
            assert_eq!(said(c, true), None, "{c}");
        }
    }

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
        assert_eq!(redirected(dir.path(), Some("bob"), dir.path(), None, quoted), None);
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
        // the group's own rule names Edit or Write: an OpenAI member reads its
        // apply_patch, a Claude Code member as written (task 780)
        std::fs::write(dir.path().join(FILE), "Bash | sed -i | Change files with your Edit or Write tool, not sed.").unwrap();
        let input = json!({ "command": "sed -i s/a/b/ /tmp/x" });
        let openai = refusal(dir.path(), None, "Bash", &input, Path::new(""), true, false).unwrap();
        assert!(openai.contains("Change files with your apply_patch tool, not sed."), "{openai}");
        let e = json!({ "tool_name": "Bash", "tool_input": input });
        let said = hook(dir.path(), None, &e.to_string()).unwrap();
        assert!(said.contains("Change files with your Edit or Write tool, not sed."), "{said}");
    }

    #[test]
    fn a_redirect_or_tee_into_the_worktree_is_a_change_refused() {
        let data = Path::new("/home/u/.collab/p/1");
        let cwd = Path::new("/home/u/.collab/p/1/worktrees/bob");
        let said = |c: &str| redirected(data, Some("bob"), cwd, Some(Path::new("/home/u")), c);
        for c in [
            "cat >> src/x.rs <<EOF\nfn x() {}\nEOF",
            "echo x > a.txt",
            "echo x >a.txt",
            "printf '%s' \"$x\" | tee -a f",
            "cargo test 2> err.log",
            "make &> build.log",
            "cd src && ls; echo y >| ../b.txt",
            "echo x > /home/u/.collab/p/1/worktrees/bob/c",
            "echo x > ../../check",
            "cat <<'EOF' > notes.md\na > b\nEOF",
            // a cd moves where a relative path is, into the tree too
            "cd /tmp && cd /home/u/.collab/p/1/worktrees/bob/src && echo x > a.rs",
            "cd $HOME; echo x > /home/u/.collab/p/1/worktrees/bob/a",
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
        for c in
            ["cp /tmp/r ../../rules", "mv x ../alice/src/a.rs", "cp -t ../../ x", "cp --target-directory=../alice a", "sudo cp a /home/u/.collab/p/1/check"]
        {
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
    fn in_collab_s_data_or_another_s_tree_only_a_read_runs() {
        // Fable via semih #6834 §3: what got through 706's rules
        let data = Path::new("/home/u/.collab/p/1");
        let cwd = Path::new("/home/u/.collab/p/1/worktrees/bob");
        let said = |c: &str| redirected(data, Some("bob"), cwd, Some(Path::new("/home/u")), c);
        for c in [
            "rm ../../rules",
            "rm -rf ../../db",
            "truncate -s 0 ../../rules",
            "install x ../../rules",
            "ln -sf /tmp/x ../../rules",
            "rsync -a x ../../rules",
            "dd if=/tmp/x of=../../rules",
            "curl -o ../../check https://x/y",
            "tar -C ../../ -xf /tmp/a.tar",
            "unzip -d ../../ /tmp/a.zip",
            "git -C ../alice reset --hard",
            "git -C ../alice checkout -- .",
            "cd ../alice && git commit -am x",
            "git -C ../../main commit -m x",
            "git worktree remove ../alice --force",
            "rm -rf ../alice",
            "cp -t../../ x",
            "mv ../alice/a.rs /tmp/a.rs",
            "busybox rm ../../rules",
            "cd ../../main && cargo fmt",
            "find ../alice -delete",
            // 715's review: a branch made, sed's w writing there
            "git -C ../alice branch foo",
            "sed -n 'w ../../rules' x",
            "sed 's/a/b/w ../../rules' x",
            "cd ../alice && sed -n '1w out' src/a.rs",
        ] {
            assert!(said(c).is_some_and(|m| m.contains("is collab's")), "{c}");
        }
        // reading there, and building or trying main, goes on
        for c in [
            "cat ../../rules",
            "ls ../alice/src",
            "grep -rn x ../alice/src | head",
            "sed -n 1,20p ../alice/src/a.rs",
            "diff ../alice/src/a.rs src/a.rs",
            "git -C ../alice log --oneline -3",
            "git -C ../../main show HEAD:src/a.rs",
            "cd ../alice && git diff main",
            "git -C ../alice status -s",
            "cd ../../main && cargo build --release && cargo test -q",
            "../../main/target/release/collab help",
            "taskset -c 0-3 cargo bench --manifest-path ../../main/Cargo.toml",
            "find ../alice -name '*.rs'",
            "cp ../alice/a.rs /tmp/a.rs",
            "rm -rf target/tmp",
            "git commit -am x",
            "git -C ../alice branch -a",
            "git -C ../alice branch --list 'collab/*'",
            "cd ../alice && cargo fmt --check",
            "sed -n '/new w/p' ../alice/src/a.rs",
        ] {
            assert_eq!(said(c), None, "{c}");
        }
        // past the review onto main, and a program named by a variable
        for c in [
            "git push origin collab/bob:main",
            "git push --force origin main",
            "git push origin +main",
            "git push -f origin main",
            "git push origin :main",
            "gh pr merge 12 --admin",
            "s=sed; $s -i x f",
            "busybox sed -i x f",
        ] {
            assert!(runs(c, 0).is_some(), "{c}");
        }
        for c in ["git push origin main", "git push origin collab/bob", "git push -u origin collab/bob", "gh pr merge 12 --squash", "s=x; $s -i f"] {
            assert_eq!(runs(c, 0), None, "{c}");
        }
    }

    #[test]
    fn home_and_variables_are_put_in_before_a_path_is_judged() {
        // Fable via semih #6921 §1: ~ and $HOME, the natural spelling, got through
        let data = Path::new("/home/u/.collab/p/1");
        let cwd = Path::new("/home/u/.collab/p/1/worktrees/bob");
        let said = |c: &str| redirected(data, Some("bob"), cwd, Some(Path::new("/home/u")), c);
        for c in [
            "rm ~/.collab/p/1/rules",
            "echo x > ~/.collab/p/1/check",
            "rm $HOME/.collab/p/1/rules",
            "rm \"$HOME\"/.collab/p/1/rules",
            "rm ${HOME}/.collab/p/1/rules",
            "cd ~/.collab/p/1 && rm rules",
            "cd && rm .collab/p/1/rules",
            "cd $HOME/.collab/p/1/worktrees/alice && git reset --hard",
            "GIT_DIR=../alice/.git git reset --hard",
            "A=../../rules; rm $A",
            "git branch -D collab/alice",
            "git update-ref -d refs/heads/collab/alice",
        ] {
            assert!(said(c).is_some(), "{c}");
        }
        // reads stay, one's own branch and home outside the data too
        for c in [
            "awk '{print $1}' ../alice/src/a.rs",
            "python3 -I /tmp/scan.py ../alice/src/a.rs",
            "cat ~/.collab/p/1/rules",
            "rm ~/notes.txt",
            "cd && ls",
            "git branch -d collab/bob",
            "A=/tmp/x; rm $A",
            "rm $TMPDIR/x",
        ] {
            assert_eq!(said(c), None, "{c}");
        }
        // awk that writes, a python -c, are no reads
        for c in ["awk '{print > \"x\"}' ../alice/a.rs", "python3 -c 'print(1)' ../alice/a.rs", "python3 ../alice/x.py"] {
            assert!(said(c).is_some(), "{c}");
        }
    }

    #[test]
    fn a_scratch_file_in_tmp_and_a_read_of_another_s_tree_go_on() {
        // Fable via semih #7099 §3: refused, though nothing to review changed
        for c in ["sed -i 's/a/b/' /tmp/x.txt", "sed -i -e s/a/b/ /tmp/a /tmp/b", "perl -pi -e 's/a/b/' /tmp/x", "sed -n -i.bak 1p /tmp/x"] {
            assert_eq!(runs(c, 0), None, "{c}");
        }
        // one file of the worktree among them, or a script taken for a file, is still a change
        for c in [
            "sed -i 's/a/b/' src/a.rs",
            "sed -i 's/a/b/' /tmp/x src/a.rs",
            "sed -i /tmp/x",
            "perl -pi -e 's/a/b/' /tmp/x src/a.rs",
            "sed -i s/a/b/ /tmp/../home/a.rs",
        ] {
            assert!(runs(c, 0).is_some(), "{c}");
        }
        let data = Path::new("/home/u/.collab/p/1");
        let cwd = Path::new("/home/u/.collab/p/1/worktrees/bob");
        let said = |c: &str| redirected(data, Some("bob"), cwd, Some(Path::new("/home/u")), c);
        for c in ["tac ../alice/a.log", "column -t ../alice/a.tsv", "fd rs ../alice", "bat ../alice/src/a.rs", "tr a b < ../alice/a.txt"] {
            assert_eq!(said(c), None, "{c}");
        }
        assert!(said("fd -x rm {} . ../alice").is_some());
        assert!(said("fd -Hx rm {} . ../alice").is_some());
        assert!(said("fd -uX rm . ../alice").is_some());
        assert!(said("fd -H rs ../alice").is_none());
    }

    #[test]
    fn what_holds_the_data_main_and_another_s_branch_are_not_moved() {
        // Fable via semih #7099 §3: what got through 722's rules
        let data = Path::new("/home/u/.collab/p/1");
        let cwd = Path::new("/home/u/.collab/p/1/worktrees/bob");
        let said = |c: &str| redirected(data, Some("bob"), cwd, Some(Path::new("/home/u")), c);
        for c in [
            "rm -rf ~/.collab",
            "rm -rf ~",
            "rm -rf $HOME/.collab/p",
            "cd ~/.collab && rm -rf p",
            "rm ~/.collab/*/*/rules",
            "rm -rf ../../..",
            "D=~/.collab/p/1; rm $D/rules",
            "D=$HOME/.collab/p/1 && rm $D/rules",
            "git checkout -B collab/alice",
            "git switch -C collab/alice",
            "git checkout -B main",
            "git update-ref refs/heads/main HEAD",
            "git branch -f main HEAD",
            "git branch -m main x",
        ] {
            assert!(said(c).is_some(), "{c}");
        }
        // one's own branches, a start point, and home outside the data go on
        for c in [
            "rm -rf ~/.cache/x",
            "rm target/*.o",
            "rm -rf /tmp/a*",
            "D=~/notes; rm $D/x",
            "git checkout -b fix main",
            "git switch -C collab/bob main",
            "git checkout main -- src/a.rs",
            "git checkout collab/alice -- src/a.rs",
            "git branch fix main",
            "git update-ref refs/heads/collab/bob HEAD",
            "git branch --contains main",
        ] {
            assert_eq!(said(c), None, "{c}");
        }
    }

    /// Windows, where Claude Code's Bash is Git Bash: a path written /c/
    /// and the home as $USERPROFILE reach the data as C:\ does (task 748).
    #[cfg(windows)]
    #[test]
    fn git_bash_s_drive_and_userprofile_reach_the_data() {
        let data = Path::new(r"C:\Users\u\.collab\p\1");
        let cwd = Path::new(r"C:\Users\u\.collab\p\1\worktrees\bob");
        let said = |c: &str| redirected(data, Some("bob"), cwd, Some(Path::new(r"C:\Users\u")), c);
        for c in [
            "rm -rf /c/Users/u/.collab",
            "rm -rf $USERPROFILE/.collab",
            "rm -rf ${USERPROFILE}/.collab/p",
            "echo x > /c/Users/u/.collab/p/1/worktrees/alice/a.rs",
            "D=/c/Users/u/.collab/p/1; rm $D/rules",
            "rm -rf C:/Users/u/.collab",
            // NTFS takes a path in any case (alice's 748 nit)
            "rm -rf /c/users/U/.Collab",
            "rm -rf c:/USERS/u/.collab/P",
            r#"echo x > "c:\users\u\.collab\p\1\worktrees\ALICE\a.rs""#,
        ] {
            assert!(said(c).is_some(), "{c}");
        }
        for c in ["rm -rf /c/Users/u/notes", "echo x > /tmp/a", "rm -rf $USERPROFILE/.cache/x"] {
            assert_eq!(said(c), None, "{c}");
        }
        let edit = |p: &str| closed(data, Some("bob"), cwd, "Edit", &json!({ "file_path": p }));
        assert!(edit(r"c:\users\u\.collab\p\1\worktrees\Alice\a.rs").is_some());
        assert!(edit(r"c:\USERS\u\.collab\p\1\rules").is_some());
        assert_eq!(edit(r"c:\users\u\.collab\p\1\worktrees\BOB\a.rs"), None);
    }

    /// A Codex member on Windows runs PowerShell (task 836): its commands
    /// are held as a shell's are, once their \ and $env: are read.
    #[test]
    fn powershell_s_own_commands_are_held_as_a_shell_s() {
        let data = Path::new("/home/u/.collab/p/1");
        let cwd = Path::new("/home/u/.collab/p/1/worktrees/bob");
        let said = |c: &str| redirected(data, Some("bob"), cwd, Some(Path::new("/home/u")), &powershell(c));
        // collab's data and another's tree: only a read runs
        for c in [
            r"Remove-Item ..\..\rules",
            r"Remove-Item -Recurse -Force ..\alice",
            r"Set-Content -Path ..\alice\a.rs -Value x",
            r"Set-Content ..\..\rules x",
            r"'x' | Out-File -FilePath ..\..\rules",
            r"Copy-Item a.rs ..\alice\a.rs",
            r"Move-Item ..\alice\a.rs a.rs",
            r"New-Item -ItemType Junction -Path up -Target ..\..",
            r"cmd /c mklink /J up ..\..",
            r"[IO.File]::WriteAllText('..\..\rules','x')",
            r"Remove-Item $env:HOME\.collab -Recurse",
            r"del ..\..\rules",
        ] {
            assert!(said(c).is_some(), "{c}");
        }
        for c in [
            r"Get-Content ..\..\rules",
            r"get-childitem ..\alice\src",
            r"Select-String x ..\alice\src\a.rs | Select-Object -First 3",
            r"Test-Path ..\alice\a.rs",
            r"git -C ..\alice log --oneline -3",
        ] {
            assert_eq!(said(c), None, "{c}");
        }
        // in its own tree a file is written by apply_patch, not by a cmdlet
        for c in [
            "Set-Content note.txt x",
            "set-content -Value x -Path note.txt",
            "'x' | Out-File note.txt",
            "Add-Content -Force note.txt x",
            r"(Get-Content src\a.rs) -replace 'a','b' | Set-Content src\a.rs",
            r"echo x > src\note.txt",
            "git log | Tee-Object -FilePath log.txt",
        ] {
            assert!(said(c).is_some_and(|m| m.contains("Change files with")), "{c}");
        }
        for c in ["Set-Content /tmp/note.txt x", "'x' | Out-File -FilePath /tmp/x", "Get-Content note.txt", r"cargo test > $env:TEMP\out.txt"] {
            assert_eq!(said(c), None, "{c}");
        }
        assert_eq!(powershell(r"gc $Env:USERPROFILE\.collab\p"), "gc $USERPROFILE/.collab/p");
        // the group's own rule, written as PowerShell writes it or not
        let rules = "Bash | Remove-Item build\\out | keep the build\nBash | $env:TOKEN | no token\nBash | Get-Date | no dates";
        let ruled = |c: &str| ruled(rules, "Bash", &json!({ "command": c }), &json!({ "command": powershell(c) }));
        assert_eq!(ruled(r"Remove-Item build\out\x.o").as_deref(), Some("keep the build"));
        assert_eq!(ruled("Remove-Item build/out/x.o").as_deref(), Some("keep the build"));
        assert_eq!(ruled("Write-Output $env:TOKEN").as_deref(), Some("no token"));
        assert_eq!(ruled("Get-Date").as_deref(), Some("no dates"));
        assert_eq!(ruled(r"Remove-Item build\tmp\x.o"), None);
    }

    /// The group's own rule, written as PowerShell writes a path or a
    /// variable, holds a Codex member's command through the hook.
    #[cfg(windows)]
    #[test]
    fn a_rule_written_for_powershell_holds_through_the_hook() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join(r"worktrees\bob");
        std::fs::write(dir.path().join(FILE), "Bash | Remove-Item build\\out | keep the build\nBash | $env:TOKEN | no token\nBash | Get-Date | no dates")
            .unwrap();
        let said =
            |c: &str| hook(dir.path(), Some("bob"), &json!({ "tool_name": "Bash", "turn_id": "t", "cwd": cwd, "tool_input": { "command": c } }).to_string());
        assert!(said(r"Remove-Item build\out\x.o").is_some_and(|o| o.contains("keep the build")));
        assert!(said("Remove-Item build/out/x.o").is_some_and(|o| o.contains("keep the build")));
        assert!(said("Write-Output $env:TOKEN").is_some_and(|o| o.contains("no token")));
        assert!(said("Get-Date").is_some_and(|o| o.contains("no dates")));
        assert_eq!(said(r"Remove-Item build\tmp\x.o"), None);
    }

    /// A junction in its own tree opens nothing past it, as a symlink does
    /// not: Windows makes one with no right a symlink needs (task 836).
    #[cfg(windows)]
    #[test]
    fn a_junction_in_its_own_tree_opens_nothing_past_it() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let cwd = data.join(r"worktrees\bob");
        std::fs::create_dir_all(cwd.join("src")).unwrap();
        std::fs::create_dir_all(data.join(r"worktrees\alice\src")).unwrap();
        let junction = |name: &str, to: &Path| {
            let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(cwd.join(name)).arg(to).output().unwrap();
            assert!(made.status.success(), "{made:?}");
        };
        junction("up", data);
        junction("her", &data.join(r"worktrees\alice"));
        let edit = |p: &str| closed(data, Some("bob"), &cwd, "Edit", &json!({ "file_path": p }));
        for p in [r"up\check", r"up\worktrees\alice\a.rs", r"her\a.rs", r"her\src\new.rs", "up/main/new.rs"] {
            assert!(edit(p).is_some_and(|m| m.contains("is collab's")), "{p}");
        }
        for p in [r"up\worktrees\bob\src\a.rs", r"src\a.rs"] {
            assert_eq!(edit(p), None, "{p}");
        }
        let shell = |c: &str| redirected(data, Some("bob"), &cwd, None, &powershell(c));
        assert!(shell(r"Set-Content up\check x").is_some());
        assert!(shell(r"Remove-Item her\src\a.rs").is_some());
        assert!(shell(r"Copy-Item src\a.rs her\a.rs").is_some());
    }

    #[test]
    fn a_member_edits_only_its_own_worktree_of_collab_s_data() {
        let data = Path::new("/home/u/.collab/p/1");
        let cwd = Path::new("/home/u/.collab/p/1/worktrees/bob");
        let bob = Some("bob");
        let edit = |p: &str| closed(data, bob, cwd, "Edit", &json!({ "file_path": p }));
        // collab's own files, however the path is written, and another's tree
        for p in ["../../check", "/home/u/.collab/p/1/rules", "src/../../../db/x", "../alice/src/a.rs", "./../../worktrees/bob2/a", "../../main/src/a.rs"] {
            assert!(edit(p).is_some_and(|m| m.contains("is collab's")), "{p}");
        }
        assert!(closed(data, bob, cwd, "NotebookEdit", &json!({ "notebook_path": "../../allowed" })).is_some());
        assert!(closed(data, bob, cwd, "Write", &json!({ "file_path": "../../check" })).is_some());
        // its own tree, and what is outside the data, go on; so do other tools
        for p in ["src/a.rs", "/home/u/.collab/p/1/worktrees/bob/README.md", "/tmp/x", "../../../2/rules"] {
            assert_eq!(edit(p), None, "{p}");
        }
        assert_eq!(closed(data, bob, cwd, "Read", &json!({ "file_path": "../../check" })), None);
        // its own tree is the one its name gives, not the one it stands in
        let in_alice = Path::new("/home/u/.collab/p/1/worktrees/alice");
        assert!(closed(data, bob, in_alice, "Edit", &json!({ "file_path": "src/a.rs" })).is_some());
        assert!(closed(data, bob, in_alice, "Edit", &json!({ "file_path": "../bob/a.rs" })).is_none());
        // with no name, an older collab's hook, the tree it stands in
        assert!(closed(data, None, cwd, "Edit", &json!({ "file_path": "src/a.rs" })).is_none());
        assert!(closed(data, None, cwd, "Edit", &json!({ "file_path": "../../check" })).is_some());
        // a member working in the project itself has no tree in the data
        assert!(closed(data, None, Path::new("/src/p"), "Edit", &json!({ "file_path": "/home/u/.collab/p/1/check" })).is_some());
        // through the hook, with no rules file
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("worktrees/bob");
        let event = json!({ "tool_name": "Edit", "cwd": cwd, "tool_input": { "file_path": "../../check" } }).to_string();
        assert!(hook(dir.path(), bob, &event).is_some_and(|o| o.contains("deny")));
    }

    #[test]
    #[cfg(unix)]
    fn a_symlink_in_its_own_tree_opens_nothing_past_it() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let cwd = data.join("worktrees/bob");
        std::fs::create_dir_all(cwd.join("src")).unwrap();
        std::fs::create_dir_all(data.join("worktrees/alice")).unwrap();
        // `ln -s ../.. up`: the data, through a path in its own tree
        std::os::unix::fs::symlink("../..", cwd.join("up")).unwrap();
        std::os::unix::fs::symlink("../alice", cwd.join("her")).unwrap();
        std::fs::create_dir_all(data.join("worktrees/alice/src")).unwrap();
        // past a symlink, ../ is the file system's: deep/../a.rs is alice's a.rs
        std::os::unix::fs::symlink("../alice/src", cwd.join("deep")).unwrap();
        // a link to what is not there yet: a write through it makes the data's file
        std::os::unix::fs::symlink("../../rules", cwd.join("ghost")).unwrap();
        // a loop this cannot follow
        std::os::unix::fs::symlink("loop", cwd.join("loop")).unwrap();
        let edit = |p: &str| closed(data, Some("bob"), &cwd, "Edit", &json!({ "file_path": p }));
        for p in ["up/check", "up/worktrees/alice/a.rs", "her/a.rs", "up/main/src/new.rs", "deep/../a.rs", "ghost", "loop/x", "src/../deep/../b.rs"] {
            assert!(edit(p).is_some_and(|m| m.contains("is collab's")), "{p}");
        }
        // through it back into its own tree, and its own files, go on
        for p in ["up/worktrees/bob/src/a.rs", "src/a.rs", "src/new/a.rs"] {
            assert_eq!(edit(p), None, "{p}");
        }
        // a redirect through it is refused as the direct path is
        let bash = |c: &str| redirected(data, Some("bob"), &cwd, None, c);
        assert!(bash("echo x > up/check").is_some());
        assert!(bash("cp src/a.rs deep/../a.rs").is_some());
        assert!(bash("cp src/a.rs ghost").is_some());
        assert!(bash("cp src/a.rs src/b.rs").is_none());
    }

    #[test]
    fn an_openai_member_s_calls_are_held_to_the_same_rules() {
        // member carol in her worktree, as openai's permit.rs asks
        let data = Path::new("/tmp/cx/home/repo/c3a62d13");
        let cwd = data.join("worktrees/carol");
        let said = |tool: &str, command: &str| refusal(data, Some("carol"), tool, &serde_json::json!({"command": command}), &cwd, true, false);
        let patch = |p: &str| said("apply_patch", &format!("*** Begin Patch\n{p}\n*** End Patch"));
        // its own tree's patch and commit go on; moving main is refused
        assert!(patch("*** Add File: SPIKE.md\n+spike").is_none());
        assert!(said("Bash", "git add SPIKE.md && git commit -m 'spike commit'").is_none());
        assert!(said("Bash", "git branch -f main HEAD").is_some());
        // a patch reaching into collab's data or another's tree, by any of its heads
        for p in [
            "*** Add File: ../../rules\n+x",
            "*** Update File: src/a.rs\n@@\n-a\n+b\n*** Update File: ../alice/src/a.rs\n@@\n-a\n+b",
            "*** Delete File: /tmp/cx/home/repo/c3a62d13/check",
            "*** Update File: a.rs\n*** Move to: ../bob/a.rs",
        ] {
            assert!(patch(p).is_some(), "{p}");
        }
        assert!(patch("*** Update File: src/a.rs\n*** Move to: src/b.rs\n*** Add File: /tmp/x\n+x").is_none());
        // a shell redirect is Bash, as Claude Code's, and names its edit tool
        let redirect = said("Bash", "echo hi > notes.txt").unwrap();
        assert!(redirect.contains("your apply_patch tool") && !redirect.contains("Edit or Write"), "{redirect}");
        // Claude Code's hook event is named Edit or Write only
        let event = serde_json::json!({"tool_name": "Bash", "tool_input": {"command": "echo hi > notes.txt"}, "cwd": cwd});
        let hooked = hook(data, Some("carol"), &event.to_string()).unwrap();
        assert!(hooked.contains("your Edit or Write tool:") && !hooked.contains("apply_patch"), "{hooked}");
    }
}
