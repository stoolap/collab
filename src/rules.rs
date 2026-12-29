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
//!
//! What collab checks itself guards against a member's mistake and its
//! shortcut (sed -i for an edit, a redirect into collab's files), not
//! against a member set on getting past it: a script in /tmp can do what
//! no command line shows. Collab's credentials are the one line held in
//! every mode (`paths::credentials`): no member call reads one by its path,
//! a glob, or a recursive read of a directory above it. The Read and Grep
//! tools follow a link to one; a shell command is judged by the words it
//! shows, so a link made before is not seen there, and `ln` to one is
//! refused.

use std::path::{Path, PathBuf};

pub(crate) mod class;
mod loop_guard;
mod paths;
pub(crate) mod permit;
pub mod refusals;
mod shell;
mod shell_compare;

use loop_guard::looped;
pub use loop_guard::{LOOP, call_key, keep_loop};
pub use paths::asked;
use paths::{
    ASK_HINT, CREDENTIAL_NAMES, CREDENTIALS, HOLDS_CREDENTIALS, closed, collab_name, credential, credential_glob, credentials, lexical, mcp_settings_message,
    own_tree, patched, person_file, private_settings, resolve, shut, under,
};
pub(crate) use paths::{CodeReads, code_worktree, in_tree};
use shell::{Dollar, command_slice, dollars, read_group, shell_words_with_patches, shell_words_with_stdin, simple_group_source, starts};
pub(crate) use shell::{Word, argv_words, command_words, direct_lock, literal_argv, shell_words, starts as starts_shell_command, substitutions};

use crate::platform::git::{branch, branch_member};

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

/// Why a member gets no pairing code, from the hook, the shell or the socket.
pub(crate) const PAIRING: &str = "Only the person can get a pairing code: it lets a browser act as them. Ask them to open the page.";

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
    let may_lock = command.contains("lock") || command.contains("verify");
    let mut locked_shell = None;
    for (i, w) in words.iter().enumerate() {
        match w {
            Word::Op(op) => {
                start = starts(op);
                if start {
                    shell = false;
                    locked_shell = None;
                }
                out.push_str(op);
            }
            Word::Text(t, quoted) => {
                if start {
                    shell = script_runner(t);
                    if may_lock {
                        let end = words[i..].iter().position(|w| matches!(w, Word::Op(op) if starts(op))).map_or(words.len(), |n| i + n);
                        let args = texts(&words[i..end]);
                        let first = command_at(&args);
                        locked_shell = lock_command_at(&args, first).ok().filter(|&at| at > first && script_runner(args[at])).map(|at| args[at]);
                    }
                }
                start = false;
                shell |= locked_shell.is_some_and(|runner| std::ptr::eq(runner, t.as_str()));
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

fn script_runner(word: &str) -> bool {
    matches!(program(word), "bash" | "sh" | "zsh" | "dash" | "eval")
}

/// A command's program as written, without its directory or `.exe`.
fn program(word: &str) -> &str {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    name.strip_suffix(".exe").unwrap_or(name)
}

/// One local code question, with no shell expansion or second command.
pub(crate) fn direct_code_question(command: &str) -> bool {
    literal_argv(command).is_some_and(|argv| matches!(&argv[..], [exe, code, _, ..] if exe == "collab" && code == "code"))
}

/// Whether a shell command may run without a prompt in default mode.
/// Plan mode and the worktree rule have separate exceptions.
#[cfg(test)]
fn reads_only(command: &str) -> bool {
    read_exception(command, "default").is_none()
}

/// Why a command cannot run without write permission in the current mode.
pub(crate) fn read_exception(command: &str, mode: &str) -> Option<String> {
    let not_read = || "only a command that reads can run".to_owned();
    let comparison;
    let command = if command.contains("$(") {
        comparison = cfg!(unix).then(|| shell_compare::git_revision(command)).flatten();
        let Some(plain) = comparison.as_deref() else {
            return Some("only a command that reads can run. Run the inner command separately and write its result as plain text".into());
        };
        plain
    } else {
        command
    };
    // sed -i and the like `reads` leaves to `runs`
    if ["`", "<(", ">("].iter().any(|s| command.contains(s)) || runs(command, 0).is_some() {
        return Some(not_read());
    }
    let words = shell_words(command);
    let (mut git_setting, mut cargo_setting) = (None, None);
    let mut lock_setting = false;
    let lock_override = |key| matches!(key, "COLLAB_HOME" | "HOME") || loads_code(key);
    for cmd in words.split(|w| matches!(w, Word::Op(op) if starts(op))) {
        let to_file = cmd.iter().enumerate().any(|(i, w)| {
            matches!(w, Word::Op(op) if matches!(op.as_str(), ">" | ">>" | ">|" | "&>" | "&>>" | ">&"))
                && !matches!(cmd.get(i + 1), Some(Word::Text(t, _)) if t == "/dev/null")
        });
        if to_file {
            return Some(not_read());
        }
        let args = texts(cmd);
        if split_env(&args).is_some() {
            return Some("env -S is not a read: it runs its string as a command".into());
        }
        let start = command_at(&args);
        // PATH=tools cat, LD_PRELOAD=x ls: no read, set before it or alone
        if let Some(key) = args[..start].iter().filter_map(|a| a.split_once('=')).map(|(key, _)| key).find(|key| loads_code(key)) {
            return Some(match key {
                "PATH" => "PATH changes which program runs: this is not a read".into(),
                _ => format!("{key} can load other code into the program: this is not a read"),
            });
        }
        let Some(first) = args.get(start) else {
            let keys = || args.iter().filter_map(|a| a.split_once('=')).map(|(key, _)| key);
            git_setting = git_setting.or_else(|| keys().find(|key| read_override("git", key)));
            cargo_setting = cargo_setting.or_else(|| keys().find(|key| read_override("cargo", key)));
            lock_setting |= keys().any(lock_override);
            continue;
        };
        let at = match lock_command_at(&args, start) {
            Ok(at) => at,
            Err(why) => return Some(why.into()),
        };
        if at != start
            && (*first != "collab" || args[at] == "cd" || lock_setting || args[..at].iter().any(|a| a.split_once('=').is_some_and(|(k, _)| lock_override(k))))
        {
            return Some(not_read());
        }
        let name = program(args[at]);
        let rest = &args[at + 1..];
        let setting = match name {
            "git" => git_setting,
            "cargo" => cargo_setting,
            _ => None,
        };
        if let Some((option, reason)) = read_option(name, &args[..at], rest).or_else(|| setting.map(|key| (key, "can change how the program runs"))) {
            return Some(format!("{name} {option} is not a read: it {reason}"));
        }
        // The project's test runner needs no prompt after planning. Do not
        // grant it the worktree rule's separate comparison-build exception.
        let nextest = name == "cargo" && matches!(rest, ["nextest", "run" | "list", ..]);
        if name != "cd" && !(nextest && matches!(mode, "default" | "acceptEdits" | "plan")) && !reads(name, rest) {
            return Some(if mode == "plan" { format!("this `{name}` command is not a read") } else { not_read() });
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
    runs_in(command, depth, false)
}

/// `runs`, where `placed` says that `writes` judged each in-place edit by
/// where its files are; only find's are left.
fn runs_in(command: &str, depth: u32, placed: bool) -> Option<String> {
    let words = shell_words(command);
    // a program named by a variable set before (s=sed; $s -i) is that one
    let mut vars: Vec<(&str, &str)> = Vec::new();
    words.split(|w| matches!(w, Word::Op(op) if starts(op))).find_map(|cmd| {
        // arithmetic is a word, but runs the substitutions in it
        let mut inside = cmd.iter().filter_map(|w| match w {
            Word::Text(t, false) if t.contains("$((") => Some(substitutions(t)),
            _ => None,
        });
        if depth < 3
            && let Some(why) = inside.find_map(|bodies| bodies.into_iter().find_map(|body| runs_in(body, depth + 1, placed)))
        {
            return Some(why);
        }
        let mut args = texts(cmd);
        if let Some(inner) = split_env(&args).filter(|_| depth < 3) {
            return runs_in(&inner, depth + 1, placed);
        }
        // `do sed -i`, `then git stash pop`
        args.drain(..args.len() - past_keywords(&args).len());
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
        ran(&args, depth, placed)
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
fn waits(command: &str, inherited_stdin: bool) -> Option<String> {
    let words = shell_words_with_stdin(command);
    let mut from = 0;
    (0..=words.len()).find_map(|i| {
        if matches!(words.get(i), Some(Word::Text(..))) || matches!(words.get(i), Some(Word::Op(op)) if !starts(op)) {
            return None;
        }
        let (cmd, piped) = (&words[from..i], matches!(from.checked_sub(1).map(|p| &words[p]), Some(Word::Op(op)) if op == "|"));
        from = i + 1;
        // The last stdin redirect takes precedence over the pipe or parent shell.
        let fed = cmd
            .iter()
            .rev()
            .find_map(|w| match w {
                Word::Op(op) if op.starts_with('<') => Some(matches!(op.as_str(), "<" | "<<" | "<<-" | "<<<")),
                _ => None,
            })
            .unwrap_or(piped || inherited_stdin);
        let args = texts(cmd);
        let at = lock_command_at(&args, command_at(&args)).ok()?;
        let (first, rest) = args.get(at..)?.split_first()?;
        let name = program(first);
        let shell = matches!(name, "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish");
        let (interactive, run) = if shell { shell_wait_flags(rest) } else { (false, None) };
        let typed = shell || matches!(name, "python" | "python3" | "node" | "perl" | "ruby" | "ed" | "ex");
        let flags = rest.iter().take_while(|a| a.starts_with('-')).count();
        // Explicit interactive mode is not made safe by a finite input source.
        let kept = match name {
            _ if shell => interactive,
            "node" if rest[..flags].iter().any(|a| *a == "--interactive" || a.starts_with("--interactive=")) => true,
            "python" | "python3" | "node" => rest[..flags].iter().any(|a| short_flags(a).any(|f| f == 'i')),
            _ => false,
        };
        if !kept && let Some(run) = run {
            return waits(run, fed);
        }
        // python's -VV is its version with the build: no other program's flag
        let python = matches!(name, "python" | "python3");
        // python's -c'…' and -mpip bring their code joined to the flag
        let code = python && rest[..flags].iter().any(|a| short_flags(a).any(|f| matches!(f, 'c' | 'm')));
        let node_mode = name == "node" && node_exits_without_input(rest);
        let bare =
            flags == rest.len() && !code && !node_mode && !rest.iter().any(|a| matches!(*a, "--version" | "--help" | "-V" | "-v") || (python && *a == "-VV"));
        // A line editor reads commands from stdin even when it has a file argument.
        (typed && (kept || (!fed && (bare || matches!(name, "ed" | "ex"))))).then(|| {
            format!("Do not leave {name} open to type into: no rule sees what is typed into a running command. Run each command as a call of its own.")
        })
    })
}

/// Read shell options, not the script's arguments. Some options take a value.
fn shell_wait_flags<'a>(rest: &[&'a str]) -> (bool, Option<&'a str>) {
    let mut args = rest.iter().copied();
    let (mut interactive, mut command) = (false, false);
    while let Some(arg) = args.next() {
        match arg {
            "-" | "--" => break,
            "--rcfile" | "--init-file" => {
                args.next();
            }
            _ if arg.starts_with("--") => continue,
            _ => {
                let Some(short) = arg.strip_prefix(['-', '+']) else { return (interactive, command.then_some(arg)) };
                for flag in short.chars() {
                    match flag {
                        'i' => interactive = arg.starts_with('-'),
                        'c' => command = true,
                        'o' | 'O' => {
                            args.next();
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    (interactive, if command { args.next() } else { None })
}

fn node_exits_without_input(args: &[&str]) -> bool {
    // Only recognize a leading mode flag: a later flag-shaped word can be
    // an operand of another option, or follow `--`.
    let Some((&first, rest)) = args.split_first() else { return false };
    !rest.iter().any(|a| a.starts_with("--watch") || *a == "--no-test" || a.starts_with("--no-test="))
        && (matches!(first, "--test" | "-h" | "--v8-options" | "--completion-bash")
            || first.split_once('=').is_some_and(|(mode, value)| matches!(mode, "--eval" | "--run") && !value.is_empty()))
}

/// The short flags of a cluster such as python's `-Ic'print(1)'`, to the
/// first that takes the rest as its value (-c, -m, -W, -X) and with it:
/// `I`, `c`. None for a long option or a word that is no flag.
fn short_flags(word: &str) -> impl Iterator<Item = char> + '_ {
    let mut valued = false;
    word.strip_prefix('-').filter(|r| !r.starts_with('-')).unwrap_or_default().chars().take_while(move |f| {
        let more = !valued;
        valued = matches!(f, 'c' | 'm' | 'W' | 'X');
        more
    })
}

/// A command's words without redirections or their targets.
fn texts(cmd: &[Word]) -> Vec<&str> {
    cmd.iter()
        .enumerate()
        .filter_map(|(i, w)| match w {
            Word::Text(t, _) if !matches!(i.checked_sub(1).map(|p| &cmd[p]), Some(Word::Op(op)) if !starts(op)) => Some(t.as_str()),
            _ => None,
        })
        .collect()
}

/// Why one command, its words `args`, is refused for what it runs.
fn ran(args: &[&str], depth: u32, placed: bool) -> Option<String> {
    let at = match lock_command_at(args, command_at(args)) {
        Ok(at) => at,
        Err(why) => return Some(why.into()),
    };
    let (first, rest) = args.get(at..)?.split_first()?;
    let name = program(first);
    let in_place = match name {
        // a scratch file in /tmp is no change to review
        "sed" | "gsed" | "perl" | "ruby" => {
            !placed && edited(name, rest).is_some_and(|files| files.is_empty() || !files.iter().all(|f| Path::new(f).is_absolute() && scratch_path(f)))
        }
        "awk" | "gawk" => rest.windows(2).any(|w| w == ["-i", "inplace"]) || rest.iter().any(|a| matches!(*a, "-iinplace" | "--include=inplace")),
        "bash" | "sh" | "zsh" | "dash" | "eval" if depth < 3 => return inner(name, rest).and_then(|c| runs_in(&c, depth + 1, placed)),
        "find" if depth < 3 => return found_runs(rest).into_iter().find_map(|cmd| ran(cmd, depth + 1, false)),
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
        "collab" if matches!(rest, ["mcp-server", "add" | "remove" | "enable" | "disable", ..]) => {
            return Some(mcp_settings_message());
        }
        "collab" if matches!(rest, ["web", "remote", ..]) => return Some(PAIRING.into()),
        "collab" if matches!(rest, ["main-flow", _, ..]) => {
            return Some("Only the user can change the main flow. Ask them to run `collab main-flow` in their terminal.".into());
        }
        _ => false,
    };
    in_place.then(|| in_place_refusal(name))
}

fn in_place_refusal(name: &str) -> String {
    format!("Change files with your Edit or Write tool (apply_patch on Codex), not {name} in place: each change then stays one exact, reviewable edit.")
}

/// Where in a command's words `args` its program is: past what only runs
/// it, a group's { or !, VAR=x, sudo, env, and their flags and their
/// flags' numbers or {} (timeout 10, nice -n 5, xargs -I {}).
fn command_at(args: &[&str]) -> usize {
    let mut at = 0;
    let mut prefixed = false;
    // taskset's first word past its options is the mask or CPU list,
    // also when a substitution gives it: `taskset -c "$(cat …/cpus)" ls`
    let mut mask = false;
    while let Some(w) = args.get(at) {
        if mask && !w.starts_with('-') {
            mask = false;
            at += 1;
            continue;
        }
        let name = program(w);
        mask |= name == "taskset";
        if name == "command" && args.get(at + 1).is_some_and(|flag| matches!(*flag, "-v" | "-V")) {
            break;
        }
        if name == "time" {
            let Some(n) = timed_command(&args[at + 1..]) else { break };
            at += n + 1;
            continue;
        }
        let prefix = matches!(name, "sudo" | "command" | "env" | "nice" | "nohup" | "timeout" | "exec" | "xargs" | "busybox" | "taskset");
        let numeric = w.starts_with(|c: char| c.is_ascii_digit());
        if !(prefix || matches!(*w, "{" | "!") || (w.contains('=') && !w.starts_with('-')) || (prefixed && (w.starts_with('-') || numeric || *w == "{}"))) {
            break;
        }
        prefixed |= prefix;
        at += 1;
    }
    at
}

/// The executable passed to `collab lock` or `collab verify`, also to one
/// in the other. The CLI takes argv, not shell source: do not interpret its
/// command word as an assignment or keyword.
fn lock_command_at(args: &[&str], mut at: usize) -> Result<usize, &'static str> {
    use crate::names::{LOCK_NAME_ERROR, valid_lock_name};
    while let [tool, wrapper @ ("lock" | "verify"), tail @ ..] = &args[at..] {
        if program(tool) != "collab" || matches!(tail, [] | ["--help" | "-h"]) {
            break;
        }
        let verify = *wrapper == "verify";
        let (words, command) = match tail {
            ["--", command, ..] if verify => (3, command),
            ["--task", _, "--", command, ..] if verify => (5, command),
            _ if verify => return Err(crate::names::VERIFY_USAGE),
            [name, "--", command, ..] if valid_lock_name(name) => (4, command),
            [_, "--", _, ..] => return Err(LOCK_NAME_ERROR),
            _ => return Err("Use collab lock NAME -- COMMAND [ARGS ...]."),
        };
        let literal = if verify {
            "Write the command after collab verify -- as a literal executable name."
        } else {
            "Write the command after collab lock -- as a literal executable name."
        };
        if command.is_empty() || !command.bytes().all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b)) {
            return Err(literal);
        }
        at += words;
        at += command_at(&args[at..]);
        if at == args.len() {
            return Err(literal);
        }
    }
    Ok(at)
}

/// The words GNU time consumes before the command it measures. Output
/// options can write, so leave that call to the normal protected-path rule.
fn timed_command(mut args: &[&str]) -> Option<usize> {
    let len = args.len();
    while let Some((&arg, rest)) = args.split_first() {
        args = match arg {
            "-f" | "--format" => rest.get(1..)?,
            "-p" | "--portability" | "-v" | "--verbose" | "-q" | "--quiet" => rest,
            "--" => return Some(len - rest.len()),
            a if a.starts_with("--format=") || a.starts_with("-f") => rest,
            a if a.starts_with('-') => return None,
            _ => return Some(len - args.len()),
        };
    }
    None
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

/// The files program `name` with words `rest` edits in place; None when it
/// edits none. No files when this cannot tell: none is named, or sed's
/// script comes from a file, runs a command or writes another file, or a
/// backup goes to another directory (`-i/dir/*`).
fn edited<'a>(name: &str, rest: &[&'a str]) -> Option<Vec<&'a str>> {
    let suffix = |a: &&'a str| {
        a.strip_prefix("--in-place=").or_else(|| {
            let flags = a.strip_prefix('-').filter(|f| !f.starts_with('-'))?;
            let at = flags.find(['i', 'e', 'E', 'f', 'M', 'm', 'I'])?;
            flags[at..].strip_prefix('i')
        })
    };
    let elsewhere = || rest.iter().filter_map(suffix).any(|s| s.contains('/'));
    match name {
        "sed" | "gsed" if sed_in_place(rest) && elsewhere() => Some(Vec::new()),
        "perl" | "ruby" if switch_in_place(rest) && elsewhere() => Some(Vec::new()),
        "sed" | "gsed" if sed_in_place(rest) => {
            Some(if sed_runs(rest) || !sed_written(rest).is_empty() { Vec::new() } else { sed_words(rest).map_or_else(Vec::new, |(_, files)| files) })
        }
        "perl" | "ruby" if switch_in_place(rest) => Some(script_files(rest, "eEMmIr", "eE")),
        _ => None,
    }
}

/// The files a perl's or ruby's `args` name: the words past its script,
/// the first word that is no flag unless a flag in `script` gave it (-e).
/// A flag of `takes` at a cluster's end takes the next word.
fn script_files<'a>(args: &[&'a str], takes: &str, script: &str) -> Vec<&'a str> {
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
    files
}

fn literal_path(path: &str) -> bool {
    !path.is_empty() && !path.starts_with(['-', '~']) && !path.contains(['$', '`', '*', '?', '[', ']', '{', '}', '\n', '\r'])
}

fn literal_scratch_path(path: &str) -> bool {
    path.starts_with("/tmp/") && literal_path(path)
}

/// The directories `mkdir` makes, when its options are only -p, -v and
/// a mode: None for another option or no directory.
fn mkdir_dirs<'a>(args: &[&'a str]) -> Option<Vec<&'a str>> {
    let mut dirs = Vec::new();
    let mut words = args.iter();
    while let Some(&a) = words.next() {
        match a {
            "--" => dirs.extend(words.by_ref().copied()),
            "-m" | "--mode" => {
                words.next()?;
            }
            _ if a.starts_with("--mode=") || matches!(a, "--parents" | "--verbose") => {}
            _ if a.starts_with('-') => {
                let flags = &a[1..];
                let mode = flags.find('m');
                // -pm 700, -pm700: a mode ends the cluster
                if !flags[..mode.unwrap_or(flags.len())].chars().all(|c| matches!(c, 'p' | 'v')) || flags.is_empty() {
                    return None;
                }
                if mode.is_some_and(|m| m + 1 == flags.len()) {
                    words.next()?;
                }
            }
            _ => dirs.push(a),
        }
    }
    (!dirs.is_empty()).then_some(dirs)
}

