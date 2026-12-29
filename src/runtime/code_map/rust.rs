//! Recognize Rust items without building an AST. This scanner does not
//! expand macros or resolve type and module names.

use super::{Definition, Kind, Source, Use, UseKind};

mod lex;
use lex::{Class, Token};

#[cfg(test)]
mod tests;

/// `None` means the caller stopped the scan. Incomplete source can still
/// have complete definitions; keep those and the names seen in it.
pub fn scan<'a>(source: &'a str, stopped: &dyn Fn() -> bool) -> Option<Source<'a>> {
    scan_items(source, true, stopped)
}

pub(super) fn outline<'a>(source: &'a str, stopped: &dyn Fn() -> bool) -> Option<Source<'a>> {
    scan_items(source, false, stopped)
}

fn scan_items<'a>(source: &'a str, include_uses: bool, stopped: &dyn Fn() -> bool) -> Option<Source<'a>> {
    let tokens = lex::scan(source, stopped)?;
    let mut file = Source::default();
    let mut imported = Vec::new();
    let mut contexts: Vec<(usize, &str, bool)> = Vec::new();
    let mut names = Vec::new();
    let text = |i| tokens.get(i).map_or("", |t: &Token| t.text(source));
    let mut at = 0;
    let mut check_at = 0;
    let mut after_inner_attribute = false;
    while at < tokens.len() {
        if check_stop(at, &mut check_at, stopped) {
            return None;
        }
        while contexts.last().is_some_and(|(end, _, _)| *end <= at) {
            contexts.pop();
        }
        if text(at) == "#"
            && text(at + 1) == "!"
            && text(at + 2) == "["
            && let Some(close) = tokens[at + 2].mate
        {
            at = close + 1;
            after_inner_attribute = true;
            continue;
        }
        let at_item_start = std::mem::take(&mut after_inner_attribute) || at == 0 || matches!(text(at - 1), "{" | "}" | ";");
        if let Some(last) = macro_end(&tokens, source, at) {
            at = last + 1;
            continue;
        }
        if !at_item_start {
            at += 1;
            continue;
        }
        let (signature, docs, test) = attributes(&tokens, source, at, stopped);
        let (key, public) = modifiers(&tokens, source, signature, stopped);
        match text(key) {
            "use" => {
                if let Some(end) = end_of(&tokens, source, key + 1, false, stopped) {
                    if include_uses {
                        imported.push((key..end.last, if public { UseKind::Reexport } else { UseKind::Import }));
                    }
                    at = end.last + 1;
                    continue;
                }
            }
            _ => {
                if let Some((kind, name_at, start)) = item(&tokens, source, key, stopped)
                    && let Some(end) = end_of(&tokens, source, start, !matches!(kind, Kind::Constant | Kind::Static) && text(key) != "type", stopped)
                {
                    let body = end.brace.map(|brace| tokens[brace].start..tokens[tokens[brace].mate.unwrap_or(end.last)].end);
                    let sig_end = end.brace.map_or(tokens[end.last].end, |b| tokens[b].start);
                    let name = name_at.map_or("impl", text);
                    let container = contexts.last().map(|(_, name, _)| *name);
                    let test = test || contexts.last().is_some_and(|(_, _, test)| *test);
                    if include_uses && let Some(i) = name_at {
                        names.push(i);
                    }
                    file.definitions.push(Definition {
                        kind,
                        name,
                        container,
                        span: tokens[at].start..tokens[end.last].end,
                        signature: tokens[signature].start..sig_end,
                        body,
                        docs,
                        first: tokens[at].line,
                        last: tokens[end.last].line,
                        test,
                    });
                    if let Some(brace) = end.brace.filter(|_| kind != Kind::Macro) {
                        contexts.push((end.last, name, test));
                        at = brace + 1;
                    } else if matches!(kind, Kind::Constant | Kind::Static) {
                        contexts.push((end.last, name, test));
                        at = start;
                    } else {
                        at = end.last + 1;
                    }
                    continue;
                }
            }
        }
        // Attributes before an unsupported item are not item bodies.
        at = at.max(signature.saturating_sub(1)) + 1;
    }

    if !include_uses {
        return (!stopped()).then_some(file);
    }
    let mut imported = imported.into_iter().peekable();
    names.sort_unstable();
    let mut names = names.into_iter().peekable();
    for (i, token) in tokens.iter().enumerate() {
        if i % 64 == 0 && stopped() {
            return None;
        }
        if names.next_if_eq(&i).is_some() || token.class != Class::Word {
            continue;
        }
        while imported.peek().is_some_and(|(span, _)| span.end <= i) {
            imported.next();
        }
        let kind = if let Some((_, kind)) = imported.peek().filter(|(span, _)| span.contains(&i)) {
            *kind
        } else {
            let next = if text(i + 1) == "::" && text(i + 2) == "<" { angle(&tokens, source, i + 2, stopped)? } else { i + 1 };
            if matches!(text(next), "(" | "!") { UseKind::Call } else { UseKind::Name }
        };
        file.uses.push(Use { name: token.text(source), offset: token.start, line: token.line, kind });
    }
    (!stopped()).then_some(file)
}

fn check_stop(at: usize, check_at: &mut usize, stopped: &dyn Fn() -> bool) -> bool {
    if at < *check_at {
        return false;
    }
    *check_at = at + 64;
    stopped()
}

