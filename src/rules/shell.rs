use std::borrow::Cow;

use super::command::{command_at, lock_command_at, program, texts};
use super::paths::ANY;

/// A shell command's words and operators, as far as a redirect's target
/// needs: quotes keep a word whole, a heredoc's body is left out, a
/// digit before `>` (2>) is part of the operator, and `>&` takes its fd (a
/// `>&` with no fd after it is a file's redirect, as `&>` is). A
/// word says whether any of it was quoted.
pub(crate) enum Word {
    Text(String, bool),
    Op(String),
}

pub(crate) fn shell_words(command: &str) -> Vec<Word> {
    shell_words_with_patches(command, |_| {})
}

pub(super) fn shell_words_with_patches(command: &str, patch: impl FnMut(&str)) -> Vec<Word> {
    scan(command, patch, false, |_, _, _| {}, |_, _| {})
}

/// An explicit mktemp directory template with no shell expansion of its own.
pub(super) fn mktemp_dir(text: &str) -> Option<&str> {
    let path = text.strip_prefix("$(mktemp -d ")?.strip_suffix(')')?;
    let tail = match path.as_bytes() {
        [drive, b':', b'/', ..] if drive.is_ascii_alphabetic() => &path[2..],
        _ => path,
    };
    (tail.starts_with('/')
        && tail.ends_with("XXXXXX")
        && !tail.split('/').any(|part| part == "..")
        && tail.bytes().all(|c| c.is_ascii_alphanumeric() || b"/_.-~".contains(&c)))
    .then_some(path)
}

/// Keep this substitution in the assignment word. Other unquoted
/// substitutions are still split into commands.
fn mktemp_end(tail: &str) -> Option<usize> {
    if !tail.starts_with("$(mktemp -d ") {
        return None;
    }
    let (body, after) = tail.split_once(')')?;
    let end = body.len();
    (mktemp_dir(&tail[..=end]).is_some() && (after.is_empty() || after.starts_with(|c: char| c.is_whitespace() || ";&|<>()".contains(c)))).then_some(end)
}

/// A `$` that does not put one value into one word, as "$NAME" does, or a
/// `{` that can make many words.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Dollar {
    /// The shell keeps it as text ('$x', \$x, "a$"), or a quote ends its
    /// name ("$a"b), so that the word alone does not tell what it is.
    Text,
    /// Not in quotes: its value can become many words, or match files.
    Bare,
    /// A `{` not in quotes: the shell keeps a quoted one as text.
    Brace,
}

/// Each such `$` and `{` of `command`, with the index of its word in `shell_words`.
pub(super) fn dollars(command: &str) -> Vec<(usize, Dollar)> {
    let mut out = Vec::new();
    scan(command, |_| {}, false, |_, _, _| {}, |word, dollar| out.push((word, dollar)));
    out
}

/// Keep heredoc redirects and distinguish stdin from redirects on other fds.
/// Leave heredoc bodies out, as in the other scans.
pub(super) fn shell_words_with_stdin(command: &str) -> Vec<Word> {
    scan(command, |_| {}, true, |_, _, _| {}, |_, _| {})
}

/// The source of the command that ends at token `end_word` (or at EOF).
/// Rescan only for the audit of a refusal. Skip any heredoc body between commands.
pub(super) fn command_slice(command: &str, end_word: usize) -> &str {
    let (mut start, mut end) = (0, command.len());
    scan(
        command,
        |_| {},
        false,
        |word, from, to| {
            if word < end_word {
                start = to;
            } else if word == end_word {
                end = from;
            }
        },
        |_, _| {},
    );
    command[start..end].trim()
}

/// The source from `word` to the end, starting after its separator.
pub(super) fn command_tail(command: &str, word: usize) -> &str {
    if word == 0 {
        return command;
    }
    let mut start = 0;
    scan(
        command,
        |_| {},
        false,
        |i, _, to| {
            if i + 1 == word {
                start = to;
            }
        },
        |_, _| {},
    );
    &command[start..]
}