fn scratch_path(path: &str) -> bool {
    if !literal_scratch_path(path) {
        return false;
    }
    let path = Path::new(path);
    let Some(root) = paths::real(Path::new("/tmp"), 0) else { return false };
    let Some(target) = paths::real(path, 0) else { return false };
    let in_worktree = |path: &Path, root: &Path| path.ancestors().take_while(|p| *p != root).any(|p| p.join(".git").exists());
    target != root && under(&target, &root) && !in_worktree(&target, &root) && !in_worktree(&lexical(path), Path::new("/tmp"))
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

/// Why member `name`'s Bash `command` at `cwd` is refused: it writes a file
/// in its worktree (or in collab's data `data`) with a redirect (`>`, `>>`,
/// `&>`, `>& file`) or `tee`, a change no Edit shows, as `sed -i` is. A
/// leading `~`, `$HOME` (`home`), `$PWD`, or a variable set earlier in the
/// command or in this process's environment is put in first. Writing to
/// /dev/null, outside the tree (/tmp) or to a path this cannot resolve goes
/// on, unless that path climbs (..) or names a file of collab's;
/// so does fd plumbing (`2>&1`) and what a heredoc's body, a quote or a
/// comment holds. A `cd` in the command moves where a relative path is.
/// What `bash -c` or `eval` runs is read too, and a `cp` or `mv` into
/// collab's data, past the member's own tree, is refused as an Edit there
/// is (`closed`).
type ShellVar<'a> = Option<&'a dyn Fn(&str) -> Option<String>>;

fn shell_write(data: &Path, name: Option<&str>, cwd: &Path, home: Option<&Path>, command: &str, env: ShellVar<'_>) -> Option<(String, Option<String>)> {
    let own = own_tree(data, name, cwd);
    let shell_home = env.and_then(|var| var("HOME").or_else(|| cfg!(windows).then(|| var("USERPROFILE")).flatten())).map(PathBuf::from);
    writes(data, own.as_deref(), cwd, shell_home.as_deref().or(home), Some(cwd.to_path_buf()), command, 0, env, None)
}

#[cfg(test)]
fn redirected(data: &Path, name: Option<&str>, cwd: &Path, home: Option<&Path>, command: &str) -> Option<String> {
    shell_write(data, name, cwd, home, command, None).map(|(reason, _)| reason)
}

/// Word `t` with a leading `~`, `$HOME`, `${HOME}` or `$NAME` put in, as
/// the shell would: a NAME set earlier in the command (`vars`, where
/// `$PWD` and `$OLDPWD` follow its cd, none when this cannot tell where;
/// before one, `$PWD` is `pwd`), else the one in this process's
/// environment. None when it starts with a variable this cannot tell. On
/// Windows `$USERPROFILE` is the home too, and Git Bash's /c/ is C:/.
fn expand(t: &str, vars: &[(String, Option<String>)], home: Option<&Path>, pwd: Option<&Path>, env: ShellVar<'_>) -> Option<String> {
    let home = || home.map(|h| h.to_string_lossy().into_owned());
    let t = if t == "~" || t.starts_with("~/") {
        format!("{}{}", home()?, &t[1..])
    } else if let Some(v) = t.strip_prefix('$') {
        let (var, rest) = match v.strip_prefix('{') {
            Some(b) => b.split_once('}')?,
            None => v.split_at(v.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(v.len())),
        };
        let homes = |var: &str| var == "HOME" || cfg!(windows) && var == "USERPROFILE";
        let value = match vars.iter().rev().find(|(n, _)| n == var) {
            Some((_, v)) => v.clone(),
            None if var == "PWD" => pwd.map(|p| p.to_string_lossy().into_owned()),
            None if var.is_empty() => None,
            None if env.is_some() => env.and_then(|get| get(var)),
            None if homes(var) => home(),
            None => std::env::var(var).ok(),
        }?;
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

/// The variables and the directory of a command that exported one. Only
/// the build rule reads them: to the other rules an export is unknown.
#[derive(Clone)]
struct Exported {
    vars: Vec<(String, Option<String>)>,
    here: Option<PathBuf>,
    names: Vec<String>,
}

impl Exported {
    /// What a command inside gets: the exported variables only.
    fn child(&self) -> Self {
        let vars = self.vars.iter().filter(|(name, _)| self.names.contains(name)).cloned().collect();
        Self { vars, here: self.here.clone(), names: self.names.clone() }
    }
}

/// `shell_write` for `command` run from `here`: none after a cd to where
/// this cannot tell ($dir, ~, -).
#[allow(clippy::too_many_arguments)]
fn writes(
    data: &Path,
    own: Option<&Path>,
    cwd: &Path,
    home: Option<&Path>,
    mut here: Option<PathBuf>,
    command: &str,
    depth: u32,
    env: ShellVar<'_>,
    mut exported: Option<Exported>,
) -> Option<(String, Option<String>)> {
    // the variables the command set so far (A=../../rules; rm $A), and
    // where its cd took $PWD and $OLDPWD; before one, $PWD is `here`
    let mut vars: Vec<(String, Option<String>)> = Vec::new();
    let shown = |here: &Option<PathBuf>| here.as_ref().map(|h| h.to_string_lossy().into_owned());
    let cred_paths = std::cell::OnceCell::new();
    let creds = || cred_paths.get_or_init(|| credentials(data));
    // whether `here` is in a place named as one of the credentials
    let credential_name = |part: &str| CREDENTIAL_NAMES.iter().any(|n| part.eq_ignore_ascii_case(n));
    let held = |here: &Option<PathBuf>| here.as_ref().is_some_and(|h| h.iter().any(|part| part.to_str().is_some_and(credential_name)));
    let mut inside = held(&here);
    // whether word `t` may name a credential, at no cost for most: its
    // name is one, a variable, ~ or a glob is put in first, or `here` is in one
    let named = |inside: bool, t: &str| {
        inside || t.starts_with('$') || t.starts_with('~') || t.contains('*') || t.contains('?') || t.contains('[') || t.split(['/', '\\']).any(credential_name)
    };
    // where `t` from `here` is, when it is a file this can tell
    let at = |here: &Option<PathBuf>, t: &str, vars: &[(String, Option<String>)]| {
        let t = expand(t, vars, home, here.as_deref(), env)?;
        if t.starts_with("/dev/") || t.starts_with(['~', '$', '`']) {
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
    let reaches = |here: &Option<PathBuf>, t: &str, vars: &[(String, Option<String>)], deep| match t.find(['*', '?', '[']) {
        None => at(here, t, vars).is_some_and(|p| credential(creds(), &p, deep)),
        Some(g) => {
            let cut = t[..g].rfind('/').map_or(0, |s| s + 1);
            at(here, &t[..cut], vars).is_some_and(|dir| credential_glob(creds(), &dir, &t[cut..], deep))
        }
    };
    // a write to where this cannot tell (a variable it cannot put in, a
    // $(…) or `…`, a relative path after a cd it cannot follow) is
    // refused only when it climbs (..) or names a file of collab's:
    // `> "$f.out"` and `rm $TMPDIR/x` go on
    let blind = |here: &Option<PathBuf>, t: &str, vars: &[(String, Option<String>)]| {
        let unknown = match t.chars().next() {
            Some('`') => true,
            Some('$') => expand(t, vars, home, here.as_deref(), env).is_none(),
            _ => here.is_none() && !t.starts_with('~') && !Path::new(t).is_absolute(),
        };
        unknown && t.split(['/', '\\']).any(|part| part == ".." || collab_name(part))
    };
    let unplaced = |step: usize, name: &str, t: &str| {
        format!("Command {step} ({name}) writes to {t}. Collab cannot resolve that path, and it can reach collab's files. Write the path without a variable.")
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
    // why a build set to go to `value` (by variable or option `key`) is
    // refused: it is outside what the person's build-dir names
    let misplaced = |step: usize, here: &Option<PathBuf>, key: &str, value: &str, vars: &[(String, Option<String>)]| {
        if !BUILD_PLACES.contains(&key) || value.is_empty() {
            return None;
        }
        let member = own?.file_name()?;
        let (base, root) = crate::platform::scratch::build_base(data)?.ok().zip(crate::platform::scratch::build_root(data)?.ok())?;
        let to = expand(value, vars, home, here.as_deref(), env)
            .filter(|v| !v.contains(['$', '`']))
            .map(PathBuf::from)
            .and_then(|v| if v.is_absolute() { Some(v) } else { here.as_ref().map(|h| h.join(v)) });
        if to.as_ref().is_some_and(|to| under(&lexical(to), &lexical(&base))) {
            return None;
        }
        // an unquoted $(…) is split off: only its $ is left here
        let value = if value.ends_with('$') { format!("{value}(…)") } else { value.to_owned() };
        let way = match to {
            Some(_) => {
                format!(". Remove it, or use a folder under {}. If that folder is short of space, post it in the group.", root.join(member).display())
            }
            None => ", and collab cannot resolve that path. Write the path without a variable.".into(),
        };
        Some(format!("Command {step} sets {key} to {value}. The person keeps builds under {}{way}", base.display()))
    };
    // the same for each place a command's words `args` set
    let misplaced_in = |step: usize, here: &Option<PathBuf>, args: &[&str], vars: &[(String, Option<String>)], exported: &Option<Exported>| {
        if !args.iter().any(|a| BUILD_PLACES.iter().any(|place| a.starts_with(place))) {
            return None;
        }
        let args = past_keywords(args);
        let at = lock_command_at(args, command_at(args)).ok()?;
        let (name, rest) = args.get(at..)?.split_first().map_or(("", &[][..]), |(first, rest)| (program(first), rest));
        let (here, mut known) = exported.as_ref().map_or_else(|| (here, vars.to_vec()), |e| (&e.here, e.vars.clone()));
        // the shell puts variables in the words first, and in the
        // assignments before them after that, one at a time
        let own = args[..at].iter().take_while(|a| a.contains('=') && !a.starts_with('-')).count();
        let words = args[own..at].iter().chain(if sets_variables(name) { rest } else { &[] }).filter_map(|a| a.split_once('='));
        let target = if name == "cargo" { option_value(rest, "--target-dir") } else { None };
        words.chain(target.map(|t| ("--target-dir", t))).find_map(|(key, value)| misplaced(step, here, key, value, &known)).or_else(|| {
            args[..own].iter().filter_map(|a| a.split_once('=')).find_map(|(key, value)| {
                let why = misplaced(step, here, key, value, &known);
                let value = expand(value, &known, home, here.as_deref(), env);
                known.push((key.to_owned(), value));
                why
            })
        })
    };
    let words = shell_words(command);
    let mut remaining = words.as_slice();
    let mut step = 0;
    // a subshell's cd and assignments end at its `)`: where it was, how
    // many vars there were, and `inside`, as each `(` found them
    let mut outer = Vec::new();
    let mut paren = None;
    // where the command's first cd surely went, the repositories it cloned
    // or made, and whether it made an archive of collab's main copy
    let mut started: Option<PathBuf> = None;
    let mut made: Vec<PathBuf> = Vec::new();
    let mut archived = false;
    // whether a variable was set to a value whose $ the shell keeps as text
    // (S='$T'), or in a way this does not follow (read S)
    let (mut kept, mut rebound) = (false, false);
    // read only for a $ in a word that a decision needs whole
    let dollars = std::cell::LazyCell::new(|| dollars(command));
    while !remaining.is_empty() {
        match paren.take() {
            Some("(") => outer.push((here.clone(), vars.len(), exported.clone(), inside)),
            Some(_) => {
                if let Some((h, n, e, i)) = outer.pop() {
                    (here, inside) = (h, i);
                    vars.truncate(n);
                    exported = e;
                }
            }
            None => {}
        }
        if (matches!(remaining.first(), Some(Word::Text(t, false)) if t == "for") || matches!(remaining.get(1), Some(Word::Op(op)) if op == "("))
            && simple_group_source(command)
        {
            let mut denied = None;
            let group = read_group(remaining, |args, var| {
                let Some((&name, rest)) = args.split_first() else { return false };
                let deep = recursive(name, rest);
                let safe_path = |arg: &str| {
                    if (!names_only(name) || deep) && (deep || named(inside, arg)) && reaches(&here, arg, &vars, deep) {
                        denied = Some(if deep && !reaches(&here, arg, &vars, false) {
                            format!("Command {} ({name}) reads {HOLDS_CREDENTIALS}", step + 1)
                        } else {
                            CREDENTIALS.into()
                        });
                        return false;
                    }
                    at(&here, arg, &vars).is_none_or(|path| private_settings(data, &path).is_none())
                };
                compound_read(args, var, safe_path)
            });
            if let Some(why) = denied {
                return Some((why, None));
            }
            if group.is_some() {
                break;
            }
        }
        let n = remaining.iter().position(|w| matches!(w, Word::Op(op) if starts(op))).unwrap_or(remaining.len());
        let cmd = &remaining[..n];
        paren = match remaining.get(n) {
            Some(Word::Op(op)) if op == "(" || op == ")" => Some(op.as_str()),
            _ => None,
        };
        let after = &remaining[n..];
        remaining = &remaining[(n + 1).min(remaining.len())..];
        let source = || {
            (cmd.len() != words.len() && (command.len() > refusals::SAMPLE || depth > 0)).then(|| command_slice(command, words.len() - after.len()).to_owned())
        };
        let deny = |reason| Some((reason, source()));
        // a substitution's command runs first, from where this one runs;
        // a bare $(…) is already split into commands of its own; past the
        // depth limit a substitution is refused, as this cannot check it
        if command.contains('`') || command.contains("$(") {
            for body in substitutions(command_slice(command, words.len() - after.len())) {
                if depth >= 3 {
                    return deny(format!(
                        "Command {} holds a command substitution nested too deep to check. Run the inner command in a separate call.",
                        step + 1
                    ));
                }
                if let Some((reason, focus)) = writes(data, own, cwd, home, here.clone(), body, depth + 1, env, exported.as_ref().map(Exported::child)) {
                    return Some((reason, focus.or_else(|| Some(body.trim().to_owned()))));
                }
            }
        }
        for (i, w) in cmd.iter().enumerate() {
            if let (Word::Op(op), Some(Word::Text(t, _))) = (w, cmd.get(i + 1))
                && matches!(op.as_str(), "<" | ">" | ">>" | ">|" | "&>" | "&>>" | ">&")
            {
                if op != "<" && blind(&here, t, &vars) {
                    let args = texts(cmd);
                    return deny(unplaced(step + 1, args.get(command_at(&args)).map_or("redirect", |p| program(p)), t));
                }
                let Some(a) = at(&here, t, &vars) else { continue };
                if let Some(settings) = private_settings(data, &a) {
                    return Some((settings.message(false), None));
                }
                if named(inside, t) && reaches(&here, t, &vars, false) {
                    return Some((CREDENTIALS.into(), None));
                }
                if op != "<" && ours(&a) {
                    return deny(refused(t, &a));
                }
            }
        }
        let args = texts(cmd);
        // the index in `words` of this command's first word
        let from = words.len() - after.len() - cmd.len();
        let keeps_dollar =
            || args.iter().any(|a| a.contains('$')) && dollars.iter().any(|&(at, dollar)| dollar == Dollar::Text && (from..from + cmd.len()).contains(&at));
        // what env -S runs is held as a shell's -c is
        if let Some(inner) = split_env(&args).filter(|_| depth < 3) {
            if let Some((reason, focus)) = writes(data, own, cwd, home, here.clone(), &inner, depth + 1, env, exported.as_ref().map(Exported::child)) {
                return Some((reason, focus.or_else(source)));
            }
            continue;
        }
        let start = command_at(&args);
        // only assignments: what a later $NAME is
        if start == args.len() {
            // collab gives a member the target exported, so cargo sees this one
            if let Some(why) = misplaced_in(step + 1, &here, &args, &vars, &exported) {
                return deny(why);
            }
            kept |= keeps_dollar();
            for (n, v) in args.iter().filter_map(|a| a.split_once('=')) {
                if let Some(e) = &mut exported {
                    let v = expand(v, &e.vars, home, e.here.as_deref(), env);
                    e.vars.push((n.to_owned(), v));
                }
                // D=~/.collab/p: what ~ or $HOME is, as the shell puts it in
                let v = expand(v, &vars, home, here.as_deref(), env).unwrap_or_else(|| v.to_owned());
                vars.push((n.to_owned(), Some(v)));
            }
            continue;
        }
        let Ok(executable) = lock_command_at(&args, start) else { continue };
        let (prefix, first, rest) = (&args[..executable], args[executable], &args[executable + 1..]);
        step += 1;
        let name = program(first);
        // git apply's errors quote the patch it reads, from where -C puts git
        let patch = name == "git" && git_parts(rest).is_ok_and(|(sub, _)| sub == "apply");
        let mut patch_here = if patch { here.clone() } else { None };
        let mut opts = rest;
        while patch
            && let [a, more @ ..] = opts
            && a.starts_with('-')
        {
            if *a == "-C" {
                patch_here = more.first().and_then(|d| at(&patch_here, d, &vars));
                opts = more.get(1..).unwrap_or_default();
            } else {
                opts = more;
            }
        }
        // a patch read from a -C this cannot follow is no read
        let set = |found: fn(&str) -> bool| {
            prefix.iter().filter_map(|a| a.split_once('=')).any(|(key, _)| found(key))
                || vars.iter().any(|(key, _)| found(key))
                || exported.iter().any(|e| e.vars.iter().any(|(key, _)| found(key)) || e.names.iter().any(|key| found(key)))
        };
        // a check of a script's syntax runs none of it
        let parses = matches!((first, rest), ("sh" | "bash", ["-n", file]) | ("node", ["--check", file]) if !file.starts_with('-'))
            && !set(|key| loads_code(key) || key.starts_with("NODE_"));
        let read_only = parses || reads(name, rest) && (!patch || patch_here.is_some() || here.is_none());
        let written: Vec<&str> = match name {
            "tee" => rest.iter().copied().filter(|t| !t.starts_with('-')).collect(),
            "cp" => copied_to(rest).into_iter().collect(),
            _ if ps_writer(name) => ps_written(rest).into_iter().collect(),
            _ if known_write(name, rest) => rest.iter().copied().flat_map(paths).filter(|t| !t.starts_with('-')).collect(),
            _ => Vec::new(),
        };
        if let Some(t) = written.into_iter().find(|t| blind(&here, t, &vars)) {
            return deny(unplaced(step, name, t));
        }
        if (matches!(name, "cd" | "cp" | "dd" | "tar" | "zip") || (read_only && (patch || !matches!(name, "cargo" | "git" | "echo" | "printf"))))
            && let Some(settings) = rest.iter().copied().flat_map(paths).filter(|t| !t.starts_with('-')).find_map(|t| {
                let settings = |from| at(from, t, &vars).and_then(|p| private_settings(data, &p));
                settings(&here).or_else(|| if patch { settings(&patch_here) } else { None })
            })
        {
            return Some((settings.message(false), None));
        }
        // a credential read, or a directory that holds one read whole; a
        // name printed or listed reads none
        let deep = recursive(name, rest) || name == "find" && pipes_to_xargs_read(after);
        let implicit_find_root =
            (name == "find" && deep && rest.iter().find(|&&arg| !matches!(arg, "-H" | "-L" | "-P")).is_none_or(|arg| arg.starts_with('-') || *arg == "!"))
                .then_some(".");
        if (!names_only(name) || deep)
            && let Some(t) = args
                .iter()
                .copied()
                .flat_map(paths)
                .chain(implicit_find_root)
                .filter(|t| !t.starts_with('-') && (deep || named(inside, t)))
                .find(|t| reaches(&here, t, &vars, deep) || patch && reaches(&patch_here, t, &vars, deep))
        {
            // a search over a directory that holds one wants a smaller directory
            if deep && !reaches(&here, t, &vars, false) {
                return Some((format!("Command {step} ({name}) reads {HOLDS_CREDENTIALS}"), None));
            }
            return Some((format!("Command {step} ({name}): {CREDENTIALS}"), None));
        }
        let effect = read_option(name, prefix, rest)
            .or_else(|| vars.iter().find(|(key, _)| read_override(name, key)).map(|(key, _)| (key.as_str(), "can change how the program runs")));
        // a build of collab's main copy (from there, or its manifest): with
        // build-dir set, only in the member's main-target, as cargo can take
        // the newer output of the member's own target for main's
        let in_main = |p: &Path| under(&lexical(p), &data.join("main"));
        // the project's test runner builds as cargo test does, but only main's
        // copy into the member's main-target: not another member's tree
        let nextest = name == "cargo"
            && cargo_sub(rest) == Some("nextest")
            && matches!(rest.iter().copied().filter(|a| !a.starts_with(['-', '+'])).nth(1), Some("run" | "r" | "list"));
        let manifest = option_value(rest, "--manifest-path").map(|m| at(&here, m, &vars));
        let manifest_in_main = manifest.as_ref().is_some_and(|m| m.as_deref().is_some_and(in_main));
        let here_in_main = here.as_deref().is_some_and(in_main);
        // the test runner: a manifest given is main's, else the directory is
        // main; and it runs from main or the member's own tree only
        let nextest_main = nextest
            && if manifest.is_some() { manifest_in_main } else { here_in_main }
            && here.as_deref().is_some_and(|h| in_main(h) || own.is_some_and(|o| under(&lexical(h), o)));
        let main_build = name == "cargo" && ((read_only && (here_in_main || manifest_in_main)) || nextest_main);
        let target = main_build.then(|| main_target(data, own)).flatten();
        // the test runner reads only as a checked main build
        let read_only = read_only || (nextest && target.is_some());
        let effect = match target {
            None => effect,
            Some(want) => {
                // --target-dir wins over the variable; only one set for cargo
                // itself counts, as a shell variable set before is not exported
                let flag = option_value(rest, "--target-dir");
                let set = flag.or_else(|| prefix.iter().rev().filter_map(|a| a.split_once('=')).find(|(key, _)| *key == "CARGO_TARGET_DIR").map(|(_, t)| t));
                if set.and_then(|t| at(&here, t, &vars)).map(|p| lexical(&p)) != Some(want.clone()) {
                    return deny(format!("Command {step} (cargo) builds collab's main copy. {}", main_build_text(&want)));
                }
                None
            }
        };
        if let Some(why) = misplaced_in(step, &here, &args, &vars, &exported) {
            return deny(why);
        }
        // what lets a write into /tmp through goes by the values of now
        let (now, now_here) = exported.as_ref().map_or((&vars, &here), |e| (&e.vars, &e.here));
        // the one path that `t`, a part of a word of this command, surely is
        // to the shell: a $ of it is put in, its value is known, and with no
        // quotes around it that value stays one word
        let whole = |t: &str| {
            if t.contains('$') {
                let at = from + cmd.iter().position(|w| matches!(w, Word::Text(w, _) if w.as_bytes().as_ptr_range().contains(&t.as_ptr())))?;
                let is = |kind| dollars.contains(&(at, kind));
                if kept || rebound || is(Dollar::Text) || is(Dollar::Bare) && set(|key| key == "IFS") {
                    return None;
                }
                let path = expand(t, now, home, now_here.as_deref(), env)?;
                return (literal_path(&path) && !(is(Dollar::Bare) && path.contains(char::is_whitespace))).then_some(path);
            }
            expand(t, now, home, now_here.as_deref(), env).filter(|path| literal_path(path))
        };
        // an edit in place, of which nothing shows, is fine only in /tmp
        let bare = past_keywords(&args);
        let behind = (bare.len() != args.len()).then(|| lock_command_at(bare, command_at(bare)).ok().and_then(|at| bare.get(at..)?.split_first()));
        let (editor, edits) = behind.flatten().unwrap_or((&first, rest));
        let value = if editor.starts_with('$') { expand(editor, now, home, now_here.as_deref(), env) } else { None };
        let editor = program(value.as_deref().unwrap_or(editor));
        if let Some(files) = edited(editor, edits) {
            let scratch = |file: &&str| {
                let Some(file) = whole(file).map(PathBuf::from) else { return false };
                let file = if file.is_absolute() {
                    file
                } else {
                    match (now_here, &started) {
                        (Some(h), Some(s)) if h == s => h.join(file),
                        _ => return false,
                    }
                };
                file.to_str().is_some_and(scratch_path) && !ours(&file) && !shut(&file)
            };
            if files.is_empty() || !files.iter().all(scratch) {
                return deny(in_place_refusal(editor));
            }
        }
        if name == "git" {
            match git_parts(rest) {
                Ok(("clone" | "init", words)) => made.extend(words.iter().rfind(|w| !w.starts_with('-')).and_then(|w| whole(w)).map(PathBuf::from)),
                Ok(("archive", _)) => {
                    let from = git_one_dir(rest).map_or(here.clone(), |(dir, _)| at(&here, dir, &vars));
                    archived |= from.is_some_and(|from| in_main(&from));
                }
                _ => {}
            }
        }
        // a clone's or a bare copy's own branches, in one under /tmp that is
        // there or that this command makes
        let own_branches = || {
            git_one_dir(rest).is_some_and(|(dir, sub)| {
                sub != "push"
                    && !set(|key| key.starts_with("GIT_"))
                    && whole(dir).is_some_and(|dir| {
                        let path = Path::new(&dir);
                        !ours(path)
                            && !shut(path)
                            && (standalone_repo(&dir) || made.iter().any(|m| m == path) && std::fs::symlink_metadata(path).is_err() && scratch_path(&dir))
                    })
            })
        };
        match name {
            // a cd with no directory goes home; cd - goes where this cannot tell
            "cd" if start == executable => {
                let went = |here: &Option<PathBuf>, vars: &[(String, Option<String>)]| match rest.first() {
                    Some(t) if t.starts_with('-') => None,
                    Some(t) => at(here, t, vars),
                    None => home.map(Path::to_path_buf),
                };
                if let Some(e) = &mut exported {
                    let to = went(&e.here, &e.vars);
                    e.vars.push(("OLDPWD".into(), shown(&e.here)));
                    e.vars.push(("PWD".into(), shown(&to)));
                    e.here = to;
                }
                let to = went(&here, &vars);
                vars.push(("OLDPWD".into(), shown(&here)));
                vars.push(("PWD".into(), shown(&to)));
                inside = held(&to);
                let runs_on = matches!(after.first(), Some(Word::Op(op)) if matches!(op.as_str(), "&&" | ";" | "\n"));
                if step == 1 && runs_on && !command.contains("pushd") && !command.contains("popd") {
                    started = exported.as_ref().map_or(&to, |e| &e.here).clone().filter(|to| to.is_dir());
                }
                here = to;
            }
            "tee" => {
                for t in rest.iter().filter(|t| !t.starts_with('-')) {
                    if let Some(a) = at(&here, t, &vars) {
                        if let Some(settings) = private_settings(data, &a) {
                            return Some((settings.message(true), None));
                        }
                        if ours(&a) {
                            return deny(refused(t, &a));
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
                        return Some((settings.message(true), None));
                    }
                    if ours(&a) {
                        return deny(refused(t, &a));
                    }
                }
            }
            // a copy reads its sources: only where it writes counts
            "cp" => {
                if let Some(t) = copied_to(rest)
                    && let Some(a) = at(&here, t, &vars)
                    && shut(&a)
                {
                    return deny(format!(
                        "this cp writes {}, which is collab's, not yours to change: post what should change in it, or ask the person{}",
                        lexical(&a).display(),
                        hint(&a)
                    ));
                }
            }
            // of scratch files only, as judged above
            "sed" | "gsed" if sed_in_place(rest) => {}
            "git"
                if git_scratch_output(rest).is_some_and(|dest| {
                    !prefix.iter().filter_map(|a| a.split_once('=')).any(|(key, _)| read_override(name, key))
                        && !vars.iter().any(|(key, _)| read_override(name, key))
                        && scratch_path(dest)
                        && !ours(Path::new(dest))
                        && !shut(Path::new(dest))
                }) => {}
            // a scratch directory made from a protected cwd: each whole
            // path, a variable put in (`whole`), is under /tmp and no tree's
            "mkdir"
                if mkdir_dirs(rest)
                    .is_some_and(|dirs| dirs.iter().all(|d| whole(d).is_some_and(|d| scratch_path(&d) && !ours(Path::new(&d)) && !shut(Path::new(&d))))) => {}
            "bash" | "sh" | "zsh" | "dash" | "eval" if depth < 3 && inner(name, rest).is_some() => {
                let exported = exported.as_ref().map(Exported::child);
                if let Some((reason, focus)) = inner(name, rest).and_then(|c| writes(data, own, cwd, home, here.clone(), &c, depth + 1, env, exported)) {
                    return Some((reason, focus.or_else(source)));
                }
            }
            // another member's branch made, moved or deleted from here; a
            // clone of its own under /tmp (no GIT_ override) holds only its
            // own branches, but a push still reaches its remote
            "git" if !git_reads(rest) && others_branch(own, rest).is_some() && !own_branches() => {
                return deny(format!(
                    "this git changes branch {}, which is not yours to change. Post what should change in it, or ask the person",
                    others_branch(own, rest).unwrap_or_default()
                ));
            }
            // anything else that reaches collab's data or another's tree,
            // by a path (its own, an assignment before it: GIT_DIR=) or by
            // a cd there, runs only if it reads:
            // rm, ln, dd of=, git -C ../alice reset; so does one that names
            // what holds the data (rm -rf ~/.collab, ~)
            _ if (effect.is_some() || !read_only) && !built(first) => {
                let protected = |a: &PathBuf| shut(a) || under(data, &lexical(a));
                // a program that writes only whole paths in the member's own
                // tree or in /tmp: where a cd went before it does not count
                let elsewhere = here.as_deref().is_some_and(shut)
                    && effect.is_none()
                    && name != "git"
                    && known_write(name, rest)
                    && prefix.is_empty()
                    && rest.iter().any(|a| !a.starts_with('-'))
                    && rest.iter().all(|a| {
                        if a.starts_with('-') {
                            !a.contains(['=', '/', '.', '$'])
                        } else {
                            whole(a).filter(|a| literal_path(a) && Path::new(a).is_absolute()).is_some_and(|a| {
                                let at = Path::new(&a);
                                !protected(&at.to_path_buf()) && (scratch_path(&a) || own.is_some_and(|own| in_tree(own, at)))
                            })
                        }
                    });
                // what an awk program names is in its strings, not in its regexes
                let program = if matches!(name, "awk" | "gawk" | "mawk") { awk_program(rest) } else { None };
                let mut written = if name == "sed" { sed_written(rest) } else { Vec::new() };
                if let Some(program) = program {
                    awk_code(rest[program], |s| written.extend(Some(s).filter(|s| s.contains(char::is_alphanumeric))));
                }
                let named = || {
                    prefix
                        .iter()
                        .chain(std::iter::once(&first))
                        .chain(rest.iter().enumerate().filter(|(i, _)| Some(*i) != program).map(|(_, a)| a))
                        .copied()
                        .flat_map(paths)
                        .chain(written.iter().copied())
                };
                let hit =
                    if elsewhere { None } else { here.clone().filter(|h| shut(h)).or_else(|| named().find_map(|t| at(&here, t, &vars).filter(protected))) };
                if let Some(a) = hit {
                    if let Some((option, reason)) = effect {
                        return deny(format!("Command {step} ({name}): {option} {reason}. Only reads can reach {}", lexical(&a).display()));
                    }
                    let path = lexical(&a);
                    let looped = matches!(name, "for" | "while" | "until" | "select");
                    // main built in a loop, or with its target exported
                    if (looped || (name == "export" && rest.iter().any(|a| a.starts_with("CARGO_TARGET_DIR="))))
                        && here_in_main
                        && words.iter().any(|w| matches!(w, Word::Text(t, false) if t == "cargo"))
                        && let Some(want) = main_target(data, own)
                    {
                        return deny(format!(
                            "Command {step} ({name}) builds collab's main copy. Run each cargo command in a call of its own, with no export or loop. {}",
                            main_build_text(&want)
                        ));
                    }
                    if !known_write(name, rest) {
                        // only the directory of the call is collab's: no word
                        // of the command names a file there
                        let outside = || {
                            here.as_deref().is_some_and(shut)
                                && !named().any(|t| {
                                    let climbs = t.split(['/', '\\']).any(|part| part == "..") || Path::new(t).is_absolute();
                                    at(&here, t, &vars).is_some_and(|a| protected(&a) && (climbs || a.exists()))
                                })
                        };
                        // a loop or a substitution hides what is read; else
                        // the program is no known read: a copy is the member's
                        let way = if archived {
                            "Run git archive <commit> in your own worktree. It has the same commits".to_owned()
                        } else if !looped && outside() {
                            format!("The command names no file there. Run {name} in a call of its own, from outside that directory")
                        } else if looped || args.iter().any(|w| w.contains(['$', '`'])) {
                            "Run plain reads in separate calls without substitutions or variable paths".to_owned()
                        } else {
                            format!("Copy what it reads to your scratch directory with cp. Then run {name} on the copy. For an image's size, use file")
                        };
                        return deny(format!("Collab cannot check command {step} ({name}) as a read. {} is collab's. {way}{}", path.display(), hint(&a)));
                    }
                    return deny(format!(
                        "Command {step} ({name}) may write to {}. That path is collab's. Ask the person to make changes{}",
                        path.display(),
                        hint(&a)
                    ));
                }
            }
            _ => {}
        }
        if let [first, rest @ ..] = past_keywords(&args) {
            // these set variables in ways this does not follow
            rebound |= matches!(*first, "for" | "select" | "read" | "mapfile" | "readarray" | "unset" | "let" | "eval" | "source" | ".")
                || (*first == "printf" && rest.first() == Some(&"-v"));
            if sets_variables(first) {
                kept |= keeps_dollar();
                let e = exported.get_or_insert_with(|| Exported { vars: vars.clone(), here: here.clone(), names: Vec::new() });
                // the shell puts variables in all the words before it sets one
                let set = rest.iter().filter_map(|a| a.split_once('='));
                let set: Vec<_> = set.map(|(key, value)| (key.to_owned(), expand(value, &e.vars, home, e.here.as_deref(), env))).collect();
                e.names.extend(rest.iter().map(|a| a.split_once('=').map_or(*a, |(key, _)| key).to_owned()));
                e.vars.extend(set);
            }
        }
    }
    None
}

/// Use the write instruction only when the named operation writes.
fn known_write(name: &str, rest: &[&str]) -> bool {
    matches!(name, "rm" | "rmdir" | "mv" | "ln" | "mkdir" | "chmod" | "chown" | "touch" | "truncate" | "install")
        || (name == "git"
            && git_parts(rest)
                .is_ok_and(|(sub, _)| matches!(sub, "add" | "checkout" | "commit" | "fetch" | "merge" | "rebase" | "reset" | "restore" | "switch")))
}

fn names_only(name: &str) -> bool {
    matches!(name, "echo" | "printf" | "ls" | "stat" | "test" | "[" | "realpath" | "readlink" | "basename" | "dirname" | "du" | "find" | "cd")
}

/// Whether program `name` with words `rest` reads every file under a
/// directory: a credential file in one it is given is read too.
fn recursive(name: &str, rest: &[&str]) -> bool {
    let given = |long: &[&str], short: &[char]| rest.iter().any(|a| long.iter().any(|l| a.starts_with(l)) || short.iter().any(|&c| short_has(a, c)));
    match name {
        "grep" | "egrep" | "fgrep" | "zgrep" => given(&["--recursive", "--dereference-recursive", "--directories=recurse"], &['r', 'R']),
        "cp" | "scp" => given(&["--recursive", "--archive"], &['r', 'R', 'a']),
        "find" => rest.iter().any(|a| a.starts_with("-exec") || a.starts_with("-ok")),
        // tar and bsdtar read what they create an archive of (c, r, u)
        "tar" | "bsdtar" => {
            rest.iter().any(|a| matches!(*a, "--create" | "--append" | "--update") || ['c', 'r', 'u'].into_iter().any(|c| short_has(a, c)))
                || rest.first().is_some_and(|a| !a.starts_with('-') && a.contains(['c', 'r', 'u']))
        }
        "rg" | "ag" | "ack" | "zip" | "7z" | "rsync" => true,
        _ => false,
    }
}

/// `find` lists names, but xargs can pass them to a program that reads
/// the files. Follow the pipeline, not a separate command after it.
fn pipes_to_xargs_read(mut words: &[Word]) -> bool {
    while let [Word::Op(pipe), rest @ ..] = words {
        if pipe != "|" {
            break;
        }
        let end = rest.iter().position(|w| matches!(w, Word::Op(op) if starts(op))).unwrap_or(rest.len());
        let args = texts(&rest[..end]);
        // command_at treats xargs as a wrapper, just like env or timeout.
        if let Some(xargs) = args[..command_at(&args)].iter().position(|a| program(a) == "xargs") {
            // With no command xargs uses echo. Do not guess where an
            // unrecognized option ends or what another program reads.
            let mut opts = args[xargs + 1..].iter().copied().skip_while(|opt| matches!(*opt, "-0" | "-r" | "-n1"));
            let target = opts.next().filter(|opt| *opt != "--").or_else(|| opts.next());
            if target.is_some_and(|target| !matches!(program(target), "echo" | "printf")) {
                return true;
            }
        }
        words = &rest[end..];
    }
    false
}

/// Whether setting `key` before a program can make it load or run another:
/// its search path, the dynamic loader's, a shell's startup file, or a
/// reader's preprocessor or configuration.
fn loads_code(key: &str) -> bool {
    key == "PATH"
        || key.starts_with("LD_")
        || key.starts_with("DYLD_")
        || matches!(key, "BASH_ENV" | "ENV" | "GCONV_PATH" | "LESSOPEN" | "LESSCLOSE" | "RIPGREP_CONFIG_PATH" | "BAT_CONFIG_PATH" | "BAT_PAGER")
}

/// The command env's -S (--split-string) runs in a command's words `args`:
/// its string, then the words after it.
fn split_env(args: &[&str]) -> Option<String> {
    let start = command_at(args);
    let at = lock_command_at(args, start).unwrap_or(start);
    args[..at].iter().enumerate().filter(|(_, a)| program(a) == "env").find_map(|(i, _)| {
        let mut it = args[i + 1..].iter();
        while let Some(a) = it.next() {
            let string = match *a {
                "-S" | "--split-string" => it.next()?.to_string(),
                a if a.starts_with("--split-string=") => a["--split-string=".len()..].to_owned(),
                a if a.starts_with("-S") => a[2..].to_owned(),
                a if a.starts_with('-') || a.contains('=') => continue,
                _ => return None,
            };
            return Some(it.fold(string, |s, w| s + " " + w));
        }
        None
    })
}

/// Whether sed's `args` run a command: GNU sed's `e` command or `s`'s `e`
/// flag in a script, or a script from a file (-f), which this cannot read.
fn sed_runs(args: &[&str]) -> bool {
    sed_scripts(args).is_none_or(|scripts| scripts.into_iter().any(|script| sed_script(script).0))
}

/// The files sed's scripts in `args` write with `w`, `W` and `s`'s `w`
/// flag; none for a script from a file (-f), which `sed_runs` refuses.
fn sed_written<'a>(args: &[&'a str]) -> Vec<&'a str> {
    sed_scripts(args).unwrap_or_default().into_iter().flat_map(|script| sed_script(script).1).collect()
}

/// sed's scripts in `args`: each -e, else its first word; None for one
/// from a file (-f).
fn sed_scripts<'a>(args: &[&'a str]) -> Option<Vec<&'a str>> {
    sed_words(args).map(|(scripts, _)| scripts)
}

/// sed's scripts in `args` (`sed_scripts`) and the files it is given.
fn sed_words<'a>(args: &[&'a str]) -> Option<(Vec<&'a str>, Vec<&'a str>)> {
    let (mut scripts, mut files) = (Vec::new(), Vec::new());
    let mut it = args.iter().copied();
    while let Some(a) = it.next() {
        if a == "--" {
            files.extend(it.by_ref());
        } else if a == "--expression" {
            scripts.extend(it.next());
        } else if let Some(script) = a.strip_prefix("--expression=") {
            scripts.push(script);
        } else if a == "--file" || a.starts_with("--file=") {
            return None;
        } else if let Some(flags) = a.strip_prefix('-').filter(|f| !f.is_empty() && !f.starts_with('-')) {
            for (i, c) in flags.char_indices() {
                let joined = &flags[i + c.len_utf8()..];
                match c {
                    'f' => return None,
                    'e' if joined.is_empty() => scripts.extend(it.next()),
                    'e' => scripts.push(joined),
                    'l' if joined.is_empty() => {
                        it.next();
                    }
                    // the rest is a suffix (-i.old)
                    'i' => {}
                    _ => continue,
                }
                break;
            }
        } else if a == "-" || !a.starts_with('-') {
            files.push(a);
        }
    }
    if scripts.is_empty() && !files.is_empty() {
        scripts.push(files.remove(0));
    }
    Some((scripts, files))
}

