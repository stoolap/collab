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

//! Where a shell command writes, and which credentials it reads: each path
//! is followed through the command's cd, variables and subshells.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use super::command::{cargo_sub, command_at, inner, loads_code, lock_command_at, option_value, past_keywords, program, sets_variables, split_env, texts};
use super::git::{git_one_dir, git_parts, git_reads, git_scratch_output, others_branch, standalone_repo};
use super::paths::{
    self, ANY, ASK_HINT, CREDENTIAL_NAMES, HOLDS_CREDENTIALS, PrivateSettings, collab_name, credential, credential_glob, credentials, credentials_refusal,
    in_tree, lexical, own_tree, person_file, private_settings, shut, trust_glob, under,
};
use super::reads::{awk_code, awk_program, compound_read, names_only, paths, pipes_to_xargs_read, read_option, read_override, reads, recursive, searches_here};
use super::refusals;
use super::runs::{edited, in_place_refusal};
use super::sed::{sed_in_place, sed_written};
use super::shell::{
    Dollar, Word, braces, closing, command_slice, command_tail, dollars, group_start, joined, mktemp_dir, read_group, shell_words, simple_group_source, starts,
    substitutions,
};
use super::{main_build_text, main_target};

fn literal_path(path: &str) -> bool {
    !path.is_empty() && !path.starts_with(['-', '~']) && !path.contains(['$', '`', '*', '?', '[', ']', '{', '}', '\n', '\r'])
}

