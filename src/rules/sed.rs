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

//! What a sed call does past reading: its options and its scripts, for an
//! edit in place, a command it runs and the files it writes.

/// Whether sed's `args` hold -i, alone or in a cluster (-Ei, -ni, -i.bak),
/// or --in-place; -e, -f and -l take what follows, which is no flag.
pub(super) fn sed_in_place(args: &[&str]) -> bool {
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

/// Whether sed's `args` run a command: GNU sed's `e` command or `s`'s `e`
/// flag in a script, or a script from a file (-f), which this cannot read.
pub(super) fn sed_runs(args: &[&str]) -> bool {
    sed_scripts(args).is_none_or(|scripts| scripts.into_iter().any(|script| sed_script(script).0))
}

/// The files sed's scripts in `args` write with `w`, `W` and `s`'s `w`
/// flag; none for a script from a file (-f), which `sed_runs` refuses.
pub(super) fn sed_written<'a>(args: &[&'a str]) -> Vec<&'a str> {
    sed_scripts(args).unwrap_or_default().into_iter().flat_map(|script| sed_script(script).1).collect()
}

/// sed's scripts in `args`: each -e, else its first word; None for one
/// from a file (-f).
fn sed_scripts<'a>(args: &[&'a str]) -> Option<Vec<&'a str>> {
    sed_words(args).map(|(scripts, _)| scripts)
}

/// sed's scripts in `args` (`sed_scripts`) and the files it is given.
pub(super) fn sed_words<'a>(args: &[&'a str]) -> Option<(Vec<&'a str>, Vec<&'a str>)> {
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