fn scan(
    command: &str,
    mut patch: impl FnMut(&str),
    stdin: bool,
    mut separator: impl FnMut(usize, usize, usize),
    mut dollar: impl FnMut(usize, Dollar),
) -> Vec<Word> {
    let in_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
    // whether the shell puts something in for a $ before `next`
    let expands = |next: Option<&(usize, char)>| next.is_some_and(|&(_, n)| in_name(n) || "{(@*#?-$!".contains(n));
    // whether a quote between `word` and `next` is all that ends a $NAME
    let cut = |word: &str, next: Option<&(usize, char)>| next.is_some_and(|&(_, n)| in_name(n)) && word.trim_end_matches(in_name).ends_with('$');
    // where the word's last $ is, when the shell expands it
    let mut live = None;
    // "$a"b is ${a}b: without its quotes the word would name ab
    let keep_name = |word: &mut String, live: Option<usize>| {
        if let Some(at) = live.filter(|&at| at + 1 < word.len() && word.rfind('$') == Some(at)) {
            word.insert(at + 1, '{');
            word.push('}');
        }
    };
    let mut out = Vec::new();
    let mut word = String::new();
    let (mut in_word, mut quoted) = (false, false);
    // heredoc delimiters whose bodies start at the next line end
    let mut heredocs = Vec::new();
    let mut chars = command.char_indices().peekable();
    let end = |out: &mut Vec<Word>, word: &mut String, in_word: &mut bool, quoted: &mut bool| {
        if *in_word {
            out.push(Word::Text(std::mem::take(word), *quoted));
            (*in_word, *quoted) = (false, false);
        }
    };
    while let Some((at, c)) = chars.next() {
        match c {
            // a comment, to the line's end
            '#' if !in_word => {
                while chars.peek().is_some_and(|(_, n)| *n != '\n') {
                    chars.next();
                }
            }
            '$' if let Some(end) = arithmetic(command.as_bytes(), at) => {
                in_word = true;
                word.push_str(&command[at..=end]);
                while chars.next_if(|(i, _)| *i <= end).is_some() {}
            }
            '$' if let Some(end) = mktemp_end(&command[at..])
                && word.strip_suffix('=').is_some_and(|name| !name.is_empty() && name.chars().all(in_name)) =>
            {
                let end = at + end;
                dollar(out.len(), Dollar::Bare);
                word.push_str(&command[at..=end]);
                while chars.next_if(|(i, _)| *i <= end).is_some() {}
            }
            '\'' | '"' => {
                (in_word, quoted) = (true, true);
                if cut(&word, chars.peek()) {
                    dollar(out.len(), Dollar::Text);
                    keep_name(&mut word, live);
                }
                while let Some((qi, q)) = chars.next() {
                    if q == c {
                        break;
                    }
                    // a $(…) or `…` in double quotes is part of the word, its own quotes too
                    let inner = match q {
                        '$' if c == '"' && chars.peek().is_some_and(|(_, n)| *n == '(') => Some(closing(command.as_bytes(), qi + 2, b')')),
                        '`' if c == '"' => Some(closing(command.as_bytes(), qi + 1, b'`')),
                        _ => None,
                    };
                    if let Some(end) = inner {
                        word.push_str(&command[qi..(end + 1).min(command.len())]);
                        while chars.next_if(|(i, _)| *i <= end).is_some() {}
                        continue;
                    }
                    // in double quotes a backslash keeps " \ $ ` as they are
                    if c == '"' && q == '\\' && chars.peek().is_some_and(|(_, n)| matches!(n, '"' | '\\' | '$' | '`')) {
                        let next = chars.next().map(|(_, n)| n);
                        if next == Some('$') {
                            dollar(out.len(), Dollar::Text);
                            live = None;
                        }
                        word.extend(next);
                        continue;
                    }
                    if q == '$' {
                        live = (c == '"' && expands(chars.peek())).then_some(word.len());
                        if live.is_none() {
                            dollar(out.len(), Dollar::Text);
                        }
                    }
                    word.push(q);
                }
                if cut(&word, chars.peek()) {
                    dollar(out.len(), Dollar::Text);
                    keep_name(&mut word, live);
                }
            }
            '\\' => {
                in_word = true;
                if cut(&word, chars.peek()) {
                    dollar(out.len(), Dollar::Text);
                    keep_name(&mut word, live);
                }
                if let Some((_, n)) = chars.next() {
                    if n == '$' {
                        dollar(out.len(), Dollar::Text);
                        live = None;
                    }
                    word.push(n);
                }
            }
            ' ' | '\t' => end(&mut out, &mut word, &mut in_word, &mut quoted),
            '\n' => {
                end(&mut out, &mut word, &mut in_word, &mut quoted);
                out.push(Word::Op("\n".into()));
                // each heredoc's body, in order, to its delimiter's line
                for (d, is_patch) in std::mem::take(&mut heredocs) {
                    let mut line = String::new();
                    let mut body = String::new();
                    for (_, l) in chars.by_ref() {
                        if l != '\n' {
                            line.push(l);
                        } else if line.trim() == d {
                            break;
                        } else {
                            if is_patch {
                                body.push_str(&line);
                                body.push('\n');
                            }
                            line.clear();
                        }
                    }
                    if is_patch {
                        patch(&body);
                    }
                }
                separator(out.len() - 1, at, chars.peek().map_or(command.len(), |&(i, _)| i));
            }
            '>' | '<' | '|' | '&' | ';' | '(' | ')' => {
                // 2> and 1>>: the fd is the operator's
                let mut other_fd = false;
                if (c == '>' || (stdin && c == '<' && !quoted)) && in_word && word.chars().all(|d| d.is_ascii_digit()) {
                    other_fd = c == '<' && word.bytes().any(|d| d != b'0');
                    word.clear();
                    in_word = false;
                }
                end(&mut out, &mut word, &mut in_word, &mut quoted);
                let mut op = c.to_string();
                while let Some(&(_, n)) = chars.peek() {
                    let two = matches!((op.as_str(), n), (">", '>' | '|' | '&') | ("&", '>' | '&') | ("&>", '>') | ("<", '<') | ("<<", '<' | '-') | ("|", '|'));
                    if !two && !(stdin && op == "<" && matches!(n, '&' | '>')) {
                        break;
                    }
                    op.push(n);
                    chars.next();
                }
                match op.as_str() {
                    // >&2, >&-: an fd, no file; >& file is &>'s
                    ">&" => {
                        let mut fd = false;
                        while chars.next_if(|(_, n)| n.is_ascii_digit() || *n == '-').is_some() {
                            fd = true;
                        }
                        if !fd {
                            out.push(Word::Op(op));
                        }
                    }
                    "<<" | "<<-" => {
                        while chars.peek().is_some_and(|(_, n)| *n == ' ') {
                            chars.next();
                        }
                        let mut d = String::new();
                        while let Some(&(_, n)) = chars.peek() {
                            if n.is_whitespace() || matches!(n, ';' | '|' | '&' | '<' | '>' | ')') {
                                break;
                            }
                            if n != '\'' && n != '"' {
                                d.push(n);
                            }
                            chars.next();
                        }
                        let segment = out.rsplit(|w| matches!(w, Word::Op(op) if starts(op))).next().unwrap_or_default();
                        let args = texts(segment);
                        let is_patch = lock_command_at(&args, command_at(&args)).ok().and_then(|at| args.get(at)).is_some_and(|p| program(p) == "apply_patch");
                        if stdin {
                            out.push(Word::Op(if other_fd { format!("fd{op}") } else { op }));
                            out.push(Word::Text(d.clone(), true));
                        }
                        heredocs.push((d, is_patch));
                    }
                    _ => {
                        if starts(&op) {
                            separator(out.len(), at, at + op.len());
                        }
                        out.push(Word::Op(if other_fd { format!("fd{op}") } else { op }));
                    }
                }
            }
            c => {
                in_word = true;
                if c == '$' {
                    live = expands(chars.peek()).then_some(word.len());
                    dollar(out.len(), if live.is_some() { Dollar::Bare } else { Dollar::Text });
                } else if c == '{' {
                    dollar(out.len(), Dollar::Brace);
                }
                word.push(c);
            }
        }
    }
    end(&mut out, &mut word, &mut in_word, &mut quoted);
    out
}

