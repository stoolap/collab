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

//! Whether a shell command only reads: the known readers, and the options
//! and variables that make one of them write or run another program.

use super::command::{cargo_sub, command_at, loads_code, lock_command_at, program, short_flags, short_has, split_env, texts};
use super::git::{git_flag, git_parts, git_reads};
use super::runs::runs;
use super::sed::{sed_in_place, sed_runs, sed_written};
use super::shell::{Word, command_tail, directory_glob, dollars, group_start, read_group, shell_words, simple_group_source, starts};
use super::shell_compare;

/// Whether a shell command may run without a prompt in default mode.
/// Plan mode and the worktree rule have separate exceptions.
#[cfg(test)]
pub(super) fn reads_only(command: &str) -> bool {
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
    let (mut git_setting, mut cargo_setting, mut go_setting) = (None, None, None);
    let mut lock_setting = false;
    let lock_override = |key| matches!(key, "COLLAB_HOME" | "HOME") || loads_code(key);
    let mut remaining = words.as_slice();
    let mut ifs_setting = false;
    while !remaining.is_empty() {
        let base = words.len() - remaining.len();
        if git_setting.is_none() && !ifs_setting && group_start(remaining) && simple_group_source(command_tail(command, base)) {
            let dollars = dollars(command);
            if read_group(remaining, |i, kind| dollars.contains(&(base + i, kind)), |args, var| compound_read(args, var, |_| true)).is_some() {
                return None;
            }
        }
        let n = remaining.iter().position(|w| matches!(w, Word::Op(op) if starts(op))).unwrap_or(remaining.len());
        let cmd = &remaining[..n];
        remaining = &remaining[(n + 1).min(remaining.len())..];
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
            go_setting = go_setting.or_else(|| keys().find(|key| read_override("go", key)));
            lock_setting |= keys().any(lock_override);
            ifs_setting |= keys().any(|key| key == "IFS");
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
            "go" => go_setting,
            _ => None,
        };
        if let Some((option, reason)) = read_option(name, &args[..at], rest).or_else(|| setting.map(|key| (key, "can change how the program runs"))) {
            return Some(format!("{name} {option} is not a read: it {reason}"));
        }
        // The project's test runner needs no prompt after planning. Do not
        // grant it the worktree rule's separate comparison-build exception.
        let nextest = name == "cargo" && matches!(rest, ["nextest", "run" | "list", ..]);
        let read = reads(name, rest) && (name != "go" || (at == 0 && args[at] == "go"));
        if read && name == "go" && mode == "plan" && matches!(rest, ["list" | "doc", ..]) {
            return Some("Go can write go.sum or go.work.sum. Run it after the plan is approved".into());
        }
        if name != "cd" && !(nextest && matches!(mode, "default" | "acceptEdits" | "plan")) && !read {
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

pub(super) fn names_only(name: &str) -> bool {
    matches!(name, "echo" | "printf" | "ls" | "stat" | "test" | "[" | "realpath" | "readlink" | "basename" | "dirname" | "du" | "find" | "cd")
}

/// Whether program `name` with words `rest` reads every file under a
/// directory: a credential file in one it is given is read too.
pub(super) fn recursive(name: &str, rest: &[&str]) -> bool {
    let given = |long: &[&str], short: &[char]| rest.iter().any(|a| long.iter().any(|l| a.starts_with(l)) || short.iter().any(|&c| short_has(a, c)));
    match name {
        "grep" | "egrep" | "fgrep" | "zgrep" => {
            given(&["--recursive", "--dereference-recursive", "--directories=recurse"], &['r', 'R'])
                || rest.windows(2).any(|w| matches!(w, ["-d" | "--directories", "recurse"]))
        }
        "cp" | "scp" => given(&["--recursive", "--archive"], &['r', 'R', 'a']),
        "find" => rest.iter().any(|a| a.starts_with("-exec") || a.starts_with("-ok")),
        // tar and bsdtar read what they create an archive of (c, r, u)
        "tar" | "bsdtar" => {
            rest.iter().any(|a| matches!(*a, "--create" | "--append" | "--update") || ['c', 'r', 'u'].into_iter().any(|c| short_has(a, c)))
                || rest.first().is_some_and(|a| !a.starts_with('-') && a.contains(['c', 'r', 'u']))
        }
        "rg" | "ag" | "ack" | "zip" | "7z" | "rsync" | GIT_SEARCH => true,
        _ => false,
    }
}

/// The name here of `git grep` and `git diff` with `--no-index`: they read
/// files as `grep -r` does, not what a repository holds.
pub(super) const GIT_SEARCH: &str = "git --no-index";

/// The paths a word of a program that reads may name: those of `paths`,
/// and the file after `@`, `=<` (curl) or `file://`; with `tree`, a word of
/// git's, also what follows a revision's `:` (HEAD:env/bob).
pub(super) fn read_paths(word: &str, tree: bool) -> Vec<&str> {
    let mut out = paths(word);
    // curl reads `;type=…` after the file as its type
    let file = word.split_once('@').or_else(|| word.split_once("=<")).map(|(_, file)| file.split(';').next().unwrap_or(file));
    let url = word.split_once("file://").map(|(_, path)| path.strip_prefix("localhost").unwrap_or(path));
    let object = if tree && !word.contains(char::is_whitespace) { word.rsplit_once(':').map(|(_, path)| path) } else { None };
    out.extend([file, url, object].into_iter().flatten().filter(|path| !path.is_empty()));
    out
}

/// The words of a command from `words` on, to its end, and whether a `<`
/// gives it input: None with no `<`. An unquoted `$(…)` or `` `…` `` and a
/// `<(…)` are one word each.
fn whole_words(words: &[Word]) -> (Vec<&str>, Option<bool>) {
    let (mut out, mut input) = (Vec::new(), None);
    let mut at = 0;
    while let Some(word) = words.get(at) {
        at += 1;
        match word {
            Word::Text(t, quoted) => {
                out.push(t.as_str());
                if !quoted && t.matches('`').count() % 2 == 1 {
                    at += words[at..].iter().position(|w| matches!(w, Word::Text(t, _) if t.contains('`'))).map_or(0, |end| end + 1);
                }
            }
            // the `$` of a $(…) is a word already
            Word::Op(op) if op == "(" => {
                let mut depth = 1;
                while depth > 0 && at < words.len() {
                    depth += match &words[at] {
                        Word::Op(op) if op == "(" => 1,
                        Word::Op(op) if op == ")" => -1,
                        _ => 0,
                    };
                    at += 1;
                }
            }
            Word::Op(op) if starts(op) => break,
            Word::Op(op) => match words.get(at) {
                Some(Word::Text(to, _)) => {
                    at += 1;
                    if op.starts_with('<') {
                        input = Some(to != "/dev/null");
                    }
                }
                Some(Word::Op(next)) if op == "<" && next == "(" => out.push("<(…)"),
                _ => {}
            },
        }
    }
    (out, input)
}

/// Whether search `name` reads the directory it runs in: it is recursive
/// and names no path. `words` is what follows it, also past the command's
/// end. All but the greps read `piped` input or a `<` file instead.
pub(super) fn searches_here(name: &str, words: &[Word], piped: bool) -> bool {
    // the options whose value can be the next word, short and long
    let (short, long) = match name {
        "grep" | "egrep" | "fgrep" => (
            "efmdDABC",
            "regexp file directories max-count label binary-files devices include exclude exclude-from exclude-dir before-context after-context context \
             group-separator",
        ),
        "rg" => (
            "efEmjgdtTABCMr",
            "regexp file pre pre-glob dfa-size-limit encoding engine max-count regex-size-limit threads glob iglob ignore-file max-depth max-filesize type \
             type-not type-add type-clear after-context before-context color colors context context-separator field-context-separator field-match-separator \
             hostname-bin hyperlink-format max-columns path-separator replace sort sortr",
        ),
        "ag" | "ack" => ("mABC", ""),
        GIT_SEARCH => ("efmABC", "max-depth max-count threads after-context before-context context"),
        _ => return false,
    };
    let (rg, grep) = (name == "rg", name.ends_with("grep"));
    let (words, input) = whole_words(words);
    let mut input = !grep && name != GIT_SEARCH && input.unwrap_or(piped);
    let mut recurse = !grep;
    // whether an option gives the pattern, and how many words are no option
    let (mut pattern, mut plain) = (false, 0);
    let mut words = words.into_iter();
    while let Some(word) = words.next() {
        if word == "--" {
            plain += words.by_ref().count();
            break;
        }
        // the option that takes a value, by its short name when it has a
        // meaning here, and the value when it is in the same word
        let (option, value) = if let Some(flag) = word.strip_prefix("--") {
            let (flag, value) = flag.split_once('=').map_or((flag, None), |(flag, value)| (flag, Some(value)));
            // grep takes the start of a long option too
            let is = |long: &str| long == flag || grep && flag != "binary" && long.starts_with(flag);
            match flag {
                "help" | "version" | "type-list" | "pcre2-version" | "generate" => return false,
                // names each file of the directory, with input too
                "files" if rg => (pattern, input) = (true, false),
                _ => {}
            }
            recurse |= is("recursive") || is("dereference-recursive");
            match long.split(' ').find(|long| is(long)) {
                Some("regexp") => ('e', value),
                Some("file") => ('f', value),
                Some("directories") => ('d', value),
                Some(_) => (' ', value),
                None => continue,
            }
        } else if let Some(flags) = word.strip_prefix('-').filter(|flags| !flags.is_empty()) {
            let (flags, rest) = flags.split_at(flags.find(|c| short.contains(c)).unwrap_or(flags.len()));
            if flags.contains('V') || rg && flags.contains('h') {
                return false;
            }
            recurse |= flags.contains(['r', 'R']);
            let mut rest = rest.chars();
            let Some(option) = rest.next() else { continue };
            (option, Some(rest.as_str()).filter(|value| !value.is_empty()))
        } else {
            plain += 1;
            continue;
        };
        let value = value.or_else(|| words.next());
        match option {
            'e' => pattern = true,
            'f' => {
                pattern = true;
                // the patterns take the input, so the directory is searched
                input &= value != Some("-");
            }
            'd' if grep => recurse = value == Some("recurse"),
            _ => {}
        }
    }
    recurse && !input && plain == usize::from(!pattern)
}

/// `find` lists names, but xargs can pass them to a program that reads
/// the files. Follow the pipeline, not a separate command after it.
pub(super) fn pipes_to_xargs_read(mut words: &[Word]) -> bool {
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

pub(super) fn compound_read(args: &[&str], var: Option<(&str, &[Word])>, mut safe_path: impl FnMut(&str) -> bool) -> bool {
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
            let Word::Text(item, _) = w else { return false };
            let words: Vec<String> = rest.iter().map(|arg| put_item(arg, var, item)).collect();
            let line: Vec<&str> = std::iter::once(name).chain(words.iter().map(String::as_str)).collect();
            // A pathname from `../*/` can contain shell metacharacters as
            // text. Accept it only as the value of Git's -C, not as code,
            // a command, or an option. The caller checks the glob's path.
            let glob_dir = directory_glob(w)
                && matches!(line.as_slice(), ["git", "-C", dir, "status", flags @ ..] if *dir == item
                    && flags.iter().all(|f| matches!(*f, "--porcelain" | "--short" | "--branch" | "-uno")));
            written_read(&line, glob_dir, &mut safe_path)
        });
    }
    written_read(args, false, &mut safe_path)
}