pub(super) fn literal_scratch_path(path: &str) -> bool {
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

pub(super) fn scratch_path(path: &str) -> bool {
    if !literal_scratch_path(path) {
        return false;
    }
    let path = Path::new(path);
    let Some(root) = paths::real(Path::new("/tmp"), 0) else { return false };
    let Some(target) = paths::real(path, 0) else { return false };
    let in_worktree = |path: &Path, root: &Path| path.ancestors().take_while(|p| *p != root).any(|p| p.join(".git").exists());
    target != root && under(&target, &root) && !in_worktree(&target, &root) && !in_worktree(&lexical(path), Path::new("/tmp"))
}

/// A named file in a standalone clone inside this member's account scratch.
/// No links into or out of the clone, Git metadata, or the real project.
fn scratch_clone_file(data: &Path, own: Option<&Path>, file: &Path) -> Option<()> {
    let (root, real_root) = crate::platform::scratch::checked_tmp_member(data, own?.file_name()?)?;
    let written = lexical(file);
    let relative = written.strip_prefix(&root).ok()?;
    let target = paths::real(file, 0)?;
    if relative.iter().any(|part| part.eq_ignore_ascii_case(".git")) || target != real_root.join(relative) {
        return None;
    }
    let repo = written.parent()?.ancestors().take_while(|path| *path != root).find(|path| std::fs::symlink_metadata(path.join(".git")).is_ok())?;
    let project = std::fs::read_to_string(data.join("root")).ok()?;
    let project = Path::new(project.strip_suffix('\n')?);
    let project = project.is_absolute().then(|| std::fs::canonicalize(project).ok()).flatten()?;
    (!under(&target, &project) && standalone_repo(repo.to_str()?)).then_some(())
}

pub(super) type ShellVar<'a> = Option<&'a dyn Fn(&str) -> Option<String>>;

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
pub(super) fn shell_write(
    data: &Path,
    name: Option<&str>,
    cwd: &Path,
    home: Option<&Path>,
    command: &str,
    env: ShellVar<'_>,
) -> Option<(String, Option<String>)> {
    let own = own_tree(data, name, cwd);
    let shell_home = env.and_then(|var| var("HOME").or_else(|| cfg!(windows).then(|| var("USERPROFILE")).flatten())).map(PathBuf::from);
    writes(data, own.as_deref(), cwd, shell_home.as_deref().or(home), Some(cwd.to_path_buf()), command, 0, env, None)
}

#[cfg(test)]
pub(super) fn redirected(data: &Path, name: Option<&str>, cwd: &Path, home: Option<&Path>, command: &str) -> Option<String> {
    shell_write(data, name, cwd, home, command, None).map(|(reason, _)| reason)
}

/// Word `t` with a leading `~`, `$HOME`, `${HOME}` or `$NAME` put in, as
/// the shell would: a NAME set earlier in the command (`vars`, where
/// `$PWD` and `$OLDPWD` follow its cd, none when this cannot tell where;
/// before one, `$PWD` is `pwd`), else the one in this process's
/// environment. None when it starts with a variable this cannot tell. On
/// Windows `$USERPROFILE` is the home too, and Git Bash's /c/ is C:/.
pub(super) fn expand(t: &str, vars: &[(String, Option<String>)], home: Option<&Path>, pwd: Option<&Path>, env: ShellVar<'_>) -> Option<String> {
    let t = if t == "~" || t.starts_with("~/") {
        format!("{}{}", home?.to_string_lossy(), &t[1..])
    } else if let Some(v) = t.strip_prefix('$') {
        let (var, rest) = variable(v)?;
        value(var, vars, home, pwd, env)?.0 + rest
    } else {
        t.to_owned()
    };
    Some(drive(t))
}

/// The variable that `v`, what follows a `$`, names, and the text after it.
fn variable(v: &str) -> Option<(&str, &str)> {
    match v.strip_prefix('{') {
        Some(b) => b.split_once('}'),
        None => Some(v.split_at(v.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(v.len()))),
    }
}

/// What `expand` puts in for variable `var`, and how many of `vars` were
/// set before it.
fn value(var: &str, vars: &[(String, Option<String>)], home: Option<&Path>, pwd: Option<&Path>, env: ShellVar<'_>) -> Option<(String, usize)> {
    if let Some(i) = vars.iter().rposition(|(n, _)| n == var) {
        return Some((vars[i].1.clone()?, i));
    }
    let shown = |p: Option<&Path>| p.map(|p| p.to_string_lossy().into_owned());
    let value = match var {
        "PWD" => shown(pwd),
        "" => None,
        _ if env.is_some() => env.and_then(|get| get(var)),
        _ if var == "HOME" || cfg!(windows) && var == "USERPROFILE" => shown(home),
        _ => std::env::var(var).ok(),
    }?;
    Some((value, 0))
}

/// What a path holds that can name more than one, once its values are put in.
const OPEN: [char; 5] = [ANY, '*', '?', '[', '{'];

/// Puts in what the shell expands in a word. Only the credential and trust
/// checks read it: their refusals show no path, so no value.
struct PutIn<'a> {
    home: Option<&'a Path>,
    pwd: Option<&'a Path>,
    env: ShellVar<'a>,
    /// How many more values it puts in: a value can hold a variable too.
    left: u32,
    /// Whether it wrote a choice, as a brace: `{value,default}`.
    choices: bool,
}