/// `t`, the end of word `at` of `words`, with the rest of the shell's word:
/// `shell_words` ends a word at an unquoted `$(…)` or in an unquoted `` `…` ``.
/// What such a one gives is `ANY`. `glued` are the `)` that the word goes on
/// after: `en$(x)/bob` is `en` ANY `/bob`, and `$(x) /bob` is two words.
pub(super) fn joined<'a>(words: &[Word], glued: &[usize], mut at: usize, t: &'a str) -> Cow<'a, str> {
    let mut out = Cow::Borrowed(t);
    // more in one word than a path has are not followed
    for _ in 0..8 {
        if out.ends_with('$')
            && let Some(close) = substitution_end(words, at + 1)
        {
            let word = out.to_mut();
            word.pop();
            word.push(ANY);
            let Some(Word::Text(t, _)) = words.get(close + 1).filter(|_| glued.contains(&close)) else { break };
            word.push_str(t);
            at = close + 1;
        } else if out.bytes().filter(|&b| b == b'`').count() % 2 == 1 {
            let from = out.rfind('`').unwrap_or(out.len());
            let word = out.to_mut();
            word.truncate(from);
            word.push(ANY);
            let next = &words[at + 1..];
            let Some(end) = next.iter().position(|w| matches!(w, Word::Text(t, _) if t.contains('`'))) else { break };
            if let Word::Text(t, _) = &next[end] {
                word.push_str(t.split_once('`').map_or("", |(_, rest)| rest));
            }
            at += 1 + end;
        } else {
            break;
        }
    }
    out
}

