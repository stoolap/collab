//! Plain commands for checking a small set of comparison commands. Collab
//! checks these strings, but runs the original command, not the plain form.

use super::writes::built;

fn word(s: &str) -> bool {
    !s.is_empty() && !s.starts_with('-') && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"_./-".contains(&b))
}

fn line(s: &str) -> Option<&str> {
    s.bytes().all(|b| b == b'\t' || b == b' ' || b.is_ascii_graphic()).then_some(s)
}

/// Only a single `merge-base` commit ID can fill the left end of a range.
/// In particular, no option, path, other shell command, or multi-ID output
/// can occupy that slot. An empty result also leaves a revision range.
pub(super) fn git_revision(command: &str) -> Option<String> {
    let (outer, sub) = line(command.trim_matches([' ', '\t']))?.split_once("$(")?;
    if !outer.ends_with([' ', '\t']) {
        return None;
    }
    let (inner, right) = sub.split_once(")..")?;
    let outer: Vec<_> = outer.split_ascii_whitespace().collect();
    let inner_words: Vec<_> = inner.split_ascii_whitespace().collect();
    if let ["git", "-C", dir, "log", "--oneline"] = outer.as_slice()
        && let ["git", "-C", from, "merge-base", left, tip] = inner_words.as_slice()
        && dir == from
        && [*dir, *left, *tip, right].into_iter().all(word)
    {
        Some(format!("{inner}; git -C {dir} log --oneline 0123456789012345678901234567890123456789..{right}"))
    } else {
        None
    }
}

/// These are built-program invocations, not reads. Keep them in the
/// worktree check, where the same invocations can run without expansion.
pub(super) fn built_comparison(command: &str) -> Option<String> {
    let command = command.trim_start_matches([' ', '\t']);
    if let Some(assignment) = command.strip_prefix("BIN=") {
        let (bin, call) = line(assignment)?.split_once(';')?;
        if word(bin) && built(bin) && call.split_ascii_whitespace().eq(["\"$BIN\"", "--version"]) {
            return Some(format!("{bin} --version"));
        }
    } else if let Some(loop_body) = command.strip_prefix("for q in ") {
        let (items, body) = line(loop_body)?.split_once(';')?;
        let (call, tail) = body.split_once(';')?;
        let mut call = call.split_ascii_whitespace();
        let bin = call.next().filter(|b| *b == "do").and_then(|_| call.next())?;
        if !word(bin) || !built(bin) || !call.eq(["--case", "\"$q\""]) || tail.trim_matches([' ', '\t']) != "done" {
            return None;
        }
        let mut commands = String::new();
        for (i, item) in items.split_ascii_whitespace().enumerate() {
            if i == 32 || !word(item) {
                return None;
            }
            if i != 0 {
                commands.push_str("; ");
            }
            commands.push_str(bin);
            commands.push_str(" --case ");
            commands.push_str(item);
        }
        if !commands.is_empty() {
            return Some(commands);
        }
    }
    None
}

#[cfg(test)]
#[test]
fn built_comparison_requires_the_value_next_to_the_equals_sign() {
    for space in [' ', '\t'] {
        let command = format!("BIN={space}../bob/target/release/prog; \"$BIN\" --version");
        assert_eq!(built_comparison(&command), None, "{command:?}");
    }
}
