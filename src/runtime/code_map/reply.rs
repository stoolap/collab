//! Render each answer in the same byte budget, including omitted rows.

use std::cmp::Reverse;

use super::files::Tree;
use super::search::{Index, Match, Words, parts, plain_name, test_path, word_file};
use super::{Answer, Definition, Kind, NO_MATCH, links, rust};

pub(super) const BUDGET: usize = 3_200;
const SNIPPET_BYTES: usize = 720;
const SHARED_CALLERS: usize = 3;

#[derive(Default)]
pub(super) struct Rows {
    text: String,
    pub(super) omitted: usize,
}

impl Rows {
    pub(super) fn add(&mut self, text: &str) {
        let text = clean(text);
        // Leave room for the omission count and the one-line re-export list.
        if self.text.len() + text.len() < BUDGET - 440 {
            self.text.push_str(&text);
            self.text.push('\n');
        } else {
            self.omitted += 1;
        }
    }

    fn finish(mut self, tail: &str, words_only: bool) -> Answer {
        if self.omitted != 0 {
            use std::fmt::Write;
            let _ = writeln!(self.text, "{} more: add a word or a path.", self.omitted);
        }
        self.text.push_str(tail);
        while self.text.ends_with('\n') {
            self.text.pop();
        }
        Answer { text: self.text, words_only, result: "ok" }
    }
}

fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect()
}

fn prefix(s: &str, bytes: usize) -> &str {
    &s[..s.floor_char_boundary(bytes.min(s.len()))]
}

fn name(d: &Definition<'_>) -> String {
    d.container.map_or_else(|| d.name.to_owned(), |p| format!("{p}::{}", d.name))
}

pub(super) fn file(tree: &Tree<'_>, paths: &[&str], requested: &str, symbol: Option<&str>, stopped: &dyn Fn() -> bool) -> Option<Answer> {
    let requested = tree.relative(requested)?;
    let i = paths.binary_search(&requested.as_str()).ok()?;
    let path = paths[i];
    let text = tree.text(path, stopped)?;
    let mut out = Rows::default();
    if !path.ends_with(".rs") {
        out.add("No outline for this language.");
        if let Some(symbol) = symbol {
            let input = [symbol.to_owned()];
            let found = word_file(i, &text, &Words::new(&input), stopped)?;
            out.omitted += found.more;
            for (line, text) in found.lines {
                out.add(&format!("{path}:{line}  {text}"));
            }
        }
        return Some(out.finish("", true));
    }
    let source = rust::outline(&text, stopped)?;
    if let Some(symbol) = symbol {
        let matches = |d: &Definition<'_>| plain_name(d.name) == plain_name(symbol) || name(d) == symbol;
        let has_type = source.definitions.iter().any(|d| d.kind == Kind::Type && matches(d));
        let mut found = source.definitions.iter().filter(|d| (!has_type || d.kind != Kind::Impl) && matches(d));
        let first = found.next()?;
        if let Some(second) = found.next() {
            out.add("More than one definition. Add its container to the name.");
            for d in [first, second].into_iter().chain(found) {
                out.add(&format!("{path}:{}-{}  {}", d.first, d.last, name(d)));
            }
        } else {
            definition(&mut out, path, first, &text, true);
        }
    } else {
        out.add(&format!("Outline: {path}"));
        for d in &source.definitions {
            out.add(&format!("{}-{}  {} {}", d.first, d.last, kind(d.kind), name(d)));
        }
    }
    Some(out.finish("", false))
}

fn kind(kind: Kind) -> &'static str {
    match kind {
        Kind::Function => "fn",
        Kind::Type => "type",
        Kind::Impl => "impl",
        Kind::Module => "mod",
        Kind::Constant => "const",
        Kind::Static => "static",
        Kind::Macro => "macro",
    }
}

fn definition(out: &mut Rows, path: &str, d: &Definition<'_>, source: &str, matching_lines: bool) {
    out.add(&format!("Definition: {path}:{}-{}  {}", d.first, d.last, name(d)));
    let signature = source[d.signature.clone()].split_whitespace().collect::<Vec<_>>().join(" ");
    out.add(&format!("  {}", prefix(&signature, SNIPPET_BYTES)));
    if let Some(body) = &d.body {
        let text = &source[body.clone()];
        if text.len() <= SNIPPET_BYTES && d.last - d.first <= 8 {
            out.add(text);
        } else if matching_lines {
            let first = d.first + source[d.span.start..body.start].bytes().filter(|b| *b == b'\n').count();
            for (i, line) in text.lines().enumerate() {
                if parts(line).any(|w| parts(d.name).any(|n| n.eq_ignore_ascii_case(w))) {
                    out.add(&format!("  {}  {}", first + i, prefix(line.trim(), 240)));
                }
            }
        }
    }
}

