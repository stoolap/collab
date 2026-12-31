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

//! What the shell puts in a word before a command gets it: the home and
//! the values of variables.

use std::path::Path;

use super::paths::ANY;
use super::shell::closing;
use super::writes::ShellVar;

/// Whether `user` is who runs collab: `~user` is then the home.
fn own_name(user: &str, home: Option<&Path>, env: ShellVar<'_>) -> bool {
    let is = |key: &str| env.map_or_else(|| std::env::var(key).ok(), |get| get(key)).is_some_and(|name| name == user);
    home.and_then(Path::file_name).is_some_and(|name| name == user) || is("USER") || is("LOGNAME")
}

/// Word `t` with a leading `~`, `~user`, `$HOME`, `${HOME}` or `$NAME` put in, as
/// the shell would: a NAME set earlier in the command (`vars`, where
/// `$PWD` and `$OLDPWD` follow its cd, none when this cannot tell where;
/// before one, `$PWD` is `pwd`), else the one in this process's
/// environment. None when it starts with a variable this cannot tell. On
/// Windows `$USERPROFILE` is the home too, and Git Bash's /c/ is C:/.
pub(super) fn expand(t: &str, vars: &[(String, Option<String>)], home: Option<&Path>, pwd: Option<&Path>, env: ShellVar<'_>) -> Option<String> {
    let tilde = t.strip_prefix('~').map(|t| t.split_at(t.find('/').unwrap_or(t.len())));
    let t = if let Some((user, rest)) = tilde
        && (user.is_empty() || own_name(user, home, env))
    {
        format!("{}{rest}", home?.to_string_lossy())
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
pub(super) fn value(var: &str, vars: &[(String, Option<String>)], home: Option<&Path>, pwd: Option<&Path>, env: ShellVar<'_>) -> Option<(String, usize)> {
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
pub(super) const OPEN: [char; 5] = [ANY, '*', '?', '[', '{'];

/// Puts in what the shell expands in a word. Only the credential and trust
/// checks read it: their refusals show no path, so no value.
pub(super) struct PutIn<'a> {
    pub(super) home: Option<&'a Path>,
    pub(super) pwd: Option<&'a Path>,
    pub(super) env: ShellVar<'a>,
    /// How many more values it puts in: a value can hold a variable too.
    pub(super) left: u32,
    /// Whether it wrote a choice, as a brace: `{value,default}`.
    pub(super) choices: bool,
}

impl PutIn<'_> {
    /// Word `t` with each expansion put in. One this cannot tell is `ANY`.
    /// `${D:-x}` is a choice of D and x, `${D%x}` of D and `ANY`.
    pub(super) fn word(&mut self, t: &str, vars: &[(String, Option<String>)]) -> String {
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
pub(super) fn drive(t: String) -> String {
    match t.as_bytes() {
        [b'/', d, rest @ ..] if cfg!(windows) && d.is_ascii_alphabetic() && rest.first().is_none_or(|&b| b == b'/') => {
            format!("{}:/{}", d.to_ascii_uppercase() as char, t.get(3..).unwrap_or(""))
        }
        _ => t,
    }
}