/// A sed script's effects past reading: whether it holds an `e` command or
/// an `s` command with the `e` flag, and the files its `w` and `W` commands
/// and `s`'s `w` flag write (`wout` with no blank too, as GNU sed takes
/// it); its addresses, regexes, labels and text are passed over.
fn sed_script(script: &str) -> (bool, Vec<&str>) {
    type Chars<'s> = std::iter::Peekable<std::str::CharIndices<'s>>;
    fn past(chars: &mut Chars, delimiter: char) {
        while let Some((_, c)) = chars.next() {
            if c == '\\' {
                chars.next();
            } else if c == delimiter {
                return;
            }
        }
    }
    // the rest of the line, as a file name past its blanks
    fn line<'s>(script: &'s str, chars: &mut Chars) -> &'s str {
        let start = chars.peek().map_or(script.len(), |&(i, _)| i);
        while chars.next_if(|&(_, c)| c != '\n').is_some() {}
        let end = chars.peek().map_or(script.len(), |&(i, _)| i);
        script[start..end].trim()
    }
    let (mut runs, mut files) = (false, Vec::new());
    let mut chars = script.char_indices().peekable();
    loop {
        // separators, blanks and an address: lines, $, regexes, ranges, steps
        loop {
            match chars.peek().map(|&(_, c)| c) {
                Some(c) if c.is_ascii_digit() || matches!(c, ';' | '\n' | ' ' | '\t' | '{' | '}' | '$' | ',' | '~' | '+' | '!') => {
                    chars.next();
                }
                Some('/') => {
                    chars.next();
                    past(&mut chars, '/');
                    while chars.next_if(|&(_, c)| matches!(c, 'I' | 'M')).is_some() {}
                }
                Some('\\') => {
                    chars.next();
                    if let Some((_, d)) = chars.next() {
                        past(&mut chars, d);
                    }
                }
                _ => break,
            }
        }
        match chars.next().map(|(_, c)| c) {
            None => return (runs, files),
            // the command to run, to the line's end
            Some('e') => {
                runs = true;
                line(script, &mut chars);
            }
            Some(c @ ('s' | 'y')) => {
                let Some((_, d)) = chars.next() else { return (runs, files) };
                past(&mut chars, d);
                past(&mut chars, d);
                while let Some((_, flag)) = chars.next_if(|&(_, f)| c == 's' && !matches!(f, ';' | '\n' | '}')) {
                    match flag {
                        'e' => runs = true,
                        'w' => files.push(line(script, &mut chars)),
                        _ => {}
                    }
                }
            }
            // a label, to a ; or the line's end
            Some('b' | 't' | 'T' | ':') => while chars.next_if(|&(_, c)| !matches!(c, ';' | '\n')).is_some() {},
            Some('w' | 'W') => files.push(line(script, &mut chars)),
            // text, a file read or a comment, to the line's end
            Some('a' | 'i' | 'c' | 'r' | 'R' | '#') => {
                line(script, &mut chars);
            }
            Some(_) => {}
        }
    }
}

