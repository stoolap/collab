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

//! The parts of one shell command: the program its words run, past the
//! wrappers before it, the command inside it, and its options.

use super::shell::{Word, starts};

pub(super) fn script_runner(word: &str) -> bool {
    matches!(program(word), "bash" | "sh" | "zsh" | "dash" | "eval")
}

/// A command's program as written, without its directory or `.exe`.
pub(super) fn program(word: &str) -> &str {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    name.strip_suffix(".exe").unwrap_or(name)
}

/// The short flags of a cluster such as python's `-Ic'print(1)'`, to the
/// first that takes the rest as its value (-c, -m, -W, -X) and with it:
/// `I`, `c`. None for a long option or a word that is no flag.
pub(super) fn short_flags(word: &str) -> impl Iterator<Item = char> + '_ {
    let mut valued = false;
    word.strip_prefix('-').filter(|r| !r.starts_with('-')).unwrap_or_default().chars().take_while(move |f| {
        let more = !valued;
        valued = matches!(f, 'c' | 'm' | 'W' | 'X');
        more
    })
}

/// A command's words without redirections or their targets.
pub(super) fn texts(cmd: &[Word]) -> Vec<&str> {
    cmd.iter()
        .enumerate()
        .filter_map(|(i, w)| match w {
            Word::Text(t, _) if !matches!(i.checked_sub(1).map(|p| &cmd[p]), Some(Word::Op(op)) if !starts(op)) => Some(t.as_str()),
            _ => None,
        })
        .collect()
}

/// Where in a command's words `args` its program is: past what only runs
/// it, a group's { or !, VAR=x, sudo, env, and their flags and their
/// flags' numbers or {} (timeout 10, nice -n 5, xargs -I {}).
pub(super) fn command_at(args: &[&str]) -> usize {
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
pub(super) fn lock_command_at(args: &[&str], mut at: usize) -> Result<usize, &'static str> {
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
pub(super) fn inner(name: &str, rest: &[&str]) -> Option<String> {
    match name {
        "eval" => Some(rest.join(" ")),
        _ => rest.iter().position(|a| a.starts_with('-') && !a.starts_with("--") && a.contains('c')).and_then(|i| rest.get(i + 1)).map(|s| s.to_string()),
    }
}

/// The commands find's -exec, -execdir, -ok and -okdir run, each to its
/// `;` or `+`.
pub(super) fn found_runs<'a>(rest: &'a [&'a str]) -> Vec<&'a [&'a str]> {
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

/// Whether setting `key` before a program can make it load or run another:
/// its search path, the dynamic loader's, a shell's startup file, or a
/// reader's preprocessor or configuration.
pub(super) fn loads_code(key: &str) -> bool {
    key == "PATH"
        || key.starts_with("LD_")
        || key.starts_with("DYLD_")
        || matches!(key, "BASH_ENV" | "ENV" | "GCONV_PATH" | "LESSOPEN" | "LESSCLOSE" | "RIPGREP_CONFIG_PATH" | "BAT_CONFIG_PATH" | "BAT_PAGER")
}

/// The command env's -S (--split-string) runs in a command's words `args`:
/// its string, then the words after it.
pub(super) fn split_env(args: &[&str]) -> Option<String> {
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

/// The directory that `env -C` before index `end` of `args` starts its
/// command in, and where that command is.
pub(super) fn env_start<'a>(args: &[&'a str], end: usize) -> Option<(&'a str, usize)> {
    let mut at = args[..end].iter().position(|a| program(a) == "env")? + 1;
    let mut dir = None;
    while let Some(a) = args.get(at) {
        match *a {
            "-C" | "--chdir" => {
                at += 1;
                dir = args.get(at).copied();
            }
            "-u" | "--unset" => at += 1,
            a if a.starts_with('-') => dir = a.strip_prefix("--chdir=").or_else(|| a.strip_prefix("-C")).or(dir),
            a if a.contains('=') => {}
            _ => break,
        }
        at += 1;
    }
    let at = at + command_at(args.get(at..)?);
    dir.filter(|_| at < args.len()).map(|dir| (dir, at))
}

pub(super) fn cargo_sub<'a>(rest: &[&'a str]) -> Option<&'a str> {
    rest.iter().copied().find(|a| !a.starts_with(['-', '+']))
}

/// The value cargo's `option` (`--manifest-path`, `--target-dir`) has in
/// `rest` before `--`, as `option x` or `option=x`; the last one wins.
pub(super) fn option_value<'a>(rest: &[&'a str], option: &str) -> Option<&'a str> {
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

/// Whether the shell's own `name` sets the variables its words name.
pub(super) fn sets_variables(name: &str) -> bool {
    matches!(name, "export" | "declare" | "typeset" | "readonly" | "local")
}

/// A command's words `args` past the shell's keywords before it (`do`, `!`).
pub(super) fn past_keywords<'a, 'b>(args: &'a [&'b str]) -> &'a [&'b str] {
    let keyword = |w: &&str| matches!(*w, "do" | "then" | "else" | "elif" | "if" | "while" | "until" | "{" | "!");
    &args[args.iter().take_while(|w| keyword(w)).count()..]
}

pub(super) fn short_has(flag: &str, c: char) -> bool {
    flag.strip_prefix('-').is_some_and(|a| !a.starts_with('-') && a.contains(c))
}
