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

//! The programs no member may run: an edit in place, a pop of the shared
//! stash, a push onto main, and collab's commands that only the person runs.

use std::path::Path;

use super::PAIRING;
use super::command::{command_at, found_runs, inner, lock_command_at, past_keywords, program, split_env, texts};
use super::git::{pushes_main, stash_popped};
use super::paths::mcp_settings_message;
use super::sed::{sed_in_place, sed_runs, sed_words, sed_written};
use super::shell::{Word, shell_words, starts, substitutions};
use super::writes::scratch_path;

/// Why a Bash `command` is refused for what it runs: a file changed in
/// place (sed -i, perl -i, ruby -i, awk -i inplace), a change no Edit shows,
/// or the shared stash popped. Read a word at a time, so `sed -Ei`,
/// `sudo sed -i`, `bash -c 'sed -i …'` and `find -exec sed -i` are found,
/// and `grep "sed -i"` is no call of sed.
pub(super) fn runs(command: &str, depth: u32) -> Option<String> {
    runs_in(command, depth, false)
}

/// `runs`, where `placed` says that `writes` judged each in-place edit by
/// where its files are; only find's are left.
pub(super) fn runs_in(command: &str, depth: u32, placed: bool) -> Option<String> {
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

pub(super) fn in_place_refusal(name: &str) -> String {
    format!("Change files with your Edit or Write tool (apply_patch on Codex), not {name} in place: each change then stays one exact, reviewable edit.")
}

/// The files program `name` with words `rest` edits in place; None when it
/// edits none. No files when this cannot tell: none is named, or sed's
/// script comes from a file, runs a command or writes another file, or a
/// backup goes to another directory (`-i/dir/*`).
pub(super) fn edited<'a>(name: &str, rest: &[&'a str]) -> Option<Vec<&'a str>> {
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