fn compound_read(args: &[&str], var: Option<(&str, &[Word])>, mut safe_path: impl FnMut(&str) -> bool) -> bool {
    let Some((&name, rest)) = args.split_first() else { return false };
    // the command as each loop item makes it: `$m` and `${m}`, alone or in
    // a word ("== $m", ../$m/src), become the literal item, and the whole
    // command is checked again as written (a sed or awk program too). A
    // word with the variable makes no option (`-$m`): the caller judged
    // the options (`recursive`) before the items were in
    if let Some((var, items)) = var
        && rest.iter().any(|arg| arg.contains('$'))
    {
        if rest.iter().any(|arg| arg.contains('$') && arg.starts_with('-')) {
            return false;
        }
        return items.iter().all(|w| {
            matches!(w, Word::Text(item, _) if !item.starts_with('-') && {
                let words: Vec<String> = rest.iter().map(|arg| put_item(arg, var, item)).collect();
                let line: Vec<&str> = std::iter::once(name).chain(words.iter().map(String::as_str)).collect();
                written_read(&line, &mut safe_path)
            })
        });
    }
    written_read(args, &mut safe_path)
}

/// Whether `args`, as written, only read: a known reader whose words hold
/// no variable, substitution or glob and whose paths pass `safe_path`.
fn written_read(args: &[&str], safe_path: &mut dyn FnMut(&str) -> bool) -> bool {
    let Some((&name, rest)) = args.split_first() else { return false };
    if name != program(name) || matches!(name, "cargo" | "python" | "python3") || !reads(name, rest) || read_option(name, &[], rest).is_some() {
        return false;
    }
    rest.iter().all(|arg| !arg.contains(['$', '*', '?', '[', ']', '{', '}', '~']) && paths(arg).into_iter().all(&mut *safe_path))
}