impl Index<'_> {
    pub(super) fn reply(&self, tree: &Tree<'_>, paths: &[&str], stopped: &dyn Fn() -> bool) -> Option<Answer> {
        if self.partial {
            return self.partial_reply(paths, stopped);
        }
        let mut ranked = Vec::new();
        for (i, p) in self.places.iter().enumerate() {
            if i % 256 == 0 && stopped() {
                return None;
            }
            let exact = p.name.as_ref() == self.words.exact && p.kind != Kind::Impl;
            let full = self.words.full();
            if !exact && (full == 0 || p.matched.covers() != full) {
                continue;
            }
            let rank = p.matched.0.map(|bits| self.words.weight(bits));
            ranked.push((!exact, exact && p.test, Reverse(rank), p.test, p.file, p.first, i));
        }
        ranked.sort_unstable();
        let Some(&(not_exact, _, _, _, _, _, id)) = ranked.first() else { return self.word_reply(paths) };
        let exact = !not_exact;
        let p = &self.places[id];
        let mut out = Rows::default();
        self.dropped(&mut out);
        let same_name: Vec<_> = ranked.iter().map(|r| &self.places[r.6]).filter(|d| d.name == p.name && d.kind != Kind::Impl).collect();
        if same_name.len() > 1 {
            out.add("More than one definition. Add a path or use PATH:NAME.");
            for d in &same_name {
                out.add(&format!("{}:{}-{}  {}", paths[d.file], d.first, d.last, d.scope()));
            }
            let tail = if same_name.len() <= SHARED_CALLERS { links::render(tree, paths, &same_name, &mut out, stopped)? } else { String::new() };
            return Some(out.finish(&tail, false));
        }
        let text = tree.text(paths[p.file], stopped)?;
        let source = rust::outline(&text, stopped)?;
        let d = source.definitions.iter().find(|d| d.first == p.first && plain_name(d.name) == p.name.as_ref())?;
        definition(&mut out, paths[p.file], d, &text, false);
        let tail = links::render(tree, paths, &[p], &mut out, stopped)?;
        if !exact {
            for (_, _, _, _, _, _, id) in ranked.iter().skip(1) {
                let p = &self.places[*id];
                out.add(&format!("Other match: {}:{}-{}  {}", paths[p.file], p.first, p.last, p.scope()));
            }
        }
        Some(out.finish(&tail, false))
    }

    fn dropped(&self, out: &mut Rows) {
        if self.words.dropped != 0 {
            out.add(&format!("Words left out: {}.", self.words.dropped));
        }
    }

    fn partial_reply(&self, paths: &[&str], stopped: &dyn Fn() -> bool) -> Option<Answer> {
        let mut out = Rows::default();
        if self.places.is_empty() && self.path_matches.is_empty() {
            if self.words.dropped == 0 {
                return None;
            }
            out.add(NO_MATCH);
            self.dropped(&mut out);
            return Some(Answer { result: "no_match", ..out.finish("", false) });
        }
        let mut covered = 0;
        let mut ranked = Vec::new();
        let candidates = self.places.iter().enumerate().map(|(id, p)| (p.file, p.first, p.test, p.matched, Some(id)));
        let files = self.path_matches.iter().map(|&(file, bits)| (file, 0, test_path(paths[file]), Match([bits, 0, 0, 0]), None));
        for (i, (file, first, test, matched, id)) in candidates.chain(files).enumerate() {
            if i % 256 == 0 && stopped() {
                return None;
            }
            covered |= matched.0[0] | matched.0[1];
            let bits = matched.covers();
            let tiers = matched.0.map(|tier| self.words.weight(tier));
            ranked.push((Reverse((bits.count_ones(), self.words.weight(bits))), Reverse(tiers), test, file, first, id));
        }
        ranked.sort_unstable();
        out.add("Partial matches:");
        self.dropped(&mut out);
        let missing: Vec<_> = self.words.terms.iter().enumerate().filter(|(i, _)| covered & (1 << i) == 0).map(|(_, term)| term.as_str()).collect();
        if !missing.is_empty() {
            out.add(&format!("No match for: {}.", missing.join(", ")));
        }
        const CANDIDATES: usize = 10;
        out.omitted = ranked.len().saturating_sub(CANDIDATES);
        for (_, _, _, file, first, id) in ranked.into_iter().take(CANDIDATES) {
            if let Some(id) = id {
                let p = &self.places[id];
                out.add(&format!("{}:{first}-{}  {}", paths[file], p.last, p.scope()));
            } else {
                out.add(&format!("Path match: {}", paths[file]));
            }
        }
        Some(Answer { result: "partial", ..out.finish("", false) })
    }

    fn word_reply(&self, paths: &[&str]) -> Option<Answer> {
        if self.fallback.is_empty() {
            return None;
        }
        let mut hits: Vec<_> = self.fallback.iter().collect();
        hits.sort_by_key(|f| (Reverse(self.words.weight(self.words.within(paths[f.file]))), Reverse(f.lines.len() + f.more), f.file));
        let mut out = Rows::default();
        self.dropped(&mut out);
        out.add("No outline for this language. Word matches:");
        for f in hits {
            out.add(paths[f.file]);
            for (line, text) in &f.lines {
                out.add(&format!("  {line}  {text}"));
            }
            out.omitted += f.more;
        }
        Some(out.finish("", true))
    }
}