/// The `)` of the unquoted `$(…)`, `<(…)` or `>(…)` whose `(` is word `at`:
/// what follows it is more of the command that the substitution is in.
pub(super) fn substitution_end(words: &[Word], at: usize) -> Option<usize> {
    let opens = match words.get(at.checked_sub(1)?)? {
        Word::Text(t, _) => t.ends_with('$'),
        Word::Op(op) => op == "<" || op == ">",
    };
    if !opens || !matches!(&words.get(at)?, Word::Op(op) if op == "(") {
        return None;
    }
    let mut depth = 0;
    let end = words[at..].iter().position(|w| {
        match w {
            Word::Op(op) if op == "(" => depth += 1,
            Word::Op(op) if op == ")" => depth -= 1,
            _ => {}
        }
        depth == 0
    })?;
    Some(at + end)
}

/// The index in `shell_words` of each `)` with text right after it.
pub(super) fn glued(command: &str) -> Vec<usize> {
    let mut out = Vec::new();
    scan(
        command,
        |_| {},
        false,
        |word, _, to| {
            if command[..to].ends_with(')') && command[to..].starts_with(|c: char| !c.is_whitespace() && !";|&<>()".contains(c)) {
                out.push(word);
            }
        },
        |_, _| {},
    );
    out
}

/// The words the shell makes of the braces in `t`: `x/{a,b}` is x/a and
/// x/b, 64 at most. A sequence ({1..3}) is `*`; so is a brace whose parts
/// do not fit in the 64, and each brace after it.
pub(super) fn braces(t: &str) -> Braces {
    let mut words = vec![(t.to_owned(), 0)];
    let (mut i, mut wide) = (0, false);
    while i < words.len() {
        let (word, from) = std::mem::take(&mut words[i]);
        let Some((mut start, mut end, mut parts)) = brace(&word, from) else {
            words[i] = (word, from);
            i += 1;
            continue;
        };
        let full = words.len() - 1 + parts.len() > 64;
        if parts.is_empty() || full {
            // in one pass: a copy of the rest for each brace is slow
            let mut out = String::with_capacity(word.len());
            let mut at = 0;
            loop {
                wide |= parts.iter().any(|p| p.starts_with('.') || p.contains(['/', '~', '$']));
                out.push_str(&word[at..start]);
                out.push('*');
                at = end + 1;
                match brace(&word, at) {
                    Some(next) if full || next.2.is_empty() => (start, end, parts) = next,
                    _ => break,
                }
            }
            let from = out.len();
            out.push_str(&word[at..]);
            words[i] = (out, from);
            continue;
        }
        // a part can hold a brace of its own: read on from where it starts
        for (n, part) in parts.iter().enumerate() {
            let made = (format!("{}{part}{}", &word[..start], &word[end + 1..]), start);
            if n == 0 {
                words[i] = made;
            } else {
                words.push(made);
            }
        }
    }
    // the shell drops an empty word
    let words = words.into_iter().map(|(word, _)| word).filter(|w| !w.is_empty()).collect();
    Braces { words, wide }
}