/// `arg` with each `$var` and `${var}` in it replaced by `item`; a longer
/// name (`$var2`) stays, so the caller sees its `$`.
fn put_item(arg: &str, var: &str, item: &str) -> String {
    let mut out = String::with_capacity(arg.len() + item.len());
    let mut rest = arg;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        if let Some(tail) = after.strip_prefix('{').and_then(|a| a.strip_prefix(var)).and_then(|a| a.strip_prefix('}')) {
            out.push_str(item);
            rest = tail;
        } else if let Some(tail) = after.strip_prefix(var)
            && !tail.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        {
            out.push_str(item);
            rest = tail;
        } else {
            out.push('$');
            rest = after;
        }
    }
    out.push_str(rest);
    out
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

/// An awk pattern with no action that compares a field or the line number
/// with a number, such as `$1>=850 && $1<=885` or `NR>=176&&NR<=312`.
fn awk_numeric_filter(pattern: &str) -> bool {
    pattern.split("&&").all(|term| {
        let term = term.trim();
        let op = match term.strip_prefix('$') {
            Some(field) => {
                let digits = field.bytes().take_while(u8::is_ascii_digit).count();
                (digits != 0).then(|| &field[digits..])
            }
            None => term.strip_prefix("FNR").or_else(|| term.strip_prefix("NR")),
        };
        let value = op.and_then(|op| [">=", "<=", "==", "!=", ">", "<"].into_iter().find_map(|cmp| op.trim_start().strip_prefix(cmp)));
        value.is_some_and(|value| {
            let value = value.trim();
            let digits = value.strip_prefix(['+', '-']).unwrap_or(value);
            !digits.is_empty() && digits.bytes().all(|digit| digit.is_ascii_digit())
        })
    })
}