impl PutIn<'_> {
    /// Word `t` with each expansion put in. One this cannot tell is `ANY`.
    /// `${D:-x}` is a choice of D and x, `${D%x}` of D and `ANY`.
    fn word(&mut self, t: &str, vars: &[(String, Option<String>)]) -> String {
        let in_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let mut out = String::with_capacity(t.len());
        let mut rest = t;
        while let Some(at) = rest.find(['$', '`']) {
            out.push_str(&rest[..at]);
            let from = &rest[at..];
            let b = from.as_bytes();
            // how long the expansion is, its variable, and what changes that
            let (len, name, change) = match b {
                [b'`', ..] => (closing(b, 1, b'`') + 1, "", ""),
                [_, b'(', ..] => (closing(b, 2, b')') + 1, "", ""),
                [_, b'{', ..] => {
                    let mut depth = 0;
                    let end = b.iter().position(|c| {
                        match c {
                            b'{' => depth += 1,
                            b'}' => depth -= 1,
                            _ => {}
                        }
                        *c == b'}' && depth == 0
                    });
                    let end = end.unwrap_or(b.len());
                    let (name, change) = from[2..end].split_at(from[2..end].find(|c| !in_name(c)).unwrap_or(end - 2));
                    (end + 1, name, change)
                }
                [_, c, ..] if in_name(*c as char) => {
                    let end = from[1..].find(|c| !in_name(c)).map_or(b.len(), |n| n + 1);
                    (end, &from[1..end], "")
                }
                // a value that ends so was a $(…): D=$(x)
                [_] | [_, b'@' | b'*' | b'#' | b'?' | b'-' | b'$' | b'!', ..] => (2, "", ""),
                _ => {
                    out.push('$');
                    rest = &from[1..];
                    continue;
                }
            };
            rest = from.get(len..).unwrap_or_default();
            let known = if self.left == 0 || name.is_empty() { None } else { value(name, vars, self.home, self.pwd, self.env) };
            let known = known.map(|(value, before)| {
                self.left -= 1;
                // P=../$D: D is what it was when P was set
                self.word(&value, &vars[..before])
            });
            let operand = change.strip_prefix(':').unwrap_or(change);
            let other = match operand.chars().next() {
                None | Some('?') => None,
                Some('-' | '=' | '+') if self.left > 0 => {
                    self.left -= 1;
                    Some(self.word(&operand[1..], vars))
                }
                Some(_) => known.is_some().then(|| ANY.to_string()),
            };
            let mut any = [0; 4];
            let put = known.as_deref().unwrap_or(ANY.encode_utf8(&mut any));
            match other {
                None => out.push_str(put),
                Some(other) => {
                    self.choices = true;
                    out.extend(["{", put, ",", &other, "}"]);
                }
            }
        }
        out.push_str(rest);
        out
    }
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

