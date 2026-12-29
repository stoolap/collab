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

//! Whether a command leaves a shell or an interpreter open to type into,
//! where no rule sees what is typed.

use super::command::{command_at, lock_command_at, program, short_flags, texts};
use super::shell::{Word, shell_words_with_stdin, starts};

/// Why an OpenAI member's `command` is refused for what it leaves open: one
/// of its commands is a shell or an interpreter with no script and no
/// input of its own (`sh`, `bash -i`, `python3`), or one kept open after
/// its script (`python3 -i x.py`), there to be typed into, with nothing to
/// type into it (a live run showed it). One fed by a pipe, a heredoc or a
/// file (`python3 - <<EOF`) ends by itself. Only these programs are known:
/// it says why to the member, and what holds the rest (`cat | sh`, a
/// screen editor, another REPL) is its shell, which gives no command a
/// terminal.
pub(super) fn waits(command: &str, inherited_stdin: bool) -> Option<String> {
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