/// Whether awk program `p` pipes to or from a command (`print | "sort"`,
/// `"date" | getline`): a `|` that is not `||` and not in a string, a
/// /regex/ or a comment. A `/` after a value (`x / 2`) divides; `+` and
/// `-` keep what came before, so `i++ / 2` divides too. An unclosed string
/// or regex hides no pipe: awk runs no program it cannot parse.
fn awk_pipes(p: &str) -> bool {
    awk_code(p, |_| {})
}

/// `awk_pipes`, with each string of the program given to `string`, up to
/// the first such pipe.
fn awk_code<'a>(p: &'a str, mut string: impl FnMut(&'a str)) -> bool {
    let b = p.as_bytes();
    let mut i = 0;
    let mut value = false;
    while i < b.len() {
        match b[i] {
            b'"' | b'/' if b[i] == b'"' || !value => {
                let end = b[i];
                i += 1;
                let from = i;
                while i < b.len() && b[i] != end {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                if end == b'"' {
                    string(p.get(from..i.min(b.len())).unwrap_or_default());
                }
                value = true;
            }
            b'#' => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'|' if b.get(i + 1) == Some(&b'|') => {
                i += 1;
                value = false;
            }
            b'|' => return true,
            b'+' | b'-' => {}
            c if c.is_ascii_alphanumeric() || matches!(c, b'_' | b')' | b']' | b'$') => value = true,
            c if c.is_ascii_whitespace() => {}
            _ => value = false,
        }
        i += 1;
    }
    false
}

/// Where in awk's words `rest` its program is; None when a file holds it
/// (-f) or an option is not known.
fn awk_program(rest: &[&str]) -> Option<usize> {
    let mut at = 0;
    loop {
        match *rest.get(at)? {
            "--" => return (at + 1 < rest.len()).then_some(at + 1),
            "-F" | "-v" => at += 2,
            a if a.starts_with("-F") || a.starts_with("-v") => at += 1,
            a if a.starts_with('-') => return None,
            _ => return Some(at),
        }
    }
}

/// Whether program `name` with words `rest` only reads: what may run in
/// collab's data or another member's tree. A build writes only its target
/// (collab asks to build and measure in main); sed -i is refused anyway.
fn reads(name: &str, rest: &[&str]) -> bool {
    match name {
        "command" => matches!(rest, ["-v" | "-V", ..]),
        "which" | "type" | "df" | "ps" | "uptime" | "findmnt" | "pgrep" | "nproc" => true,
        "date" => rest.iter().all(|a| matches!(*a, "-u" | "--utc" | "--universal" | "--version" | "--help") || a.starts_with('+')),
        // tern docs prints its manual; --pane opens a pane instead
        "tern" => rest == ["--version"] || matches!(rest, ["docs", words @ ..] if !words.iter().any(|a| a.starts_with("--pane"))),
        "omp" | "rustc" | "rustup" | "cargo-nextest" => rest == ["--version"],
        // the board, read from the running group or its database
        "collab" => matches!(rest, ["status"] | ["tasks"] | ["locks"] | ["code", _, ..]) || matches!(rest, ["status", dir] if !dir.starts_with('-')),
        "cat" | "ls" | "grep" | "rg" | "egrep" | "fgrep" | "head" | "tail" | "wc" | "diff" | "cmp" | "file" | "stat" | "du" | "tree" | "realpath"
        | "readlink" | "basename" | "dirname" | "pwd" | "echo" | "printf" | "test" | "[" | "true" | "cut" | "jq" | "less" | "nl" | "sha256sum" | "md5sum"
        | "xxd" | "od" | "strings" | "tac" | "column" | "bat" | "batcat" | "tr" => true,
        // fd lists, unless it runs a command on what it found
        // (-x or -X, alone or in a cluster such as -Hx)
        "fd" | "fdfind" => !rest.iter().any(|a| a.starts_with("--exec") || (!a.starts_with("--") && a.starts_with('-') && a.contains(['x', 'X']))),
        "sed" | "gsed" => !sed_in_place(rest) && sed_written(rest).is_empty() && !sed_runs(rest),
        // sort -o FILE writes it; so does uniq's second file
        "sort" => !rest.iter().any(|a| a.starts_with("-o") || a.starts_with("--output")),
        "uniq" => rest.iter().filter(|a| !a.starts_with('-')).count() <= 1,
        // Allow > as a comparison only in a pattern with no action.
        "awk" | "gawk" | "mawk" => !rest.iter().any(|a| {
            a.starts_with("-f")
                || a.starts_with("-i")
                || awk_pipes(a)
                || ["system", "@load", "@include"].iter().any(|code| a.contains(code))
                || (a.contains('>') && !awk_numeric_filter(a))
        }),
        // a script of one's own in /tmp, reading what it is given: no code
        // from stdin (-), -c or -m, also joined (-c'…') or in a cluster
        // (-Ic), and no .. out of /tmp
        "python" | "python3" => {
            let code = |a: &&str| *a == "-" || short_flags(a).any(|f| matches!(f, 'c' | 'm'));
            rest.iter().position(|a| !a.starts_with('-')).is_some_and(|at| {
                let script = rest[at];
                script.starts_with("/tmp/") && !script.split('/').any(|part| part == "..") && !rest[..at].iter().any(code)
            })
        }
        "find" => !rest.iter().any(|a| a.starts_with("-exec") || a.starts_with("-ok") || a.starts_with("-fprint") || matches!(*a, "-delete" | "-fls")),
        "cargo" => match cargo_sub(rest) {
            Some("build" | "b" | "check" | "c" | "test" | "t" | "clippy" | "run" | "r" | "bench" | "doc" | "tree" | "metadata") => true,
            Some("fmt") => rest.contains(&"--check"),
            _ => false,
        },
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

/// The value cargo's `option` (`--manifest-path`, `--target-dir`) has in
/// `rest` before `--`, as `option x` or `option=x`; the last one wins.
fn option_value<'a>(rest: &[&'a str], option: &str) -> Option<&'a str> {
    let args: Vec<&str> = rest.iter().copied().take_while(|a| *a != "--").collect();
    let mut value = None;
    for (i, a) in args.iter().enumerate() {
        if *a == option {
            value = args.get(i + 1).copied().or(value);
        } else if let Some(v) = a.strip_prefix(option).and_then(|v| v.strip_prefix('=')) {
            value = Some(v);
        }
    }
    value
}

/// The variables and cargo's option that say where a build writes.
const BUILD_PLACES: [&str; 4] = ["CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR", "TMPDIR", "--target-dir"];

/// Whether the shell's own `name` sets the variables its words name.
fn sets_variables(name: &str) -> bool {
    matches!(name, "export" | "declare" | "typeset" | "readonly" | "local")
}

/// A command's words `args` past the shell's keywords before it (`do`, `!`).
fn past_keywords<'a, 'b>(args: &'a [&'b str]) -> &'a [&'b str] {
    let keyword = |w: &&str| matches!(*w, "do" | "then" | "else" | "elif" | "if" | "while" | "until" | "{" | "!");
    &args[args.iter().take_while(|w| keyword(w)).count()..]
}

/// Where member tree `own`'s builds of collab's main copy go with the
/// person's build-dir set; None without a usable one, where main builds
/// in its own target.
pub(crate) fn main_target(data: &Path, own: Option<&Path>) -> Option<PathBuf> {
    let name = own?.file_name()?.to_str()?;
    let root = crate::platform::scratch::build_root(data)?.ok()?;
    Some(root.join(name).join("main-target"))
}

/// What a member is told about building collab's main copy in `target`.
pub(crate) fn main_build_text(target: &Path) -> String {
    format!("Build it with CARGO_TARGET_DIR={}. With your own target, cargo can use your branch's output as main's.", target.display())
}

fn read_override(name: &str, key: &str) -> bool {
    match name {
        "git" => {
            // GIT_TRACE* writes its file; the others run a program
            key.starts_with("GIT_CONFIG")
                || key.starts_with("GIT_TRACE")
                || matches!(
                    key,
                    "GIT_EXTERNAL_DIFF"
                        | "GIT_PAGER"
                        | "GIT_EXEC_PATH"
                        | "GIT_DIR"
                        | "GIT_WORK_TREE"
                        | "GIT_INDEX_FILE"
                        | "GIT_SSH_COMMAND"
                        | "GIT_SSH"
                        | "GIT_ASKPASS"
                        | "GIT_PROXY_COMMAND"
                )
        }
        "cargo" => key == "CARGO_TARGET_DIR",
        _ => false,
    }
}

