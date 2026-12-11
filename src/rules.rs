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

/// Whether a shell command may run without a prompt in default mode.
/// Plan mode and the worktree rule have separate exceptions.
pub fn reads_only(command: &str) -> bool {
    read_exception(command, "default").is_none()
}

/// Why a command cannot run without write permission in the current mode.
pub(crate) fn read_exception(command: &str, mode: &str) -> Option<String> {
    let not_read = || "only a command that reads can run".to_owned();
    // sed -i and the like `reads` leaves to `runs`
    if ["`", "$(", "<(", ">("].iter().any(|s| command.contains(s)) || runs(command, 0).is_some() {
        return Some(not_read());
    }
    let words = shell_words(command);
    let mut git_setting = None;
    for cmd in words.split(|w| matches!(w, Word::Op(op) if starts(op))) {
        let to_file = cmd.iter().enumerate().any(|(i, w)| {
            matches!(w, Word::Op(op) if matches!(op.as_str(), ">" | ">>" | ">|" | "&>" | "&>>"))
                && !matches!(cmd.get(i + 1), Some(Word::Text(t, _)) if t == "/dev/null")
        });
        if to_file {
            return Some(not_read());
        }
        let args = texts(cmd);
        let start = command_at(&args);
        let Some(first) = args.get(start) else {
            git_setting = git_setting.or_else(|| args.iter().filter_map(|a| a.split_once('=')).map(|(key, _)| key).find(|key| git_override(key)));
            continue;
        };
        let name = program(first);
        let rest = &args[start + 1..];
        if let Some((option, reason)) =
            read_option(name, &args[..start], rest).or_else(|| (name == "git").then_some(git_setting).flatten().map(|key| (key, "can change how Git runs")))
        {
            return Some(format!("{name} {option} is not a read: it {reason}"));
        }
        // The project's test runner needs no prompt after planning. Do not
        // grant it the worktree rule's separate comparison-build exception.
        let nextest = name == "cargo" && matches!(rest, ["nextest", "run" | "list", ..]);
        if name != "cd" && !(nextest && matches!(mode, "default" | "plan")) && !reads(name, rest) {
            return Some(not_read());
        }
        // A build or run may write target/. Keep comparison builds in the
        // worktree rule, and keep routine builds free of new prompts.
        if mode == "plan" && name == "cargo" {
            match cargo_sub(rest) {
                Some("metadata" | "tree") if !rest.iter().copied().take_while(|arg| *arg != "--").any(|arg| matches!(arg, "--locked" | "--frozen")) => {
                    return Some("Cargo can write Cargo.lock. Add --locked or --frozen, or run it after the plan is approved".into());
                }
                Some("metadata" | "tree" | "fmt") => {}
                _ => return Some("Cargo can write to target/. Run it after the plan is approved".into()),
            }
        }
    }
    None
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
/// type into it (a live run showed it). One fed by a pipe, a heredoc or a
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
        // a scratch file in /tmp is no change to review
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
        // goes to origin, with the person's OK
        "git" if pushes_main(rest) => {
            return Some("Never push another branch onto main, nor force main: main moves only by collab's merge of an approved branch.".into());
        }
        "gh" if rest.windows(2).any(|w| w == ["pr", "merge"]) && rest.contains(&"--admin") => {
            return Some("Never merge past a pull request's checks and review with --admin: ask the person.".into());
        }
        "collab" if matches!(rest, ["mcp-server", "add" | "remove", ..]) => {
            return Some(mcp_settings_message());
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
    let read = match tool {
        "Read" => input["file_path"].as_str(),
        "Grep" | "Glob" => input["path"].as_str(),
        _ => None,
    };
    if let Some(settings) = read.and_then(|p| private_settings(data, &cwd.join(p))) {
        return Some(settings.message(false));
    }
    let paths = match tool {
        "Edit" | "Write" | "MultiEdit" => vec![input["file_path"].as_str()?],
        "NotebookEdit" => vec![input["notebook_path"].as_str()?],
        "apply_patch" => patched(input["command"].as_str()?),
        "move_lines" | "mcp__collab__move_lines" => vec![input["source"].as_str()?, input["target"].as_str()?],
        _ => return None,
    };
    let own = own_tree(data, name, cwd);
    let at = paths.into_iter().map(|p| cwd.join(p)).find(|at| shut(data, own.as_deref(), at))?;
    Some(not_yours(&at))
}

fn not_yours(at: &Path) -> String {
    format!("{} is collab's, not yours to change: post what should change in it, or ask the person", lexical(at).display())
}

/// The files in collab's data that are the person's to change: a Claude
/// Code member's Edit or Write of one is asked of the person, not refused.
/// `env/` is not one of them: a key in it would show on the card.
const PERSON_FILES: [&str; 6] = ["check", "check-timeout", "rules", "roles", "allowed", "DESIGN.md"];

/// What a refusal of a shell write to one of `PERSON_FILES` adds, for a
/// Claude Code member: the edit tools ask the person.
const ASK_HINT: &str = ". To change it, use your Edit or Write tool: collab asks the person";

/// Whether `at`, as the file system has it, is one of `PERSON_FILES` in
/// collab's data `data`: a link to the database is not.
fn person_file(data: &Path, at: &Path) -> bool {
    let data = real(data, 0).unwrap_or_else(|| data.to_path_buf());
    let at = real(at, 0).unwrap_or_else(|| lexical(at));
    PERSON_FILES.iter().map(|f| data.join(f)).any(|f| under(&at, &f) && under(&f, &at))
}

/// Why member `name`'s Edit, Write, MultiEdit or NotebookEdit in `cwd` is
/// asked of the person, not refused: the file it edits is collab's and one
/// of `PERSON_FILES`. None for any other call; `refusal` then says whether
/// it runs. The person's yes allows that one call.
pub fn asked(data: &Path, name: Option<&str>, cwd: &Path, tool: &str, input: &serde_json::Value) -> Option<String> {
    let path = match tool {
        "Edit" | "Write" | "MultiEdit" => input["file_path"].as_str()?,
        "NotebookEdit" => input["notebook_path"].as_str()?,
        _ => return None,
    };
    // only a path named as one of them is: a link by another name to one
    // is refused (`closed`), and no other edit pays for the file system
    if !Path::new(path).file_name().is_some_and(|n| PERSON_FILES.iter().any(|f| n == *f)) {
        return None;
    }
    let at = cwd.join(path);
    (shut(data, own_tree(data, name, cwd).as_deref(), &at) && person_file(data, &at)).then(|| not_yours(&at))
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

fn mcp_settings_message() -> String {
    "Only the person can change MCP servers. Ask them to use collab mcp-server in their terminal.".into()
}

fn mcp_private_message() -> String {
    "MCP settings are private. Use collab mcp-server list to see the configured server names and hosts.".into()
}

fn mcp_settings_path(at: &Path) -> bool {
    // Ordinary tool paths never need to look up the person's settings directory.
    at.components().any(|part| part.as_os_str().eq_ignore_ascii_case("mcp"))
        && crate::mcp_config::directory().is_ok_and(|dir| under(at, &dir) || real(&dir, 0).is_some_and(|dir| under(at, &dir)))
}

#[derive(Clone, Copy)]
enum PrivateSettings {
    Mcp,
    Trust,
}

impl PrivateSettings {
    fn message(self, write: bool) -> String {
        match self {
            Self::Mcp if write => mcp_settings_message(),
            Self::Mcp => mcp_private_message(),
            Self::Trust => "Only the person can access repository trust records. Restart collab to review repository trust.".into(),
        }
    }
}

fn private_settings(data: &Path, at: &Path) -> Option<PrivateSettings> {
    let read = |path: &Path| {
        if path.file_name().is_some_and(|name| name.eq_ignore_ascii_case(crate::trust::FILE) || name.eq_ignore_ascii_case(crate::trust::PENDING_FILE))
            && let Some(parent) = path.parent()
            && (parent == data || real(data, 0).is_some_and(|dir| parent == dir || cfg!(windows) && under(parent, &dir) && under(&dir, parent)))
        {
            return Some(PrivateSettings::Trust);
        }
        mcp_settings_path(path).then_some(PrivateSettings::Mcp)
    };
    read(&lexical(at)).or_else(|| real(at, 0).and_then(|path| read(&path)))
}

/// Whether path `at`, as given (../ and all), is collab's or another
/// member's: in the data `data`, past the member's own tree `own`; as
/// written, or as the file system has it, so a symlink in its own tree to
/// past it (`ln -s ../.. up`) does not open the rest. Each
/// starts from `at` as given: after a symlink, its ../ is the file
/// system's. A path whose links this cannot follow (a loop)
/// is shut when it is in the data as written.
fn shut(data: &Path, own: Option<&Path>, at: &Path) -> bool {
    let shut_in = |at: &Path, data: &Path, own: Option<&Path>| under(at, data) && !own.is_some_and(|o| under(at, o));
    let written = lexical(at);
    if shut_in(&written, data, own) || mcp_settings_path(&written) {
        return true;
    }
    match real(at, 0) {
        Some(r) => shut_in(&r, &real(data, 0).unwrap_or_else(|| data.to_path_buf()), own.and_then(|o| real(o, 0)).as_deref()) || mcp_settings_path(&r),
        None => under(&written, data),
    }
}

/// Whether an edit is both written under `tree` and stays there after links.
pub(crate) fn in_tree(tree: &Path, at: &Path) -> bool {
    under(&lexical(at), &lexical(tree)) && real(at, 0).zip(real(tree, 0)).is_some_and(|(at, tree)| under(&at, &tree))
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
/// with a variable this cannot tell. On Windows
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
        let value = vars.iter().rev().find(|(n, _)| n == var).map(|(_, v)| v.clone()).or_else(|| {
            if homes(var) {
                home()
            } else if var == "COLLAB_HOME" {
                std::env::var(var).ok()
            } else {
                None
            }
        })?;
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
    let hint = |at: &Path| if person_file(data, at) { ASK_HINT } else { "" };
    let refused = |t: &str, at: &Path| {
        format!(
            "this writes {t} with a shell redirect or tee. Change files with your Edit or Write tool (apply_patch on Codex): each change then stays one \
             exact, reviewable edit. Writing to /dev/null or outside your worktree (/tmp) is fine{}",
            hint(at)
        )
    };
    let words = shell_words(command);
    for cmd in words.split(|w| matches!(w, Word::Op(op) if starts(op))) {
        for (i, w) in cmd.iter().enumerate() {
            if let (Word::Op(op), Some(Word::Text(t, _))) = (w, cmd.get(i + 1))
                && matches!(op.as_str(), "<" | ">" | ">>" | ">|" | "&>" | "&>>")
                && let Some(a) = at(&here, t, &vars)
            {
                if let Some(settings) = private_settings(data, &a) {
                    return Some(settings.message(false));
                }
                if op != "<" && ours(&a) {
                    return Some(refused(t, &a));
                }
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
        let read_only = reads(name, rest);
        if (matches!(name, "cd" | "cp" | "dd" | "tar" | "zip") || (read_only && !matches!(name, "cargo" | "git" | "echo" | "printf")))
            && let Some(settings) = rest
                .iter()
                .copied()
                .flat_map(paths)
                .filter(|t| !t.starts_with('-'))
                .filter_map(|t| at(&here, t, &vars))
                .find_map(|p| private_settings(data, &p))
        {
            return Some(settings.message(false));
        }
        let effect = read_option(name, prefix, rest).or_else(|| {
            (name == "git").then(|| vars.iter().find(|(key, _)| git_override(key))).flatten().map(|(key, _)| (key.as_str(), "can change how Git runs"))
        });
        match name {
            // a cd with no directory goes home; cd - goes where this cannot tell
            "cd" => here = rest.first().map_or(home.map(Path::to_path_buf), |t| if t.starts_with('-') { None } else { at(&here, t, &vars) }),
            "tee" => {
                for t in rest.iter().filter(|t| !t.starts_with('-')) {
                    if let Some(a) = at(&here, t, &vars) {
                        if let Some(settings) = private_settings(data, &a) {
                            return Some(settings.message(true));
                        }
                        if ours(&a) {
                            return Some(refused(t, &a));
                        }
                    }
                }
            }
            // PowerShell's own writers (Set-Content, Out-File), as tee is
            _ if ps_writer(name) => {
                if let Some(t) = ps_written(rest)
                    && let Some(a) = at(&here, t, &vars)
                {
                    if let Some(settings) = private_settings(data, &a) {
                        return Some(settings.message(true));
                    }
                    if ours(&a) {
                        return Some(refused(t, &a));
                    }
                }
            }
            // a copy reads its sources: only where it writes counts
            "cp" => {
                if let Some(t) = copied_to(rest)
                    && let Some(a) = at(&here, t, &vars)
                    && shut(&a)
                {
                    return Some(format!(
                        "this cp writes {}, which is collab's, not yours to change: post what should change in it, or ask the person{}",
                        lexical(&a).display(),
                        hint(&a)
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
            // a cd there, runs only if it reads:
            // rm, ln, dd of=, git -C ../alice reset; so does one that names
            // what holds the data (rm -rf ~/.collab, ~)
            _ if (effect.is_some() || !read_only) && !built(first) => {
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
                    if let Some((option, reason)) = effect {
                        return Some(format!("{name} {option} is not a read: it {reason}. Only reads can reach {}", lexical(&a).display()));
                    }
                    return Some(format!(
                        "this {name} reaches {}, which is collab's, not yours to change: there only a read runs (cat, ls, grep, \
                         sed -n, head, diff, find, git log/show/diff/status, cargo build/test). Post what should change in it, or \
                         ask the person{}",
                        lexical(&a).display(),
                        hint(&a)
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
            matches!(cargo_sub(rest), Some("build" | "b" | "check" | "c" | "test" | "t" | "clippy" | "run" | "r" | "bench" | "doc" | "tree" | "metadata"))
                || (cargo_sub(rest) == Some("fmt") && rest.contains(&"--check"))
        }
        "git" => git_reads(rest),
        // PowerShell's own readers, in any letter case
        _ => ["get-content", "get-childitem", "get-item", "select-string", "test-path", "resolve-path", "select-object", "measure-object"]
            .iter()
            .any(|r| name.eq_ignore_ascii_case(r)),
    }
}

fn cargo_sub<'a>(rest: &[&'a str]) -> Option<&'a str> {
    rest.iter().copied().find(|a| !a.starts_with(['-', '+']))
}

fn git_override(key: &str) -> bool {
    key.starts_with("GIT_CONFIG") || matches!(key, "GIT_EXTERNAL_DIFF" | "GIT_PAGER" | "GIT_EXEC_PATH")
}

/// A command option that is not safe to treat as a read.
fn read_option<'a>(name: &str, prefix: &[&'a str], rest: &'a [&'a str]) -> Option<(&'a str, &'static str)> {
    if name == "git" {
        if let Some(key) = prefix.iter().filter_map(|a| a.split_once('=')).map(|(key, _)| key).find(|key| git_override(key)) {
            return Some((key, "can change how Git runs"));
        }
        let (sub, rest) = match git_parts(rest) {
            Ok(parts) => parts,
            Err(option) => return Some((option, "is not an approved Git global option")),
        };
        return rest.iter().copied().take_while(|a| *a != "--").find_map(|a| {
            let flag = a.split_once('=').map_or(a, |(k, _)| k);
            if git_flag(flag, "--output") {
                Some((flag, "can write a file"))
            } else if ["--ext-diff", "--textconv", "--show-signature", "--filters", "--edit-description"].into_iter().any(|option| git_flag(flag, option))
                || (sub == "grep" && (git_flag(flag, "--open-files-in-pager") || short_has(flag, 'O')))
            {
                Some((flag, "can run another program"))
            } else {
                None
            }
        });
    }
    rest.iter()
        .copied()
        .take_while(|a| *a != "--")
        .find_map(|a| {
            let flag = a.split_once('=').map_or(a, |(k, _)| k);
            let reason = match name {
                "rg" if matches!(flag, "--pre" | "--pre-glob" | "--hostname-bin" | "--search-zip") || short_has(flag, 'z') => "can run another program",
                "xxd" if flag.starts_with("-r") => "can write a file",
                "tree" if short_has(flag, 'o') => "can write a file",
                "less" if short_has(flag, 'o') || short_has(flag, 'O') || matches!(flag, "--log-file" | "--LOG-FILE" | "--save-marks") => "can write a file",
                "file" if matches!(flag, "--compile" | "--uncompress" | "--uncompress-noreport") || ['C', 'z', 'Z'].into_iter().any(|c| short_has(flag, c)) => {
                    "can write a file or run another program"
                }
                "diff" if flag == "--paginate" || short_has(flag, 'l') => "can run another program",
                "sort" if flag == "--compress-program" => "can run another program",
                "awk" | "gawk" | "mawk"
                    if ["--file", "--include", "--exec", "--load", "-W"].iter().any(|option| flag.starts_with(option))
                        || ['f', 'i', 'E', 'l'].into_iter().any(|c| short_has(flag, c)) =>
                {
                    "can load code"
                }
                "bat" | "batcat" if matches!(flag, "cache" | "--pager") => "can write a file or run another program",
                _ => return None,
            };
            Some((flag, reason))
        })
        .or_else(|| (name == "xxd").then(|| xxd_output(rest)).flatten().map(|output| (output, "names an output file")))
}

/// xxd permits one input file and a second, optional output file.
fn xxd_output<'a>(args: &[&'a str]) -> Option<&'a str> {
    let mut args = args.iter().copied();
    let mut input = false;
    let mut options = true;
    while let Some(a) = args.next() {
        if options && a == "--" {
            options = false;
        } else if options && a.starts_with('-') && a != "-" {
            if matches!(a, "-c" | "-cols" | "-g" | "-groupsize" | "-l" | "-len" | "-o" | "-offset" | "-s" | "-seek" | "-R") {
                args.next();
            }
        } else if input {
            return Some(a);
        } else {
            input = true;
        }
    }
    None
}

fn git_flag(flag: &str, option: &str) -> bool {
    flag.len() > 2 && flag.starts_with("--") && option.starts_with(flag)
}

fn short_has(flag: &str, c: char) -> bool {
    flag.strip_prefix('-').is_some_and(|a| !a.starts_with('-') && a.contains(c))
}

/// Git's subcommand and args, after known read-safe global options.
fn git_parts<'a>(mut args: &'a [&'a str]) -> Result<(&'a str, &'a [&'a str]), &'a str> {
    while let Some((&a, rest)) = args.split_first() {
        args = match a {
            "-C" => rest.get(1..).ok_or(a)?,
            "--no-pager" | "-P" | "--no-optional-locks" | "--literal-pathspecs" => rest,
            _ if a.starts_with('-') => return Err(a.split_once('=').map_or(a, |(key, _)| key)),
            _ => return Ok((a, rest)),
        };
    }
    Ok(("", &[]))
}