/// What `braces` makes of a word.
pub(super) struct Braces {
    pub(super) words: Vec<String>,
    /// A part that did not fit can name what `*` does not match: it holds
    /// a `/`, a `~` or a variable, or starts with a dot.
    pub(super) wide: bool,
}

/// The first brace the shell expands in `t` from byte `from` on: where its
/// `{` and `}` are, and its parts, none for a sequence. `${x}` and `{x}`
/// are none.
fn brace(t: &str, from: usize) -> Option<(usize, usize, Vec<&str>)> {
    let b = t.as_bytes();
    let mut at = from;
    while let Some(start) = t[at..].find('{').map(|i| at + i) {
        at = start + 1;
        if start > 0 && b[start - 1] == b'$' {
            at = past(b, at, b'}');
            continue;
        }
        let (mut depth, mut part, mut parts) = (0, at, Vec::new());
        for (i, &c) in b.iter().enumerate().skip(at) {
            match c {
                b'{' => depth += 1,
                b'}' if depth > 0 => depth -= 1,
                b',' if depth == 0 => {
                    parts.push(&t[part..i]);
                    part = i + 1;
                }
                b'}' => {
                    if !parts.is_empty() {
                        parts.push(&t[part..i]);
                        return Some((start, i, parts));
                    }
                    let ends = t[at..i].split("..");
                    if ends.clone().count() > 1 && ends.into_iter().all(|e| !e.is_empty() && e.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')) {
                        return Some((start, i, parts));
                    }
                    break;
                }
                _ => {}
            }
        }
    }
    None
}

/// Whether a shell operator starts a new command.
pub(crate) fn starts(op: &str) -> bool {
    matches!(op, "|" | "||" | "&&" | ";" | "&" | "\n" | "(" | ")")
}

/// Reject syntax that can hide a compound command from the word scanner.
pub(super) fn simple_group_source(command: &str) -> bool {
    let mut quote = None;
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        if quote == Some('\'') {
            if c == '\'' {
                quote = None;
            }
        } else if c == '\\' {
            if quote.is_none() {
                return false;
            }
            chars.next();
        } else if c == '`' || (c == '$' && chars.peek() == Some(&'(')) || (quote.is_none() && matches!(c, '<' | '>')) {
            return false;
        } else if quote == Some(c) {
            quote = None;
        } else if quote.is_none() && matches!(c, '\'' | '"') {
            quote = Some(c);
        }
    }
    quote.is_none()
}