/// A command option that is not safe to treat as a read.
fn read_option<'a>(name: &str, prefix: &[&'a str], rest: &'a [&'a str]) -> Option<(&'a str, &'static str)> {
    if let Some(key) = prefix.iter().filter_map(|a| a.split_once('=')).map(|(key, _)| key).find(|key| read_override(name, key)) {
        return Some((key, "can change how the program runs"));
    }
    if name == "git" {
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

/// The one repository git's `args` name with -C or --git-dir, and git's
/// subcommand; None for none, two, or another option not known.
fn git_one_dir<'a>(args: &[&'a str]) -> Option<(&'a str, &'a str)> {
    let mut dir = None;
    let mut words = args.iter().copied();
    loop {
        let named = match words.next()? {
            "-C" | "--git-dir" => words.next()?,
            "--no-pager" | "-P" | "--no-optional-locks" | "--literal-pathspecs" => continue,
            a if a.starts_with("--git-dir=") => &a["--git-dir=".len()..],
            a if a.starts_with('-') => return None,
            sub => return dir.map(|dir| (dir, sub)),
        };
        if dir.replace(named).is_some() {
            return None;
        }
    }
}

/// Whether `path` is a repository of its own under /tmp, with a .git or
/// bare: a directory, not a linked worktree's file, that git takes as a
/// repository (HEAD, objects, refs). One that borrows objects still has
/// its own branches.
fn standalone_repo(path: &str) -> bool {
    if !literal_scratch_path(path) {
        return false;
    }
    let (Some(root), Some(repo)) = (paths::real(Path::new("/tmp"), 0), paths::real(Path::new(path), 0)) else { return false };
    // symlink_metadata of a path itself: a joined "" would add a slash
    // and follow a .git link
    let kind = |p: &Path, dir: bool| std::fs::symlink_metadata(p).is_ok_and(|m| if dir { m.is_dir() } else { m.is_file() });
    let git = Some(repo.join(".git")).filter(|git| std::fs::symlink_metadata(git).is_ok()).unwrap_or_else(|| repo.clone());
    repo != root
        && under(&repo, &root)
        && kind(&git, true)
        && kind(&git.join("HEAD"), false)
        && kind(&git.join("objects"), true)
        && kind(&git.join("refs"), true)
        && !git.join("commondir").exists()
}

/// Whether git's `args`, past its own options (-C dir), only read.
fn git_reads(args: &[&str]) -> bool {
    let Ok((sub, rest)) = git_parts(args) else { return false };
    let mut it = rest.iter().copied();
    match sub {
        "" => true,
        "log" | "show" | "diff" | "status" | "blame" | "rev-parse" | "rev-list" | "ls-files" | "ls-tree" | "cat-file" | "grep" | "shortlog" | "describe"
        | "merge-base" => true,
        // reflog shows with no subcommand or `show`; expire, delete and drop
        // change it
        "reflog" => rest.first().is_none_or(|a| a.starts_with('-') || *a == "show"),
        // a listing: --list or a filter (--contains HEAD) makes each bare
        // word a pattern or the filter's commit, not a tag to make
        "tag" => {
            let filter =
                |a: &str| matches!(a.split_once('=').map_or(a, |(key, _)| key), "--contains" | "--no-contains" | "--merged" | "--no-merged" | "--points-at");
            rest.is_empty()
                || (rest.iter().any(|a| matches!(*a, "-l" | "--list") || filter(a))
                    && it.all(|a| !a.starts_with('-') || matches!(a, "-l" | "--list") || a.starts_with("--sort=") || filter(a)))
        }
        "ls-remote" => {
            for arg in it.by_ref() {
                if !arg.starts_with('-') {
                    return simple_remote(arg) && it.all(|pattern| !pattern.starts_with('-'));
                }
                if !matches!(arg, "--heads" | "--branches" | "--tags" | "--refs" | "--quiet" | "-q" | "--exit-code" | "--symref") {
                    return false;
                }
            }
            true
        }
        "remote" => matches!(rest, ["get-url", remote] | ["get-url", "--all" | "--push", remote] if simple_remote(remote)),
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
        // --check only tells whether the patch applies; other options
        // (--apply, --index, --3way, --directory=…) may write
        "apply" => {
            rest.contains(&"--check")
                && it.all(|a| !a.starts_with('-') || matches!(a, "--check" | "--stat" | "--numstat" | "--summary" | "-R" | "--reverse") || git_strip(a))
        }
        // to standard output; a file it writes is git_scratch_output's
        "archive" => git_archive(rest) == Some(None),
        "worktree" => it.next() == Some("list"),
        "stash" => matches!(it.next(), Some("list" | "show")),
        _ => false,
    }
}