/// Whether git's `args`, past its own options (-C dir), only read.
fn git_reads(args: &[&str]) -> bool {
    let Ok((sub, rest)) = git_parts(args) else { return false };
    let mut it = rest.iter().copied();
    match sub {
        "" => true,
        "log" | "show" | "diff" | "status" | "blame" | "rev-parse" | "rev-list" | "ls-files" | "ls-tree" | "cat-file" | "grep" | "shortlog" | "describe"
        | "merge-base" => true,
        // a listing: a bare name makes a branch, unless --list (or a
        // filter) makes it a pattern
        "branch" => {
            let rest: Vec<&str> = it.collect();
            let listed = rest.iter().any(|f| matches!(*f, "-l" | "--list" | "--contains" | "--no-contains" | "--merged" | "--no-merged" | "--points-at"));
            !rest.iter().any(|f| {
                ['d', 'D', 'm', 'M', 'c', 'C', 'f', 'u'].into_iter().any(|c| short_has(f, c))
                    || ["--delete", "--move", "--copy", "--force", "--set-upstream-to", "--unset-upstream"]
                        .into_iter()
                        .any(|option| git_flag(f.split_once('=').map_or(f, |(key, _)| key), option))
                    || (!listed && !f.starts_with('-'))
            })
        }
        "worktree" => it.next() == Some("list"),
        "stash" => matches!(it.next(), Some("list" | "show")),
        _ => false,
    }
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

/// The hook's reason when it asks the person about an edit of a file of
/// theirs (`asked`), the rule's refusal after it: Claude Code passes it on
/// in the request's `decision_reason`, and collab shows it on the card.
pub(crate) const RULE_ASK: &str = "collab asks the person: ";

/// The hook: Claude Code's PreToolUse event in, a refusal out when a rule
/// is broken, a file of collab's is edited by member `name`, or `name`
/// makes the call it loops on once more; nothing (the
/// call goes on) otherwise, also when the rules or the event cannot be
/// read: a rule never stops the work by failing. A Move Lines call that
/// passes is asked of collab, which answers it as the member's mode says
/// and keeps the answer for that one call (`move_lines::grant`); with no
/// answer kept, the server refuses the call. An edit of a file of the
/// person's is asked of the person in a main turn out of plan mode, and
/// refused as before in a subagent or in plan mode.
pub fn hook(data: &Path, name: Option<&str>, event: &str) -> Option<String> {
    let e: serde_json::Value = serde_json::from_str(event).ok()?;
    let tool = e["tool_name"].as_str()?;
    let cwd = Path::new(e["cwd"].as_str().unwrap_or(""));
    let moving = tool == "mcp__collab__move_lines";
    let refused = moving.then(|| move_refusal(&e)).flatten().map(|m| Verdict::Deny(m.to_owned()));
    let main_turn = e["permission_mode"] != "plan" && e["agent_id"].is_null() && e["agent_type"].is_null();
    let (decision, reason) = match refused.or_else(|| verdict(data, name, tool, &e["tool_input"], cwd, false, false)) {
        Some(Verdict::Ask(why)) if main_turn => ("ask", format!("{RULE_ASK}collab's rule: {why}")),
        Some(Verdict::Deny(message) | Verdict::Ask(message)) => ("deny", format!("collab's rule: {message}")),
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
    match verdict(data, name, original_tool, input, cwd, codex, ps)? {
        Verdict::Deny(message) => Some(message),
        Verdict::Ask(_) => None,
    }
}

/// What collab's rules say of a call: refused, or asked of the person
/// with the rule's refusal (`asked`).
pub(crate) enum Verdict {
    Deny(String),
    Ask(String),
}

/// The verdict on member `name`'s call, decided once: `refusal` and `hook`
/// both take it, so an edit that is asked is never also let through.
pub(crate) fn verdict(data: &Path, name: Option<&str>, original_tool: &str, input: &serde_json::Value, cwd: &Path, codex: bool, ps: bool) -> Option<Verdict> {
    let effective = input["workdir"].as_str().map(|dir| resolve(cwd, dir));
    verdict_at(data, name, original_tool, input, effective.as_deref().unwrap_or(cwd), codex, ps)
}

/// Check at the effective working directory without resolving `workdir`
/// again or changing the original input.
pub(crate) fn verdict_at(
    data: &Path,
    name: Option<&str>,
    original_tool: &str,
    input: &serde_json::Value,
    cwd: &Path,
    codex: bool,
    ps: bool,
) -> Option<Verdict> {
    let tool_input = input;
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
    // a Claude Code member's edit of a file of the person's is asked
    // (`asked`), not refused here; a Codex member's patch cannot reach it
    let asks = (!codex).then(|| asked(data, name, cwd, tool, input)).flatten();
    let message = asks
        .is_none()
        .then(|| closed(data, name, cwd, tool, input))
        .flatten()
        .or_else(|| match (tool, input["command"].as_str()) {
            ("Bash", Some(c)) if !cwd.as_os_str().is_empty() => redirected(data, name, cwd, crate::platform::paths::account_home().as_deref(), c),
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
        });
    let Some(message) = message else { return asks.map(Verdict::Ask) };
    // each harness is named only its own edit tool: codex's events carry a
    // turn_id, Claude Code's none; the group's own rules
    // name Edit or Write alone
    Some(Verdict::Deny(match codex {
        true => message
            .replace(ASK_HINT, "")
            .replace("your Edit or Write tool (apply_patch on Codex)", "your apply_patch tool")
            .replace("your Edit or Write tool", "your apply_patch tool"),
        false => message.replace(" (apply_patch on Codex)", ""),
    }))
}

#[cfg(test)]
mod tests;
