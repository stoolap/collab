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
mod command;
mod expand;
mod git;
mod hook;
mod loop_guard;
mod paths;
pub(crate) mod permit;
mod reads;
pub mod refusals;
mod runs;
mod sed;
mod shell;
mod shell_compare;
pub(crate) mod task_gate;
mod waits;
mod writes;

use command::{command_at, lock_command_at, program, script_runner, texts};
pub(crate) use hook::{MOVE_ASK, RULE_ASK};
pub use hook::{hook, hook_with_lock, unread};
use loop_guard::looped;
pub use loop_guard::{LOOP, call_key, keep_loop};
pub use paths::asked;
pub(crate) use paths::in_tree;
use paths::{ASK_HINT, closed, patched, resolve};
pub(crate) use reads::read_exception;
use runs::runs_in;
pub(crate) use shell::{Word, argv_words, command_words, direct_lock, literal_argv, shell_words, starts as starts_shell_command, substitutions};
use shell::{shell_words_with_patches, starts};
use waits::waits;
use writes::{ShellVar, shell_write};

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

/// The defaults of older releases, byte for byte. When `DEFAULT` changes,
/// its old text goes here.
const OLD_DEFAULTS: [&str; 1] = [
    // 338ad1c2c (0.1.0), until 730ed382c
    "\
# A rule a line: TOOL | TEXT | MESSAGE. A member's call of TOOL whose input
# holds TEXT is refused with MESSAGE before it runs; an empty TEXT refuses
# every call of TOOL. For Bash the input is its command, for another tool its
# arguments as JSON. Members see a change from their next call on.
Bash | sed -i | Change files with your Edit or Write tool, not sed: each change then stays one exact, reviewable edit.
Bash | sed --in-place | Change files with your Edit or Write tool, not sed: each change then stays one exact, reviewable edit.
Bash | perl -pi | Change files with your Edit or Write tool, not perl: each change then stays one exact, reviewable edit.
Bash | git stash pop | Never pop the shared stash: another session's entry may be on top. Set work aside with a WIP commit.
",
];

/// Writes a new group's rules file, and renews one that is still an older
/// release's default: true then. Any other file is the person's own and
/// stays; one that cannot be read `read` reports.
pub(crate) fn write_default(data: &Path) -> std::io::Result<bool> {
    let path = data.join(FILE);
    let now = match std::fs::read(&path) {
        Ok(now) => now,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return std::fs::write(&path, DEFAULT).map(|()| false),
        Err(_) => return Ok(false),
    };
    if !OLD_DEFAULTS.iter().any(|old| old.as_bytes() == now) {
        return Ok(false);
    }
    // a link stays one: the file it names is replaced
    let path = path.canonicalize()?;
    let mut new = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(data))?;
    std::io::Write::write_all(&mut new, DEFAULT.as_bytes())?;
    new.as_file().set_permissions(path.metadata()?.permissions())?;
    new.as_file().sync_all()?;
    new.persist(&path)?;
    Ok(true)
}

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

const UNREAD: &str = "collab could not read this tool call. Tell the person.";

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