/// git apply's -pN: how many leading path parts to remove.
fn git_strip(arg: &str) -> bool {
    arg.strip_prefix("-p").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn simple_remote(arg: &str) -> bool {
    !arg.is_empty() && !arg.starts_with('-') && arg.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

/// Git operations that write only an explicit scratch destination. They
/// still need write permission; they are not general read exceptions.
fn git_scratch_output<'a>(args: &'a [&'a str]) -> Option<&'a str> {
    let (sub, rest) = git_parts(args).ok()?;
    match (sub, rest) {
        ("archive", _) => git_archive(rest)?.filter(|dest| dest.ends_with(".tar") || dest.ends_with(".zip")),
        ("clone", ["--no-hardlinks", "--no-checkout", source, dest] | ["--no-checkout", "--no-hardlinks", source, dest])
            if !source.starts_with('-') && !source.contains(':') && (source.starts_with('/') || source.starts_with('.')) =>
        {
            Some(dest)
        }
        _ => None,
    }
}

/// A local git archive of a tree and its paths, in tar or zip (other
/// formats may run a configured filter program): Some(None) when it goes
/// to standard output, Some(Some(file)) for its -o or --output file. None
/// for --remote, --exec or any other option.
fn git_archive<'a>(rest: &[&'a str]) -> Option<Option<&'a str>> {
    let mut dest = None;
    let mut tree = false;
    let mut it = rest.iter().copied();
    while let Some(a) = it.next() {
        match a {
            "--format=tar" | "--format=zip" => {}
            "-o" | "--output" if dest.is_none() => dest = Some(it.next()?),
            _ if a.starts_with("--output=") && dest.is_none() => dest = a.strip_prefix("--output="),
            _ if a.starts_with('-') => return None,
            _ => tree = true,
        }
    }
    (tree && !dest.is_some_and(|d: &str| d.is_empty() || d.starts_with('-'))).then_some(dest)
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
    // the other side's group (a container's, the computer's) has its own
    let mine = mine.map(|n| branch(n).to_string());
    let others = |a: &&str| Some(name(a)).filter(|n| branch_member(n).is_some()).is_some_and(|n| Some(n) != mine);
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

/// The refusals of a Move Lines call, in `main_turn_refusal`'s order.
const MOVE_REFUSALS: [&str; 4] = [
    "Move Lines requires a verified main turn.",
    "Use Move Lines in the main turn, not in a subagent.",
    "Move Lines cannot edit files in plan mode.",
    "Move Lines cannot verify the edit permission mode.",
];

/// The refusals of a call of a person's MCP tool that collab's server
/// lists, in `main_turn_refusal`'s order.
const MCP_REFUSALS: [&str; 4] = [
    "MCP tools require a verified main turn.",
    "Use MCP tools in the main turn, not in a subagent.",
    "MCP tools do not run in plan mode.",
    "MCP tools cannot verify the permission mode.",
];

/// Why Claude Code's PreToolUse event for a Move Lines call or a person's
/// MCP tool is refused before any rule, from `said`: it is not a main
/// turn's call, it is a subagent's, its mode is plan, or its mode is
/// unknown (Claude Code 2.1.340 sends `permission_mode` and `tool_use_id`
/// with each event, and `agent_id` in a subagent's).
fn main_turn_refusal(event: &serde_json::Value, said: [&'static str; 4]) -> Option<&'static str> {
    let present = |key: &str| event[key].as_str().is_some_and(|v| !v.is_empty());
    if event["hook_event_name"] != "PreToolUse" || !present("session_id") || !present("tool_use_id") {
        return Some(said[0]);
    }
    if !event["agent_id"].is_null() || !event["agent_type"].is_null() {
        return Some(said[1]);
    }
    match event["permission_mode"].as_str() {
        Some("default" | "acceptEdits" | "auto") => None,
        Some("plan") => Some(said[2]),
        _ => Some(said[3]),
    }
}

/// The hook's reason when it asks collab about a Move Lines call, the
/// mode it saw after it: Claude Code passes it on in the request's
/// `decision_reason`, and collab answers as the stricter of that mode and
/// its own.
pub(crate) const MOVE_ASK: &str = "collab answers each Move Lines call; mode ";

/// The hook's reason when it asks collab about a call of a person's MCP
/// tool: the person answers each on a card, in every mode.
pub(crate) const MCP_ASK: &str = "collab asks the person of each MCP call; mode ";

/// The hook's reason when it asks the person about an edit of a file of
/// theirs (`asked`), the rule's refusal after it: Claude Code passes it on
/// in the request's `decision_reason`, and collab shows it on the card.
pub(crate) const RULE_ASK: &str = "collab asks the person: ";

/// The hook: Claude Code's PreToolUse event in, a refusal out when a rule
/// is broken, a file of collab's is edited by member `name`, or `name`
/// makes the call it loops on once more; nothing (the
/// call goes on) otherwise, also when there is no rules file. A rules
/// file it cannot read (`unread_rules`) and an event it cannot read
/// (`unread`) are refused: collab cannot say what the call does. A Move Lines call that
/// passes is asked of collab, which answers it as the member's mode says
/// and keeps the answer for that one call (`move_lines::grant`); with no
/// answer kept, the server refuses the call. So is a call of a person's
/// MCP tool that collab's server lists, which the person answers on a
/// card in every mode (`forward`). An edit of a file of the
/// person's is asked of the person in a main turn out of plan mode, and
/// refused as before in a subagent or in plan mode.
pub fn hook(data: &Path, name: Option<&str>, event: &str) -> Option<String> {
    hook_with_lock(data, name, event, |_, _| None)
}

/// The Claude hook with a nonblocking query for the current resource lock holder.
pub fn hook_with_lock(data: &Path, name: Option<&str>, event: &str, held: impl FnOnce(&str, &Path) -> Option<String>) -> Option<String> {
    hook_rules(data, name, event, None, held)
}

/// Also enforces the search agent's narrower tool rules in an opted-in session.
pub fn hook_with_search(
    data: &Path,
    name: Option<&str>,
    event: &str,
    tree: &Path,
    retired: bool,
    held: impl FnOnce(&str, &Path) -> Option<String>,
) -> Option<String> {
    hook_rules(data, name, event, Some((tree, retired)), held)
}

pub(crate) const CLAUDE_SEARCH_AGENT: &str = "collab-search";
const SUBAGENT_HANDBACK: &str = "SubagentHandback";

fn search_refusal(event: &serde_json::Value, tool: &str, input: &serde_json::Value, cwd: &Path, tree: &Path, retired: bool) -> Option<&'static str> {
    if event["agent_id"].is_null() && event["agent_type"].is_null() {
        if tool == SUBAGENT_HANDBACK {
            return Some("Only the collab-search agent can deliver a search report.");
        }
        if !matches!(tool, "Agent" | "Task") {
            return None;
        }
        if input["subagent_type"] != CLAUDE_SEARCH_AGENT {
            return Some("Use only the collab-search agent.");
        }
        if retired {
            return Some("collab-search needs a new conversation. Search with Bash.");
        }
        if input["run_in_background"] != false {
            return Some("Set run_in_background to false for collab-search.");
        }
        if !input.as_object().is_some_and(|o| o.keys().all(|k| matches!(k.as_str(), "description" | "prompt" | "subagent_type" | "run_in_background"))) {
            return Some("Use only description, prompt, subagent_type, and run_in_background for collab-search.");
        }
        if event["model"].as_str().is_none_or(|m| m.contains("haiku")) {
            return Some("Use collab-search from a member on a model other than Haiku.");
        }
        return None;
    }
    if event["agent_type"] != CLAUDE_SEARCH_AGENT || event["agent_id"].as_str().is_none_or(str::is_empty) {
        return Some("Collab cannot verify the collab-search agent.");
    }
    // Claude Code 2.1.358 can give the child this text-only report tool.
    if tool == SUBAGENT_HANDBACK {
        return (!input.as_object().is_some_and(|args| args.len() == 1 && args.get("message").is_some_and(serde_json::Value::is_string)))
            .then_some("Give only the report text as message.");
    }
    let path = match tool {
        "Read" => input["file_path"].as_str(),
        "Grep" | "Glob" if input["path"].is_null() => Some("."),
        "Grep" | "Glob" => input["path"].as_str(),
        _ => return Some("The collab-search agent can use only Read, Grep, and Glob."),
    };
    let within = |path: &Path| crate::platform::paths::canonical(&cwd.join(path)).is_ok_and(|p| p.starts_with(tree));
    let Some(path) = path.map(Path::new).filter(|p| !p.as_os_str().is_empty() && within(p)) else {
        return Some("Use a path inside this member's worktree.");
    };
    if tool == "Glob" {
        let pattern = input["pattern"].as_str().unwrap_or_default();
        // Keep the search relative and check its literal directory prefix.
        // This also checks links encoded in the pattern instead of `path`.
        let head = pattern.split(['*', '?', '[', '{']).next().unwrap_or_default();
        let prefix = head.rsplit_once('/').map_or("", |(prefix, _)| prefix);
        if pattern.is_empty() || pattern.starts_with('/') || pattern.contains(['\\', ':']) || pattern.contains("..") || !within(&path.join(prefix)) {
            return Some("Use a relative glob inside this member's worktree.");
        }
    }
    None
}

fn hook_rules(data: &Path, name: Option<&str>, event: &str, search: Option<(&Path, bool)>, held: impl FnOnce(&str, &Path) -> Option<String>) -> Option<String> {
    // each refusal of a member's call is kept (`refusals`)
    let keep = |tool: &str, input: &serde_json::Value, rule: &str, reason: &str| {
        if let Some(name) = name {
            refusals::record(data, name, "claude", tool, input, rule, reason);
        }
    };
    let unread_event = |why: &str| {
        keep("", &serde_json::Value::Null, "unread", UNREAD);
        Some(unread(why))
    };
    let e: serde_json::Value = match serde_json::from_str(event) {
        Ok(e) => e,
        Err(why) => return unread_event(&format!("the event is not JSON: {why}")),
    };
    let Some(tool) = e["tool_name"].as_str() else { return unread_event("the event has no tool_name") };
    if name.is_some() && tool == "AskUserQuestion" {
        return Some(decided("deny", crate::mcp::ASK_FALLBACK));
    }
    let cwd = Path::new(e["cwd"].as_str().unwrap_or(""));
    let input = &e["tool_input"];
    if let Some(reason) = search.and_then(|(tree, retired)| search_refusal(&e, tool, input, cwd, tree, retired)) {
        keep(tool, input, "claude-search", reason);
        return Some(decided("deny", reason));
    }
    let moving = tool == "mcp__collab__move_lines";
    let forwarded = crate::mcp::is_forwarded(tool);
    let refused = match (moving, forwarded) {
        (true, _) => main_turn_refusal(&e, MOVE_REFUSALS),
        (_, true) => main_turn_refusal(&e, MCP_REFUSALS),
        _ => None,
    };
    let refused = refused.map(|m| Verdict::Deny(Denial { reason: m.to_owned(), rule: "turn", focus: None }));
    let main_turn = e["permission_mode"] != "plan" && e["agent_id"].is_null() && e["agent_type"].is_null();
    let mode = e["permission_mode"].as_str().unwrap_or_default();
    if tool == "mcp__collab__browser"
        && mode == "plan"
        && let Some(reason) = browser_plan_refusal(input)
    {
        keep(tool, input, "turn", reason);
        return Some(decided("deny", reason));
    }
    let (decision, reason) = match refused.or_else(|| verdict(data, name, tool, input, cwd, false, false)) {
        Some(Verdict::Ask(why)) if main_turn => ("ask", format!("{RULE_ASK}collab's rule: {why}")),
        Some(Verdict::Deny(denial)) => {
            if let Some(name) = name {
                denial.keep(data, name, "claude", tool, input);
            }
            ("deny", format!("collab's rule: {}", denial.reason))
        }
        Some(Verdict::Ask(message)) => {
            keep(tool, input, "person-file", &message);
            ("deny", format!("collab's rule: {message}"))
        }
        None if moving => ("ask", format!("{MOVE_ASK}{mode}")),
        None if forwarded => ("ask", format!("{MCP_ASK}{mode}")),
        None if name.is_some() && tool == "Bash" && input["command"].as_str().is_some_and(direct_code_question) => {
            ("allow", "Collab checks the read rules for each source file.".into())
        }
        None => {
            if name.is_none() || tool != "Bash" || e["hook_event_name"] != "PreToolUse" || input["run_in_background"] != true || input.get("timeout").is_some()
            {
                return None;
            }
            let argv = direct_lock(input["command"].as_str()?)?;
            let lock = &argv[2];
            let holder = held(lock, cwd)?;
            let reason = format!("Lock {lock} is held by {holder}. Set timeout (ms) to your run budget plus the estimated wait. The release time is unknown.");
            keep(tool, input, "resource-lock-timeout", &reason);
            ("deny", reason)
        }
    };
    Some(decided(decision, &reason))
}

/// The rules file's text: none is no rule (empty); one there that cannot
/// be read gives why, the line with a byte that is not UTF-8 by number.
pub fn read(data: &Path) -> Result<String, String> {
    match std::fs::read(data.join(FILE)) {
        Ok(bytes) => String::from_utf8(bytes).map_err(|e| {
            let line = e.as_bytes()[..e.utf8_error().valid_up_to()].iter().filter(|b| **b == b'\n').count() + 1;
            format!("line {line} is not UTF-8")
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e.to_string()),
    }
}

/// The numbers of the rules' lines `broken` skips: not blank nor a
/// comment, without the two | marks a rule needs.
pub fn ignored(rules: &str) -> Vec<usize> {
    let rule = |l: &str| l.is_empty() || l.starts_with('#') || l.matches('|').count() >= 2;
    rules.lines().enumerate().filter(|(_, l)| !rule(l.trim())).map(|(i, _)| i + 1).collect()
}

/// The refusal when the rules file is there but cannot be read.
fn unread_rules(data: &Path) -> String {
    format!("collab could not read its rules file {}. Tell the person.", data.join(FILE).display())
}

/// The hook's refusal of a call it could not read, `why` in collab's log
/// for the person: the member is told to tell them.
pub fn unread(why: &str) -> String {
    crate::log!("collab hook: a tool call was refused: {why}");
    decided("deny", &format!("collab's rule: {UNREAD}"))
}

const UNREAD: &str = "collab could not read this tool call. Tell the person.";

fn decided(decision: &str, reason: &str) -> String {
    serde_json::json!({"hookSpecificOutput": {
        "hookEventName": "PreToolUse",
        "permissionDecision": decision,
        "permissionDecisionReason": reason,
    }})
    .to_string()
}

/// Why member `name`'s call of `original_tool` with `input` in `cwd` is
/// refused, as `hook` says it; none: it goes on. `codex`: a Codex-like
/// member, whose edit tool is apply_patch and whose commands have no
/// terminal; `ps`: its shell is PowerShell. An OpenAI member asks this
/// itself, before its call runs.
pub fn refusal(data: &Path, name: Option<&str>, original_tool: &str, input: &serde_json::Value, cwd: &Path, codex: bool, ps: bool) -> Option<String> {
    denied(data, name, original_tool, input, cwd, codex, ps).map(|denial| denial.reason)
}

/// `refusal` with the refusing rule's id (`refusals`).
pub(crate) fn denied(data: &Path, name: Option<&str>, original_tool: &str, input: &serde_json::Value, cwd: &Path, codex: bool, ps: bool) -> Option<Denial> {
    match verdict(data, name, original_tool, input, cwd, codex, ps)? {
        Verdict::Deny(denial) => Some(denial),
        Verdict::Ask(_) => None,
    }
}

pub(crate) struct Denial {
    pub reason: String,
    rule: &'static str,
    focus: Option<String>,
}

impl Denial {
    pub(crate) fn keep(&self, data: &Path, name: &str, provider: &str, tool: &str, input: &serde_json::Value) {
        refusals::record_with_focus(data, name, provider, tool, input, (self.rule, &self.reason, self.focus.as_deref()));
    }
}

/// What collab's rules say of a call: refused, with the rule's id
/// (`refusals`), or asked of the person with the rule's refusal (`asked`).
pub(crate) enum Verdict {
    Deny(Denial),
    Ask(String),
}

pub(crate) fn browser_plan_refusal(input: &serde_json::Value) -> Option<&'static str> {
    input["steps"].as_array()?.iter().find_map(|step| match step["op"].as_str()? {
        "eval" | "click" | "type" | "key" | "hover" => Some("Plan mode does not allow browser eval, click, type, key, or hover. No browser step ran."),
        _ => None,
    })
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
    verdict_in(data, name, original_tool, input, cwd, codex, ps, None)
}

pub(crate) fn shell_denied(data: &Path, name: &str, input: &serde_json::Value, cwd: &Path, env: ShellVar<'_>) -> Option<Denial> {
    match verdict_in(data, Some(name), "Bash", input, cwd, true, false, env)? {
        Verdict::Deny(denial) => Some(denial),
        Verdict::Ask(_) => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn verdict_in(
    data: &Path,
    name: Option<&str>,
    original_tool: &str,
    input: &serde_json::Value,
    cwd: &Path,
    codex: bool,
    ps: bool,
    env: ShellVar<'_>,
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
        // a word that is no string: collab cannot say what runs
        let Some(args) = array.iter().map(|v| v.as_str()).collect::<Option<Vec<_>>>() else {
            return Some(Verdict::Deny(Denial { reason: UNREAD.into(), rule: "unread", focus: None }));
        };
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
    let shell = (tool == "Bash").then(|| input["command"].as_str()).flatten();
    let comparison = shell.filter(|_| !ps).and_then(shell_compare::built_comparison);
    let command = comparison.as_deref().or(shell);
    // a Claude Code member's edit of a file of the person's is asked
    // (`asked`), not refused here; a Codex member's patch cannot reach it
    let asks = (!codex).then(|| asked(data, name, cwd, tool, input)).flatten();
    // each check's refusal with its rule id (`refusals::family`)
    let by = |step: &'static str| move |reason: String| Denial { rule: refusals::family(step, &reason), reason, focus: None };
    let message =
        asks.is_none()
            .then(|| closed(data, name, cwd, tool, input).map(by("protected-edit")))
            .flatten()
            .or_else(|| {
                let c = command.filter(|_| !cwd.as_os_str().is_empty())?;
                let (reason, focus) = shell_write(data, name, cwd, crate::platform::paths::account_home().as_deref(), c, env)?;
                Some(Denial { focus, ..by("shell-write")(reason) })
            })
            // with no directory, `shell_write` judged nothing
            .or_else(|| runs_in(command?, 0, !cwd.as_os_str().is_empty()).map(by("in-place")))
            // codex's events carry a turn_id; Claude Code's Bash types into nothing
            .or_else(|| Some(Denial { rule: "waits", reason: waits(command.filter(|_| codex)?, false)?, focus: None }))
            .or_else(|| Some(Denial { rule: "looped", reason: looped(data, name?, original_tool, tool_input)?, focus: None }))
            .or_else(|| {
                // no file is no rule; a file collab cannot read hides rules, so the call is refused
                let rules = match read(data) {
                    Ok(rules) => rules,
                    Err(why) => {
                        crate::log!("collab rules: {} cannot be read: {why}", data.join(FILE).display());
                        return Some(Denial { rule: "unread", reason: unread_rules(data), focus: None });
                    }
                };
                let edit_rule = |path: &str| {
                    let target = serde_json::json!({"file_path":path});
                    let resolved = serde_json::json!({"file_path":resolve(cwd,path)});
                    ["Edit", "Write"]
                        .into_iter()
                        .find_map(|edit| broken(&rules, edit, &target).or_else(|| broken(&rules, edit, &resolved)))
                        .map(|reason| Denial { rule: GROUP_RULE, reason, focus: None })
                };
                let check_patch = |patch: &str| {
                    closed(data, name, cwd, "apply_patch", &serde_json::json!({"command":patch}))
                        .map(by("protected-edit"))
                        .or_else(|| patched(patch).into_iter().find_map(edit_rule))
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
                    .or_else(|| broken(&rules, tool, &serde_json::json!({"command":comparison.as_deref()?})))
                    .map(|reason| Denial { rule: GROUP_RULE, reason, focus: None })
            });
    let Some(mut denial) = message else { return asks.map(Verdict::Ask) };
    // each harness is named only its own edit tool: codex's events carry a
    // turn_id, Claude Code's none; the group's own rules
    // name Edit or Write alone
    denial.reason = match codex {
        true => denial
            .reason
            .replace(ASK_HINT, "")
            .replace("your Edit or Write tool (apply_patch on Codex)", "your apply_patch tool")
            .replace("your Edit or Write tool", "your apply_patch tool"),
        false => denial.reason.replace(" (apply_patch on Codex)", ""),
    };
    Some(Verdict::Deny(denial))
}

/// The rule id of a refusal by a line of the group's rules file.
const GROUP_RULE: &str = "group-rule";

#[cfg(test)]
mod tests;