/// The bodies of the command substitutions (`$(…)`, `` `…` ``) in
/// `command`, bare or in double quotes, outermost only. Single quotes keep
/// theirs literal. Arithmetic (`$((…))`) is none, but it runs those it
/// holds, in any quotes.
pub(crate) fn substitutions(command: &str) -> Vec<&str> {
    let b = command.as_bytes();
    let (mut out, mut double, mut i, mut arithmetic_end) = (Vec::new(), false, 0, 0);
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1,
            b'\'' if !double && i >= arithmetic_end => i = past(b, i + 1, b'\''),
            b'"' if i >= arithmetic_end => double = !double,
            b'$' if let Some(end) = arithmetic(b, i) => {
                arithmetic_end = arithmetic_end.max(end);
                i += 2;
            }
            b'`' => {
                let end = closing(b, i + 1, b'`');
                out.push(&command[i + 1..end]);
                i = end;
            }
            b'$' if b.get(i + 1) == Some(&b'(') => {
                let end = closing(b, i + 2, b')');
                out.push(&command[i + 2..end]);
                i = end;
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// Where the arithmetic (`$((…))`) that starts at `i` ends: at its last
/// `)`. None for another word, or a substitution that starts with a
/// subshell (`$((a); b)`).
fn arithmetic(b: &[u8], i: usize) -> Option<usize> {
    if !b[i..].starts_with(b"$((") {
        return None;
    }
    let end = closing(b, i + 2, b')');
    (end < b.len() && closing(b, i + 3, b')') + 1 == end).then_some(end)
}

/// Where byte `close` is, from `i` on (the end when there is none).
fn past(b: &[u8], i: usize, close: u8) -> usize {
    b[i.min(b.len())..].iter().position(|&c| c == close).map_or(b.len(), |p| i + p)
}

/// Where the byte that closes what opened before `i` is: `` ` `` for a
/// backtick, `)` for a `$(`. A `"…"`, `$(…)`, `(…)` or `` `…` `` inside
/// is passed over whole, with a stack and no recursion, however deep.
/// The end when nothing closes it.
pub(super) fn closing(b: &[u8], mut i: usize, close: u8) -> usize {
    let mut open = vec![close];
    while let (Some(&c), Some(&top)) = (b.get(i), open.last()) {
        match (top, c) {
            (_, b'\\') => i += 1,
            (b'`', b'`') | (b'"', b'"') | (b')', b')') => {
                open.pop();
                if open.is_empty() {
                    return i;
                }
            }
            (b'`', _) => {}
            (b'"', b'$') if b.get(i + 1) == Some(&b'(') => {
                open.push(b')');
                i += 1;
            }
            (b')', b'\'') => i = past(b, i + 1, b'\''),
            (b')', b'"') => open.push(b'"'),
            (b')', b'(') => open.push(b')'),
            (_, b'`') => open.push(b'`'),
            _ => {}
        }
        i += 1;
    }
    b.len()
}

pub(super) fn group_start(words: &[Word]) -> bool {
    matches!(words.first(), Some(Word::Text(t, false)) if matches!(t.as_str(), "for" | "if"))
        || matches!(words, [Word::Text(_, false), Word::Op(l), Word::Op(r), Word::Text(t, false), ..] if l == "(" && r == ")" && t == "{")
}

/// Check a simple loop, conditional, or function called once at the end.
/// Leave other shell grammar to the normal checks.
pub(super) fn read_group(words: &[Word], dollar: impl Fn(usize, Dollar) -> bool, mut read: impl FnMut(&[&str], Option<(&str, &[Word])>) -> bool) -> Option<()> {
    let identifier = |s: &str| s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_');
    let separator = |w: &Word| matches!(w, Word::Op(op) if matches!(op.as_str(), ";" | "\n"));
    let join = |w: &Word| matches!(w, Word::Op(op) if matches!(op.as_str(), "&&" | "||" | "|"));
    let literal = |t: &str| !t.starts_with('-') && !t.contains(char::is_whitespace) && !t.contains(['$', '`', '*', '?', '[', ']', '{', '}', '~']);
    let (mut at, mut var, mut end, function) = match words {
        [Word::Text(f, false), Word::Text(var, false), Word::Text(input, false), ..]
            if f == "for" && identifier(var) && !var.bytes().any(|b| b.is_ascii_uppercase()) && input == "in" =>
        {
            let split = words.iter().position(separator)?;
            let items = &words[3..split];
            if items.is_empty() || !items.iter().all(|w| matches!(w, Word::Text(t, _) if literal(t)) || directory_glob(w)) {
                return None;
            }
            let next = (split + 1..words.len()).find(|&i| !separator(&words[i]))?;
            if !matches!(&words[next], Word::Text(t, false) if t == "do") {
                return None;
            }
            (next + 1, Some((var.as_str(), items)), "done", None)
        }
        [Word::Text(f, false), ..] if f == "if" => (1, None, "then", None),
        [Word::Text(name, false), Word::Op(l), Word::Op(r), Word::Text(open, false), ..] if identifier(name) && l == "(" && r == ")" && open == "{" => {
            let close = words[4..].iter().position(|w| matches!(w, Word::Text(t, false) if t == "}"))? + 4;
            let call = (close + 1..words.len()).find(|&i| !separator(&words[i]))?;
            if call == close + 1 || !matches!(&words[call], Word::Text(t, false) if t == name) {
                return None;
            }
            let n = words[call..].iter().position(separator).map_or(words.len(), |n| call + n);
            let item = match &words[call + 1..n] {
                [] => None,
                [Word::Text(t, _)] if literal(t) => Some(("1", &words[call + 1..n])),
                _ => return None,
            };
            if !words[n..].iter().all(separator) {
                return None;
            }
            (4, item, "}", Some(name.as_str()))
        }
        _ => return None,
    };
    let glob = var.is_some_and(|(_, items)| items.iter().any(directory_glob));
    let mut body_read = false;
    let mut closed = false;
    let mut else_seen = false;
    while at < words.len() {
        if separator(&words[at]) {
            at += 1;
            continue;
        }
        let keyword = match &words[at] {
            Word::Text(t, false) => t.as_str(),
            _ => "",
        };
        if !closed && (keyword == end || end == "fi" && !else_seen && matches!(keyword, "elif" | "else")) {
            if !body_read {
                return None;
            }
            if matches!(keyword, "then" | "elif" | "else") {
                end = if keyword == "elif" { "then" } else { "fi" };
                else_seen = keyword == "else";
                body_read = false;
                at += 1;
                continue;
            }
            if function.is_some() {
                return Some(());
            }
            closed = true;
            var = None;
            at += 1;
            if words.get(at).is_some_and(|w| !separator(w) && !join(w)) {
                return None;
            }
            at += 1;
            continue;
        }
        let n = words[at..].iter().position(|w| separator(w) || join(w)).unwrap_or(words.len() - at);
        let args = words[at..at + n]
            .iter()
            .map(|w| match w {
                Word::Text(t, _) => Some(t.as_str()),
                Word::Op(_) => None,
            })
            .collect::<Option<Vec<_>>>()?;
        if args.first().copied() == function || (at..at + n).any(|i| dollar(i, Dollar::Text) || glob && !closed && dollar(i, Dollar::Bare)) || !read(&args, var)
        {
            return None;
        }
        at += n + 1;
        body_read = true;
    }
    closed.then_some(())
}

/// The one glob shape a checked loop accepts: directories under a fixed path.
pub(super) fn directory_glob(word: &Word) -> bool {
    matches!(word, Word::Text(t, false) if t.strip_suffix("*/").is_some_and(|p| p.ends_with('/') && !p.starts_with(['-', '~'])
        && !p.contains(char::is_whitespace) && !p.contains(['$', '`', '*', '?', '[', ']', '{', '}'])))
}

/// The argv of a single command with literal words only: a caller may run
/// it without a shell. None for expansions and compound commands.
pub(crate) fn literal_argv(command: &str) -> Option<Vec<String>> {
    let mut quote = None;
    for c in command.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some('"') if matches!(c, '$' | '`' | '\\') => return None,
            Some(_) => {}
            None if matches!(c, '\'' | '"') => quote = Some(c),
            None if c.is_ascii_alphanumeric() || " \t/._-:=+,@%".contains(c) => {}
            None => return None,
        }
    }
    if quote.is_some() {
        return None;
    }
    shell_words(command)
        .into_iter()
        .map(|word| match word {
            Word::Text(s, _) => Some(s),
            Word::Op(_) => None,
        })
        .collect()
}

