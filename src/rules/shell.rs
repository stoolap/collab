use super::{command_at, lock_command_at, program, texts};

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
    scan(command, patch, false, |_, _, _| {})
}

/// Keep heredoc redirects and distinguish stdin from redirects on other fds.
/// Leave heredoc bodies out, as in the other scans.
pub(super) fn shell_words_with_stdin(command: &str) -> Vec<Word> {
    scan(command, |_| {}, true, |_, _, _| {})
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
    );
    command[start..end].trim()
}

fn scan(command: &str, mut patch: impl FnMut(&str), stdin: bool, mut separator: impl FnMut(usize, usize, usize)) -> Vec<Word> {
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
            '\'' | '"' => {
                (in_word, quoted) = (true, true);
                while let Some((qi, q)) = chars.next() {
                    if q == c {
                        break;
                    }
                    // a $(…) or `…` in double quotes is part of the word, its own quotes too
                    let inner = match q {
                        '$' if c == '"' && chars.peek().is_some_and(|(_, n)| *n == '(') => Some(paren_end(command.as_bytes(), qi + 2)),
                        '`' if c == '"' => Some(tick_end(command.as_bytes(), qi + 1)),
                        _ => None,
                    };
                    if let Some(end) = inner {
                        word.push_str(&command[qi..(end + 1).min(command.len())]);
                        while chars.next_if(|(i, _)| *i <= end).is_some() {}
                        continue;
                    }
                    // in double quotes a backslash keeps " \ $ ` as they are
                    if c == '"' && q == '\\' && chars.peek().is_some_and(|(_, n)| matches!(n, '"' | '\\' | '$' | '`')) {
                        word.extend(chars.next().map(|(_, n)| n));
                        continue;
                    }
                    word.push(q);
                }
            }
            '\\' => {
                in_word = true;
                if let Some((_, n)) = chars.next() {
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
                word.push(c);
            }
        }
    }
    end(&mut out, &mut word, &mut in_word, &mut quoted);
    out
}

/// Whether a shell operator starts a new command.
pub(super) fn starts(op: &str) -> bool {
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
        } else if c == '`' || (c == '$' && chars.peek() == Some(&'(')) {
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
/// theirs literal.
pub(super) fn substitutions(command: &str) -> Vec<&str> {
    let b = command.as_bytes();
    let (mut out, mut double, mut i) = (Vec::new(), false, 0);
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1,
            b'\'' if !double => i = past(b, i + 1, b'\''),
            b'"' => double = !double,
            b'`' => {
                let end = tick_end(b, i + 1);
                out.push(&command[i + 1..end]);
                i = end;
            }
            b'$' if b.get(i + 1) == Some(&b'(') => {
                let end = paren_end(b, i + 2);
                out.push(&command[i + 2..end]);
                i = end;
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// Where byte `close` is, from `i` on (the end when there is none).
fn past(b: &[u8], i: usize, close: u8) -> usize {
    b[i.min(b.len())..].iter().position(|&c| c == close).map_or(b.len(), |p| i + p)
}

/// Where the backtick that closes a `` `…` `` from `i` is.
fn tick_end(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i] != b'`' {
        i += if b[i] == b'\\' { 2 } else { 1 };
    }
    i.min(b.len())
}

/// Where the double quote that closes a `"…"` from `i` is; a `$(…)` or
/// `` `…` `` in it is passed over whole.
fn quote_end(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i] != b'"' {
        i = match b[i] {
            b'\\' => i + 2,
            b'`' => tick_end(b, i + 1) + 1,
            b'$' if b.get(i + 1) == Some(&b'(') => paren_end(b, i + 2) + 1,
            _ => i + 1,
        };
    }
    i.min(b.len())
}

/// Where the `)` that closes a `$(…)` from `i` is; quotes and nested
/// substitutions in it are passed over whole.
fn paren_end(b: &[u8], mut i: usize) -> usize {
    let mut depth = 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1,
            b'\'' => i = past(b, i + 1, b'\''),
            b'"' => i = quote_end(b, i + 1),
            b'`' => i = tick_end(b, i + 1),
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => {}
        }
        i += 1;
    }
    b.len()
}

/// Take a simple loop or an immediately called function, only if each
/// body command is a read. Leave other shell grammar to the normal checks.
pub(super) fn read_group(words: &[Word], mut read: impl FnMut(&[&str], Option<(&str, &[Word])>) -> bool) -> Option<usize> {
    let identifier = |s: &str| s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_');
    let separator = |w: &Word| matches!(w, Word::Op(op) if matches!(op.as_str(), ";" | "\n"));
    let join = |w: &Word| matches!(w, Word::Op(op) if matches!(op.as_str(), "&&" | "||" | "|"));
    let (mut at, var, end, function) = match words {
        [Word::Text(f, false), Word::Text(var, false), Word::Text(input, false), ..]
            if f == "for" && identifier(var) && !var.bytes().any(|b| b.is_ascii_uppercase()) && input == "in" =>
        {
            let split = words.iter().position(separator)?;
            let items = &words[3..split];
            if items.is_empty()
                || !items.iter().all(|w| {
                    matches!(w, Word::Text(t, _) if !t.starts_with('-') && !t.contains(char::is_whitespace) && !t.contains(['$', '`', '*', '?', '[', ']', '{', '}', '~']))
                })
            {
                return None;
            }
            let next = (split + 1..words.len()).find(|&i| !separator(&words[i]))?;
            if !matches!(&words[next], Word::Text(t, false) if t == "do") {
                return None;
            }
            (next + 1, Some((var.as_str(), items)), "done", None)
        }
        [Word::Text(name, false), Word::Op(l), Word::Op(r), Word::Text(open, false), ..] if identifier(name) && l == "(" && r == ")" && open == "{" => {
            (4, None, "}", Some(name))
        }
        _ => return None,
    };
    let mut body_read = false;
    let mut closed = false;
    while at < words.len() {
        if separator(&words[at]) {
            at += 1;
            continue;
        }
        if !closed && matches!(&words[at], Word::Text(t, false) if t == end) {
            if !body_read {
                return None;
            }
            if let Some(name) = function {
                let tail = &words[at + 1..];
                let call = tail.iter().position(|w| !separator(w))?;
                if call == 0 || !matches!(&tail[call], Word::Text(t, false) if t == name) || !tail[call + 1..].iter().all(separator) {
                    return None;
                }
                return Some(words.len());
            }
            closed = true;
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
        if !read(&args, var) {
            return None;
        }
        at += n + 1;
        body_read = true;
    }
    closed.then_some(words.len())
}