/// Accept only a known reader with paths that pass `safe_path`.
/// The checked `git -C` directory is the only glob this accepts.
fn written_read(args: &[&str], glob_dir: bool, safe_path: &mut dyn FnMut(&str) -> bool) -> bool {
    let Some((&name, rest)) = args.split_first() else { return false };
    if name != program(name) || matches!(name, "cargo" | "go" | "python" | "python3") || !reads(name, rest) || read_option(name, &[], rest).is_some() {
        return false;
    }
    rest.iter()
        .enumerate()
        .all(|(i, arg)| paths(arg).into_iter().all(&mut *safe_path) && (glob_dir && i == 1 || !arg.contains(['$', '*', '?', '[', ']', '{', '}', '~'])))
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
pub(super) fn paths(word: &str) -> Vec<&str> {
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
pub(super) fn awk_pipes(p: &str) -> bool {
    awk_code(p, |_| {})
}

/// `awk_pipes`, with each string of the program given to `string`, up to
/// the first such pipe.
pub(super) fn awk_code<'a>(p: &'a str, mut string: impl FnMut(&'a str)) -> bool {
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
pub(super) fn awk_program(rest: &[&str]) -> Option<usize> {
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
pub(super) fn reads(name: &str, rest: &[&str]) -> bool {
    match name {
        "command" => matches!(rest, ["-v" | "-V", ..]),
        "which" | "type" | "df" | "ps" | "uptime" | "findmnt" | "pgrep" | "nproc" => true,
        "date" => rest.iter().all(|a| matches!(*a, "-u" | "--utc" | "--universal" | "--version" | "--help") || a.starts_with('+')),
        // tern docs prints its manual; --pane opens a pane instead
        "tern" => rest == ["--version"] || matches!(rest, ["docs", words @ ..] if !words.iter().any(|a| a.starts_with("--pane"))),
        "omp" | "rustc" | "rustup" | "cargo-nextest" => rest == ["--version"],
        // the board, read from the running group or its database
        "collab" => matches!(rest, ["status"] | ["tasks"] | ["locks"]) || matches!(rest, ["status", dir] if !dir.starts_with('-')),
        "cat" | "ls" | "grep" | "rg" | "egrep" | "fgrep" | "head" | "tail" | "wc" | "diff" | "cmp" | "file" | "stat" | "du" | "tree" | "realpath"
        | "readlink" | "basename" | "dirname" | "pwd" | "echo" | "printf" | "test" | "[" | "true" | "cut" | "jq" | "less" | "nl" | "sha256sum" | "md5sum"
        | "xxd" | "od" | "strings" | "tac" | "column" | "bat" | "batcat" | "tr" | "paste" => true,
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
        "go" => go_reads(rest),
        // PowerShell's own readers, in any letter case
        _ => ["get-content", "get-childitem", "get-item", "select-string", "test-path", "resolve-path", "select-object", "measure-object"]
            .iter()
            .any(|r| name.eq_ignore_ascii_case(r)),
    }
}

fn go_reads(rest: &[&str]) -> bool {
    let package = |word: &&str| !word.is_empty() && !word.starts_with('-') && word.bytes().all(|b| b.is_ascii_alphanumeric() || b"./_-".contains(&b));
    let variable = |word: &&str| {
        word.as_bytes().first().is_some_and(|b| b.is_ascii_uppercase()) && word.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    };
    match rest {
        ["version"] => true,
        ["env", "-json", names @ ..] => names.iter().all(variable),
        ["env", names @ ..] => !names.is_empty() && names.iter().all(variable),
        ["doc", words @ ..] => (1..=2).contains(&words.len()) && words.iter().all(package),
        // Like cargo metadata, this can fill caches. In a Go workspace it
        // can also update go.work.sum. Plan mode uses the stricter rule.
        ["list", words @ ..] => {
            let first_package = words.iter().take_while(|&&word| matches!(word, "-m" | "-json")).count();
            words[first_package..].iter().all(package)
        }
        _ => false,
    }
}

pub(super) fn read_override(name: &str, key: &str) -> bool {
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
        "go" => key.starts_with("GO"),
        _ => false,
    }
}

/// A command option that is not safe to treat as a read.
pub(super) fn read_option<'a>(name: &str, prefix: &[&'a str], rest: &'a [&'a str]) -> Option<(&'a str, &'static str)> {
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