/// The words that the shell line `line` runs. Two lines run the same command
/// if theirs are equal, whatever their spaces, quotes or `sh -c`.
pub(crate) fn command_words(line: &str) -> Vec<String> {
    literal_argv(line).map_or_else(|| ["sh", "-c", line].map(str::to_owned).into(), |argv| argv_words(&argv))
}

/// `command_words` of a command that already has its arguments apart.
pub(crate) fn argv_words(argv: &[String]) -> Vec<String> {
    match argv {
        [sh, c, script] if sh == "sh" && c == "-c" => command_words(script),
        _ => argv.to_vec(),
    }
}

/// The literal argv of a single lock call.
pub(crate) fn direct_lock(command: &str) -> Option<Vec<String>> {
    let argv = literal_argv(command)?;
    let [program, lock, name, separator, command, ..] = argv.as_slice() else { return None };
    (program == "collab" && lock == "lock" && crate::names::valid_lock_name(name) && separator == "--" && !command.is_empty()).then_some(argv)
}

#[test]
fn direct_lock_calls_keep_quoted_arguments_and_leave_shell_syntax_alone() {
    assert_eq!(
        direct_lock("collab lock win -- bash -c 'do_a; do_b' \"two words\"").unwrap(),
        ["collab", "lock", "win", "--", "bash", "-c", "do_a; do_b", "two words"]
    );
    for command in [
        "echo a; collab lock win -- b",
        "collab lock win -- b && c",
        "collab lock win -- b \"$var\"",
        "collab lock win -- b *.log",
        "collab lock win -- b 'unfinished",
    ] {
        assert!(direct_lock(command).is_none(), "{command}");
    }
}