/// Variable `name`, when the command set it before, is unknown from now on.
fn forget(vars: &mut Vec<(String, Option<String>)>, exported: &mut Option<Exported>, name: &str) {
    for vars in std::iter::once(vars).chain(exported.as_mut().map(|e| &mut e.vars)) {
        if vars.iter().any(|(n, _)| n == name) {
            vars.push((name.to_owned(), None));
        }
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
    // name is one, a variable, ~, a brace or a glob is put in first, or
    // `here` is in one
    let named = |inside: bool, t: &str| inside || t.starts_with('~') || t.contains(['$', '`', '{', '*', '?', '[']) || t.split(['/', '\\']).any(credential_name);
    // where `t` from `here` is, when it is a file this can tell, and its
    // part from a glob on: a glob, also one a variable holds, reaches what
    // is under the part before it (~/.collab/*/*/rules)
    let split_at = |here: &Option<PathBuf>, t: &str, vars: &[(String, Option<String>)]| {
        let mut t = expand(t, vars, home, here.as_deref(), env)?;
        if t.starts_with("/dev/") || t.starts_with(['~', '$', '`']) {
            return None;
        }
        let pattern = t.find(['*', '?', '[', ANY]).map(|g| t.split_off(t[..g].rfind('/').map_or(0, |s| s + 1)));
        let place = match here {
            // as given, ../ and all: `shut` reads it past a symlink
            Some(h) => h.join(&t),
            // from where this cannot tell: only a whole path is known
            None if Path::new(&t).is_absolute() => PathBuf::from(t),
            None => return None,
        };
        Some((place, pattern))
    };
    let at = |here: &Option<PathBuf>, t: &str, vars: &[(String, Option<String>)]| split_at(here, t, vars).map(|(place, _)| place);
    let words = shell_words(command);
    // read only for a $ or a { in a word that a decision needs whole
    let dollars = std::cell::LazyCell::new(|| dollars(command));
    // the index in `words` of the word that `t` is a part of
    let word_of = |t: &str| words.iter().position(|w| matches!(w, Word::Text(w, _) if w.as_bytes().as_ptr_range().contains(&t.as_ptr())));
    // whether search `name`, the word `first` past `prefix`, reads the
    // directory it runs in. xargs gives its command no input, and the
    // paths it reads, but for -I: that puts them where the command says
    let here_searched = |name: &str, first: &str, prefix: &[&str]| {
        if !matches!(name, "rg" | "grep" | "egrep" | "fgrep" | "ag" | "ack") {
            return false;
        }
        let Some(at) = word_of(first) else { return false };
        let xargs = prefix.iter().any(|w| program(w) == "xargs");
        if xargs && !prefix.iter().any(|w| ["-I", "-i", "--replace"].iter().any(|option| w.starts_with(option))) {
            return false;
        }
        let before = words[..at].iter().rposition(|w| matches!(w, Word::Op(op) if starts(op))).map_or(&[][..], |op| &words[..=op]);
        // `|&` is two operators, and a line can end at a `|`
        let from = before.iter().rev().find(|w| !matches!(w, Word::Op(op) if op == "&" || op == "\n"));
        searches_here(name, &words[at + 1..], !xargs && matches!(from, Some(Word::Op(op)) if op == "|"))
    };
    // `t`, a part of word `at`, with what the shell expands put in, and
    // whether a brace in it is a choice of `PutIn`
    let whole_text = |here: &Option<PathBuf>, at: Option<usize>, t: &str, vars: &[(String, Option<String>)]| {
        let whole = at.filter(|_| t.ends_with('$') || t.contains('`')).map_or(Cow::Borrowed(t), |at| joined(&words, at, t));
        let mut put = PutIn { home, pwd: here.as_deref(), env, left: 64, choices: whole.contains("{,") && whole.contains(ANY) };
        // a $ that ends the word as written is text: rg 'x$' src
        let (text, end) = whole.strip_suffix('$').map_or((&*whole, ""), |text| (text, "$"));
        (put.word(text, vars) + end, put.choices)
    };
    // whether `test` takes a path that `t` from `here` can be, given as
    // `split_at` does. This reads the command as written: it stops a
    // mistake and a plain form. A program that makes the path when it runs
    // (python3 -c) and a value with a / or .. that this cannot tell pass
    let judge = |here: &Option<PathBuf>, t: &str, vars: &[(String, Option<String>)], test: &mut dyn FnMut(&Path, Option<&str>) -> bool| {
        let mut one = |t: &str| split_at(here, t, vars).is_some_and(|(place, pattern)| test(&place, pattern.as_deref()));
        // a cd went to where a variable or a glob says
        let loose = here.as_ref().and_then(|h| h.to_str()).filter(|h| h.contains(OPEN));
        if loose.is_none() && !t.contains(['$', '{', '`']) {
            return one(t);
        }
        let at = word_of(t);
        let (mut text, choices) = whole_text(here, at, t, vars);
        // a word that is only unknown can be any path: cat "$f"
        if loose.is_none() && text.chars().all(|c| c == ANY) {
            return false;
        }
        if let Some(here) = loose.filter(|_| !text.starts_with(['/', '~'])) {
            text = format!("{here}/{text}");
        }
        // the shell keeps a brace in quotes as text: rg '/{2,}' src
        let quoted = || !choices && loose.is_none() && at.is_some_and(|at| !dollars.contains(&(at, Dollar::Brace)));
        if !text.contains('{') || quoted() {
            return one(&text);
        }
        // too many words to judge each one is refused as one that reaches
        let made = braces(&text);
        made.wide || made.words.iter().any(|t| one(t))
    };
    let reaches = |here: &Option<PathBuf>, t: &str, vars: &[(String, Option<String>)], deep| {
        judge(here, t, vars, &mut |place, pattern| match pattern {
            None => credential(creds(), place, deep),
            // an unknown name right under / is more often a search's
            // pattern than a directory: rg "/$name" src
            Some(pattern) => credential_glob(creds(), place, pattern, deep && !(pattern.starts_with(ANY) && place == Path::new("/"))),
        })
    };
    // the person's settings that `t` names only once its variables, braces
    // or globs are put in; `lists` for a program that only names files
    let hidden = |here: &Option<PathBuf>, t: &str, vars: &[(String, Option<String>)], lists: bool| {
        let mut found = None;
        judge(here, t, vars, &mut |place, pattern| {
            found = match pattern {
                None => private_settings(data, place),
                Some(pattern) => (!lists && trust_glob(data, place, pattern)).then_some(PrivateSettings::Trust),
            };
            found.is_some()
        });
        found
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
    let misplaced = |step: usize, here: &Option<PathBuf>, key: &str, text: &str, vars: &[(String, Option<String>)], live: bool| {
        if !BUILD_PLACES.contains(&key) || text.is_empty() {
            return None;
        }
        let member = own?.file_name()?;
        let (base, root) = crate::platform::scratch::build_base(data)?.ok().zip(crate::platform::scratch::build_root(data)?.ok())?;
        let mut expanded = expand(text, vars, home, here.as_deref(), env);
        if live && let Some(path) = mktemp_dir(expanded.as_deref().unwrap_or(text)) {
            expanded = Some(drive(path.to_owned()));
        }
        if live
            && expanded.is_none()
            && let Some((name, fallback)) = text.strip_prefix("${").and_then(|s| s.strip_suffix('}')).and_then(|s| s.split_once(":-"))
            && key == name
            && key != "--target-dir"
            && (fallback.is_empty() || ((fallback.starts_with('/') || Path::new(fallback).is_absolute()) && literal_path(fallback)))
        {
            let prior = value(name, vars, home, here.as_deref(), env);
            // A value set by an expression this rule cannot follow is not known to be unset.
            if prior.is_some() || !vars.iter().any(|(key, _)| key == name) {
                let set = prior.map(|(v, _)| v).filter(|v| !v.is_empty()).unwrap_or_else(|| fallback.to_owned());
                if set.is_empty() {
                    return None;
                }
                expanded = Some(drive(set));
            }
        }
        let to = expanded
            .filter(|v| !v.contains(['$', '`']))
            .map(PathBuf::from)
            .and_then(|v| if v.is_absolute() { Some(v) } else { here.as_ref().map(|h| h.join(v)) });
        if to.as_ref().is_some_and(|to| under(&lexical(to), &lexical(&base))) {
            return None;
        }
        // an unquoted $(…) is split off: only its $ is left here
        let value = if text.ends_with('$') { format!("{text}(…)") } else { text.to_owned() };
        let way = match to {
            Some(_) => {
                format!(". Remove it, or use a folder under {}. If that folder is short of space, post it in the group.", root.join(member).display())
            }
            None => ", and collab cannot resolve that path. Write the path without a variable.".into(),
        };
        Some(format!("Command {step} sets {key} to {value}. The person keeps builds under {}{way}", base.display()))
    };
    // the same for each place a command's words `args` set
    let misplaced_in = |step: usize, here: &Option<PathBuf>, args: &[&str], vars: &[(String, Option<String>)], exported: &Option<Exported>, live: bool| {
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
        words.chain(target.map(|t| ("--target-dir", t))).find_map(|(key, value)| misplaced(step, here, key, value, &known, live)).or_else(|| {
            args[..own].iter().filter_map(|a| a.split_once('=')).find_map(|(key, value)| {
                let why = misplaced(step, here, key, value, &known, live);
                let value = expand(value, &known, home, here.as_deref(), env);
                known.push((key.to_owned(), value));
                why
            })
        })
    };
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
    // where the credential check reads a relative path from, when the cd
    // there named a variable or a glob: `here` keeps those as written
    let mut loose: Option<PathBuf> = None;
    while !remaining.is_empty() {
        match paren.take() {
            Some("(") => outer.push((here.clone(), vars.len(), exported.clone(), inside, loose.clone())),
            Some(_) => {
                if let Some((h, n, e, i, l)) = outer.pop() {
                    (here, inside, loose) = (h, i, l);
                    vars.truncate(n);
                    exported = e;
                }
            }
            None => {}
        }
        let base = words.len() - remaining.len();
        if group_start(remaining) && !rebound && simple_group_source(command_tail(command, base)) {
            let dollar = |i, kind| dollars.contains(&(base + i, kind));
            let mut denied = None;
            let group = read_group(remaining, dollar, |args, var| {
                let Some((&name, rest)) = args.split_first() else { return false };
                if vars.iter().chain(exported.iter().flat_map(|e| &e.vars)).any(|(key, _)| loads_code(key) || read_override(name, key) || key == "IFS")
                    || exported.iter().flat_map(|e| &e.names).any(|key| loads_code(key) || read_override(name, key) || key == "IFS")
                {
                    return false;
                }
                let search = here_searched(name, name, &[]);
                let deep = search || recursive(name, rest);
                let mut safe_path = |arg: &str| {
                    let (spot, known) = (if loose.is_some() { &loose } else { &here }, exported.as_ref().map_or(&vars, |e| &e.vars));
                    if (!names_only(name) || deep) && (deep || named(inside, arg)) && reaches(spot, arg, known, deep) {
                        denied = Some(if deep && !reaches(spot, arg, known, false) {
                            format!("Command {} ({name}) reads {HOLDS_CREDENTIALS}", step + 1)
                        } else {
                            credentials_refusal(command, arg)
                        });
                        return false;
                    }
                    at(&here, arg, &vars).is_none_or(|path| private_settings(data, &path).is_none())
                };
                (!search || safe_path(".")) && compound_read(args, var, safe_path)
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
        // where the credential and trust checks start, and the variables
        // they put in: those of an export too
        let (spot, known) = (if loose.is_some() { &loose } else { &here }, exported.as_ref().map_or(&vars, |e| &e.vars));
        // the words that name a path only once something is put in
        let unclear = |t: &str| loose.is_some() || t.contains(['$', '`', '{', '*', '?', '[']);
        for (i, w) in cmd.iter().enumerate() {
            if let (Word::Op(op), Some(Word::Text(t, _))) = (w, cmd.get(i + 1))
                && matches!(op.as_str(), "<" | ">" | ">>" | ">|" | "&>" | "&>>" | ">&")
            {
                if op != "<" && blind(&here, t, &vars) {
                    let args = texts(cmd);
                    return deny(unplaced(step + 1, args.get(command_at(&args)).map_or("redirect", |p| program(p)), t));
                }
                let a = at(&here, t, &vars);
                if let Some(settings) = a.as_ref().and_then(|a| private_settings(data, a)) {
                    return Some((settings.message(false), None));
                }
                if named(inside, t) && reaches(spot, t, known, false) {
                    return Some((credentials_refusal(command, t), None));
                }
                if unclear(t)
                    && let Some(settings) = hidden(spot, t, known, false)
                {
                    return Some((settings.message(false), None));
                }
                if op != "<"
                    && let Some(a) = a
                    && ours(&a)
                {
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
            if let Some(why) = misplaced_in(step + 1, &here, &args, &vars, &exported, !kept && !keeps_dollar()) {
                return deny(why);
            }
            kept |= keeps_dollar();
            for (n, v) in args.iter().filter_map(|a| a.split_once('=')) {
                // D+=x is D=${D}x
                let (n, v) = n.strip_suffix('+').map_or((n, Cow::Borrowed(v)), |n| (n, Cow::Owned(format!("${{{n}}}{v}"))));
                let v = &*v;
                if let Some(e) = &mut exported {
                    let v = expand(v, &e.vars, home, e.here.as_deref(), env).unwrap_or_else(|| v.to_owned());
                    e.vars.push((n.to_owned(), Some(v)));
                }
                // D=~/.collab/p: what ~ or $HOME is, as the shell puts it in
                let v = expand(v, &vars, home, here.as_deref(), env).unwrap_or_else(|| v.to_owned());
                vars.push((n.to_owned(), Some(v)));
            }
            // D=(…): what the list holds is not followed
            if matches!(after.first(), Some(Word::Op(op)) if op == "(")
                && let Some(n) = args.last().and_then(|a| a.strip_suffix('='))
            {
                forget(&mut vars, &mut exported, n);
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
        let read_only =
            parses || reads(name, rest) && (name != "go" || (first == "go" && prefix.is_empty())) && (!patch || patch_here.is_some() || here.is_none());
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
        let opens = matches!(name, "cd" | "cp" | "dd" | "tar" | "zip") || (read_only && (patch || !matches!(name, "cargo" | "git" | "echo" | "printf")));
        if opens
            && let Some(settings) = rest.iter().copied().flat_map(paths).filter(|t| !t.starts_with('-')).find_map(|t| {
                let settings = |from| at(from, t, &vars).and_then(|p| private_settings(data, &p));
                settings(&here).or_else(|| if patch { settings(&patch_here) } else { None })
            })
        {
            return Some((settings.message(false), None));
        }
        // a credential read, or a directory that holds one read whole; a
        // name printed or listed reads none
        let search = here_searched(name, first, prefix);
        let deep = search || recursive(name, rest) || name == "find" && pipes_to_xargs_read(after);
        // the directory it runs in, when it names no other
        let implicit_root = (search
            || name == "find" && deep && rest.iter().find(|&&arg| !matches!(arg, "-H" | "-L" | "-P")).is_none_or(|arg| arg.starts_with('-') || *arg == "!"))
        .then_some(".");
        if (!names_only(name) || deep)
            && let Some(t) = args
                .iter()
                .copied()
                .flat_map(paths)
                .chain(implicit_root)
                .filter(|t| !t.starts_with('-') && (deep || named(inside, t)))
                .find(|t| reaches(spot, t, known, deep) || patch && reaches(&patch_here, t, known, deep))
        {
            // a search over a directory that holds one wants a smaller directory
            if deep && !reaches(spot, t, known, false) {
                return Some((format!("Command {step} ({name}) reads {HOLDS_CREDENTIALS}"), None));
            }
            return Some((format!("Command {step} ({name}): {}", credentials_refusal(command, t)), None));
        }
        if opens
            && let Some(settings) = rest
                .iter()
                .copied()
                .flat_map(paths)
                .filter(|t| !t.starts_with('-') && unclear(t))
                .find_map(|t| hidden(spot, t, known, names_only(name)).or_else(|| if patch { hidden(&patch_here, t, known, false) } else { None }))
        {
            return Some((settings.message(false), None));
        }
        let effect = read_option(name, prefix, rest)
            .or_else(|| vars.iter().find(|(key, _)| read_override(name, key)).map(|(key, _)| (key.as_str(), "can change how the program runs")))
            .or_else(|| {
                if name != "go" {
                    return None;
                }
                exported.as_ref()?.names.iter().find(|key| read_override(name, key)).map(|key| (key.as_str(), "can change how the program runs"))
            });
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
        if let Some(why) = misplaced_in(step, &here, &args, &vars, &exported, !kept && !keeps_dollar()) {
            return deny(why);
        }
        // what lets a write into /tmp through goes by the values of now
        let (now, now_here) = exported.as_ref().map_or((&vars, &here), |e| (&e.vars, &e.here));
        // the one path that `t`, a part of a word of this command, surely is
        // to the shell: a $ of it is put in, its value is known, and with no
        // quotes around it that value stays one word
        let whole = |t: &str| {
            if t.contains('$') {
                let at = word_of(t)?;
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
            let plain_sed = editor == "sed" && matches!(edits, ["-i", _, tail @ ..] if tail == files.as_slice());
            let scratch = |file: &str| {
                let Some(file) = whole(file).map(PathBuf::from) else { return false };
                let file = if file.is_absolute() {
                    file
                } else {
                    match (now_here, &started) {
                        (Some(h), Some(s)) if h == s => h.join(file),
                        _ => return false,
                    }
                };
                let Some(path) = file.to_str().filter(|path| literal_scratch_path(path)) else { return false };
                !ours(&file) && !shut(&file) && (scratch_path(path) || plain_sed && scratch_clone_file(data, own, &file).is_some())
            };
            if files.is_empty() {
                return deny(in_place_refusal(editor));
            }
            if let Some(file) = files.into_iter().find(|file| !scratch(file)) {
                return deny(format!("Cannot verify {file} as scratch. {}", in_place_refusal(editor)));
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
                let open = rest.first().filter(|t| !t.starts_with('-') && unclear(t)).and_then(|t| {
                    let text = expand(&whole_text(spot, word_of(t), t, known).0, known, home, spot.as_deref(), env)?;
                    Some(spot.as_ref()?.join(text))
                });
                if let Some(e) = &mut exported {
                    let to = went(&e.here, &e.vars);
                    e.vars.push(("OLDPWD".into(), shown(&e.here)));
                    e.vars.push(("PWD".into(), shown(&to)));
                    e.here = to;
                }
                let to = went(&here, &vars);
                loose = open.filter(|open| to.as_ref() != Some(open));
                vars.push(("OLDPWD".into(), shown(&here)));
                vars.push(("PWD".into(), shown(&to)));
                inside = held(&to) || loose.is_some();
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
            let sets = matches!(*first, "for" | "select" | "read" | "mapfile" | "readarray" | "unset" | "let" | "eval" | "source" | ".")
                || (*first == "printf" && rest.first() == Some(&"-v"));
            rebound |= sets;
            if sets {
                // the name one of these sets no longer has the value before
                rest.iter().for_each(|n| forget(&mut vars, &mut exported, n));
            }
            if sets_variables(first) {
                kept |= keeps_dollar();
                let e = exported.get_or_insert_with(|| Exported { vars: vars.clone(), here: here.clone(), names: Vec::new() });
                // the shell puts variables in all the words before it sets one
                let set = rest.iter().filter_map(|a| a.split_once('='));
                let set: Vec<_> = set
                    .map(|(key, value)| (key.to_owned(), Some(expand(value, &e.vars, home, e.here.as_deref(), env).unwrap_or_else(|| value.to_owned()))))
                    .collect();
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

/// The variables and cargo's option that say where a build writes.
const BUILD_PLACES: [&str; 4] = ["CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR", "TMPDIR", "--target-dir"];

/// Whether a program is one a build made (target/release/collab): running
/// what was built in main is how it is tried.
pub(super) fn built(program: &str) -> bool {
    Path::new(program).components().any(|c| c.as_os_str() == "target")
}

/// Where a cp's words `rest` write: its -t directory (-t dir, -tdir), else
/// its last path.
pub(super) fn copied_to<'a>(rest: &[&'a str]) -> Option<&'a str> {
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

/// Whether `name` is a PowerShell command that writes the file it names,
/// as tee does; PowerShell takes a name in any letter case.
pub(super) fn ps_writer(name: &str) -> bool {
    ["set-content", "add-content", "out-file", "tee-object"].iter().any(|w| name.eq_ignore_ascii_case(w))
}

/// The file a PowerShell writer's words `rest` name: what follows -Path,
/// -LiteralPath or -FilePath, else its first word that is no flag nor
/// follows one (-Value x).
pub(super) fn ps_written<'a>(rest: &[&'a str]) -> Option<&'a str> {
    let flag = |a: &str| ["-path", "-literalpath", "-filepath"].iter().any(|f| a.eq_ignore_ascii_case(f));
    let after = rest.iter().position(|a| flag(a)).and_then(|i| rest.get(i + 1));
    let free = |i: &usize| !rest[*i].starts_with('-') && !i.checked_sub(1).is_some_and(|p| rest[p].starts_with('-'));
    after.copied().or_else(|| (0..rest.len()).find(free).map(|i| rest[i])).or_else(|| rest.iter().copied().find(|a| !a.starts_with('-')))
}