fn attributes(tokens: &[Token], source: &str, mut i: usize, stopped: &dyn Fn() -> bool) -> (usize, Option<std::ops::Range<usize>>, bool) {
    let mut docs = None;
    let mut test = false;
    let mut check_at = i + 64;
    while let Some(token) = tokens.get(i) {
        if check_stop(i, &mut check_at, stopped) {
            break;
        }
        if token.class == Class::Doc {
            docs = Some(docs.map_or(token.start..token.end, |r: std::ops::Range<usize>| r.start..token.end));
        } else if token.text(source) == "#"
            && let Some(open) = tokens.get(i + 1).filter(|t| t.text(source) == "[")
            && let Some(close) = open.mate
        {
            let t = |i| tokens.get(i).map_or("", |t: &Token| t.text(source));
            test |= t(i + 2) == "test" && i + 3 == close || t(i + 2) == "cfg" && t(i + 3) == "(" && t(i + 4) == "test" && i + 6 == close;
            i = close;
        } else {
            break;
        }
        i += 1;
    }
    (i, docs, test)
}

fn modifiers(tokens: &[Token], source: &str, mut i: usize, stopped: &dyn Fn() -> bool) -> (usize, bool) {
    let text = |i| tokens.get(i).map_or("", |t: &Token| t.text(source));
    let mut check_at = i + 64;
    let public = text(i) == "pub";
    if public {
        i += 1;
        if text(i) == "("
            && let Some(end) = tokens[i].mate
        {
            i = end + 1;
        }
    }
    loop {
        if check_stop(i, &mut check_at, stopped) {
            break;
        }
        match text(i) {
            "async" | "unsafe" | "default" | "auto" => i += 1,
            "const" if matches!(text(i + 1), "async" | "unsafe" | "extern" | "fn") => i += 1,
            "extern" => {
                let next = i + 1 + usize::from(tokens.get(i + 1).is_some_and(|t| t.class == Class::Literal));
                if text(next) != "fn" {
                    break;
                }
                i = next;
            }
            _ => break,
        }
    }
    (i, public)
}

fn item(tokens: &[Token], source: &str, at: usize, stopped: &dyn Fn() -> bool) -> Option<(Kind, Option<usize>, usize)> {
    let text = |i| tokens.get(i).map_or("", |t: &Token| t.text(source));
    let mut name = at + 1;
    let kind = match text(at) {
        "fn" => Kind::Function,
        "struct" | "enum" | "union" | "trait" | "type" => Kind::Type,
        "mod" => Kind::Module,
        "const" => Kind::Constant,
        "static" => {
            name += usize::from(text(name) == "mut");
            Kind::Static
        }
        "macro_rules" if text(name) == "!" => {
            name += 1;
            Kind::Macro
        }
        "impl" => {
            let start = if text(name) == "<" { angle(tokens, source, name, stopped)? } else { name };
            let mut i = start;
            let mut check_at = i + 64;
            let mut chosen = None;
            while !matches!(text(i), "" | "{" | ";" | "where") {
                if check_stop(i, &mut check_at, stopped) {
                    return None;
                }
                match text(i) {
                    "for" => chosen = None,
                    "<" => {
                        i = angle(tokens, source, i, stopped)?;
                        continue;
                    }
                    "(" | "[" => {
                        i = tokens[i].mate? + 1;
                        continue;
                    }
                    w if tokens[i].class == Class::Word && !matches!(w, "mut" | "dyn") => chosen = Some(i),
                    _ => {}
                }
                i += 1;
            }
            return Some((Kind::Impl, chosen, start));
        }
        _ => return None,
    };
    (tokens.get(name)?.class == Class::Word).then_some((kind, Some(name), name + 1))
}

fn angle(tokens: &[Token], source: &str, start: usize, stopped: &dyn Fn() -> bool) -> Option<usize> {
    let mut depth = 0;
    let mut at = start;
    let mut check_at = at + 64;
    while let Some(token) = tokens.get(at) {
        if check_stop(at, &mut check_at, stopped) {
            return None;
        }
        match token.text(source) {
            "<" => depth += 1,
            ">" => {
                depth -= 1;
                if depth == 0 {
                    return Some(at + 1);
                }
            }
            "(" | "[" | "{" if token.mate.is_some() => at = token.mate.unwrap_or(at),
            ";" => break,
            _ => {}
        }
        at += 1;
    }
    Some(start + 1)
}

struct End {
    last: usize,
    brace: Option<usize>,
}

fn end_of(tokens: &[Token], source: &str, mut i: usize, blocks: bool, stopped: &dyn Fn() -> bool) -> Option<End> {
    let mut check_at = i + 64;
    while let Some(token) = tokens.get(i) {
        if check_stop(i, &mut check_at, stopped) {
            return None;
        }
        match token.text(source) {
            ";" => return Some(End { last: i, brace: None }),
            "}" => return None,
            "{" if blocks => {
                let last = token.mate?;
                let last = if tokens.get(last + 1).is_some_and(|t| t.text(source) == ";")
                    && i > 0
                    && tokens[i - 1].class == Class::Word
                    && tokens.get(i.wrapping_sub(2)).is_some_and(|t| t.text(source) == "!")
                {
                    last + 1
                } else {
                    last
                };
                return Some(End { last, brace: Some(i) });
            }
            "{" | "(" | "[" => i = token.mate?,
            "<" if blocks => {
                i = angle(tokens, source, i, stopped)?;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn macro_end(tokens: &[Token], source: &str, at: usize) -> Option<usize> {
    let text = |i| tokens.get(i).map_or("", |t: &Token| t.text(source));
    (tokens[at].class == Class::Word && text(at + 1) == "!" && matches!(text(at + 2), "(" | "[" | "{")).then(|| tokens[at + 2].mate).flatten()
}
