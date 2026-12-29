//! Rank definitions after filtering the files by question text.

use std::collections::HashMap;

use super::{Definition, Kind, files::Tree, rust};

pub(super) type Bits = u32;
pub(super) const MAX_WORDS: usize = Bits::BITS as usize;
const INPUT_WORDS: usize = 24;

/// Each tier has a separate bit set, so a lower tier cannot outscore it.
#[derive(Clone, Copy, Default)]
pub(super) struct Match(pub [Bits; 4]);

impl Match {
    pub(super) fn covers(self) -> Bits {
        self.0.into_iter().fold(0, |a, b| a | b)
    }
}

pub(super) struct Words<'a> {
    pub exact: &'a str,
    pub terms: Vec<String>,
    pub files: [usize; MAX_WORDS],
    pub dropped: usize,
}

impl<'a> Words<'a> {
    pub(super) fn new(words: &'a [String]) -> Self {
        let mut terms = Vec::new();
        for word in words.iter().flat_map(|s| parts(s)).map(str::to_lowercase) {
            if !terms.contains(&word) && terms.len() < MAX_WORDS {
                terms.push(word);
            }
        }
        Self { exact: words.first().map_or("", |s| plain_name(s)), terms, files: [0; MAX_WORDS], dropped: 0 }
    }

    fn select(&mut self, input: &[String], tree: &Tree<'_>, paths: &[&str], stopped: &dyn Fn() -> bool) -> Option<()> {
        let limit = if input.len() > INPUT_WORDS { INPUT_WORDS } else { MAX_WORDS };
        if self.terms.len() < limit {
            return Some(());
        }
        let mut terms = HashMap::new();
        for (position, term) in input.iter().flat_map(|s| parts(s)).map(str::to_lowercase).enumerate() {
            terms.entry(term).or_insert((position, 0, 0));
        }
        if terms.len() <= limit {
            return Some(());
        }
        for (file, path) in paths.iter().enumerate() {
            if stopped() {
                return None;
            }
            let Some(text) = tree.text(path, stopped) else { continue };
            for (i, part) in parts(path).chain(parts(&text)).enumerate() {
                if i % 256 == 0 && stopped() {
                    return None;
                }
                let part = if part.bytes().any(|b| b.is_ascii_uppercase()) {
                    std::borrow::Cow::Owned(part.to_ascii_lowercase())
                } else {
                    std::borrow::Cow::Borrowed(part)
                };
                if let Some((_, count, last)) = terms.get_mut(part.as_ref())
                    && *last != file + 1
                {
                    *count += 1;
                    *last = file + 1;
                }
            }
        }
        let mut ranked: Vec<_> = terms.into_iter().collect();
        ranked.sort_unstable_by_key(|(_, (position, count, _))| (*count == 0, *count, *position));
        self.dropped = ranked.len() - limit;
        ranked.truncate(limit);
        ranked.sort_unstable_by_key(|(_, (position, _, _))| *position);
        self.terms = ranked.into_iter().map(|(term, _)| term).collect();
        Some(())
    }

    pub(super) fn hits(&self, text: &str) -> Bits {
        self.terms.iter().enumerate().fold(0, |bits, (i, term)| if term.eq_ignore_ascii_case(text) { bits | 1 << i } else { bits })
    }

    pub(super) fn within(&self, s: &str) -> Bits {
        parts(s).fold(0, |bits, w| bits | self.hits(w))
    }

    fn present(&self, text: &str, path: Bits) -> Bits {
        self.terms.iter().enumerate().fold(path, |bits, (i, term)| if bits & (1 << i) != 0 || contains_folded(text, term) { bits | 1 << i } else { bits })
    }

    pub(super) fn full(&self) -> Bits {
        Bits::MAX.checked_shr((MAX_WORDS - self.terms.len()) as u32).unwrap_or_default()
    }

    pub(super) fn remember(&mut self, set: Bits) {
        for i in indices(set) {
            self.files[i] += 1;
        }
    }

    pub(super) fn weight(&self, set: Bits) -> usize {
        indices(set).map(|i| 1 + 128 / self.files[i].max(1)).sum()
    }
}

/// The filter can include strings and comments. It cannot drop a word the
/// Rust scanner would match, including a word in camel case.
fn contains_folded(text: &str, word: &str) -> bool {
    if text.contains(word) {
        return true;
    }
    let Some(first) = word.chars().next() else { return true };
    [first, first.to_ascii_uppercase()]
        .into_iter()
        .any(|c| text.match_indices(c).any(|(i, _)| text.as_bytes()[i..].get(..word.len()).is_some_and(|w| w.eq_ignore_ascii_case(word.as_bytes()))))
}

fn indices(set: Bits) -> impl Iterator<Item = usize> {
    (0..MAX_WORDS).filter(move |i| set & (1 << i) != 0)
}

pub(super) fn plain_name(name: &str) -> &str {
    name.strip_prefix("r#").unwrap_or(name)
}

/// Split separators and case changes, including the end of an acronym.
pub(super) fn parts(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).flat_map(|mut word| {
        std::iter::from_fn(move || {
            let mut chars = word.char_indices().peekable();
            let (_, mut prev) = chars.next()?;
            let mut end = word.len();
            while let Some((i, current)) = chars.next() {
                if current.is_uppercase() && (prev.is_lowercase() || chars.peek().is_some_and(|(_, next)| next.is_lowercase())) {
                    end = i;
                    break;
                }
                prev = current;
            }
            let (head, rest) = word.split_at(end);
            word = rest;
            Some(head)
        })
    })
}

pub(super) struct Place {
    pub file: usize,
    pub first: usize,
    pub last: usize,
    pub name: Box<str>,
    pub container: Option<Box<str>>,
    pub kind: Kind,
    pub test: bool,
    pub matched: Match,
}

impl Place {
    pub(super) fn scope(&self) -> String {
        self.container.as_ref().map_or_else(|| self.name.to_string(), |p| format!("{p}::{}", self.name))
    }
}

pub(super) struct WordFile {
    pub file: usize,
    pub lines: Vec<(usize, String)>,
    pub more: usize,
    pub hits: Bits,
}

pub(super) struct Index<'a> {
    pub words: Words<'a>,
    pub places: Vec<Place>,
    pub fallback: Vec<WordFile>,
    pub partial: bool,
    pub path_matches: Vec<(usize, Bits)>,
}

impl<'a> Index<'a> {
    pub(super) fn read(tree: &Tree<'_>, paths: &[&str], input: &'a [String], stopped: &dyn Fn() -> bool) -> Option<Self> {
        let mut index = Self { words: Words::new(input), places: Vec::new(), fallback: Vec::new(), partial: false, path_matches: Vec::new() };
        if index.words.terms.is_empty() {
            return Some(index);
        }
        if input.len() == 1 && !index.words.exact.is_empty() {
            index.exact(tree, paths, stopped)?;
            if !index.places.is_empty() {
                return Some(index);
            }
        }
        if input.len() > INPUT_WORDS || index.words.terms.len() == MAX_WORDS {
            index.words.select(input, tree, paths, stopped)?;
        }
        let mut possible = Vec::new();
        for (i, path) in paths.iter().enumerate() {
            if stopped() {
                return None;
            }
            let Some(text) = tree.text(path, stopped) else { continue };
            let path_bits = index.words.within(path);
            let present = index.words.present(&text, path_bits);
            index.words.remember(present);
            let rust = path.ends_with(".rs");
            if rust && present != 0 {
                possible.push((i, path_bits));
            } else if path_bits != 0 {
                index.path_matches.push((i, path_bits));
            }
            if present != index.words.full() {
                continue;
            }
            if rust {
                index.rust_file(i, path, path_bits, &text, stopped)?;
            } else if let Some(file) = word_file(i, &text, &index.words, stopped) {
                index.fallback.push(file);
            }
        }
        if index.places.is_empty() && index.fallback.is_empty() {
            index.partial = true;
            for (i, path_bits) in possible {
                if stopped() {
                    return None;
                }
                let Some(text) = tree.text(paths[i], stopped) else { continue };
                let before = index.places.len();
                index.rust_file(i, paths[i], path_bits, &text, stopped)?;
                if path_bits != 0 && index.places.len() == before {
                    index.path_matches.push((i, path_bits));
                }
            }
        }
        Some(index)
    }

    fn exact(&mut self, tree: &Tree<'_>, paths: &[&str], stopped: &dyn Fn() -> bool) -> Option<()> {
        for (file, path) in paths.iter().enumerate().filter(|(_, p)| p.ends_with(".rs")) {
            if stopped() {
                return None;
            }
            let Some(text) = tree.text(path, stopped).filter(|s| s.contains(self.words.exact)) else { continue };
            let source = rust::outline(&text, stopped)?;
            for d in source.definitions.iter().filter(|d| d.kind != Kind::Impl && plain_name(d.name) == self.words.exact) {
                let matched = Match([self.words.within(path), 0, 0, 0]);
                self.places.push(place(file, path, d, matched));
            }
        }
        Some(())
    }

    fn rust_file(&mut self, file: usize, path: &str, path_bits: Bits, text: &str, stopped: &dyn Fn() -> bool) -> Option<()> {
        let source = rust::scan(text, stopped)?;
        let mut body = vec![0; source.definitions.len()];
        let mut scopes: Vec<usize> = Vec::new();
        let mut defs = source.definitions.iter().enumerate().peekable();
        for (i, u) in source.uses.iter().enumerate() {
            if i % 256 == 0 && stopped() {
                return None;
            }
            while let Some((j, _)) = defs.next_if(|(_, d)| d.span.start <= u.offset) {
                pop_scopes(&mut scopes, &source.definitions, source.definitions[j].span.start);
                scopes.push(j);
            }
            pop_scopes(&mut scopes, &source.definitions, u.offset);
            if let Some(&j) = scopes.last() {
                body[j] |= self.words.within(plain_name(u.name));
            }
        }
        for (d, body) in source.definitions.iter().zip(body) {
            let name = plain_name(d.name);
            let names = self.words.within(name) | d.container.map_or(0, |p| self.words.within(p));
            let docs = d.docs.as_ref().map_or(0, |r| self.words.within(&text[r.clone()]));
            let matched = Match([path_bits, names, docs, body]);
            if if self.partial { path_bits | names != 0 } else { matched.covers() == self.words.full() } {
                self.places.push(place(file, path, d, matched));
            }
        }
        Some(())
    }
}

fn place(file: usize, path: &str, d: &Definition<'_>, matched: Match) -> Place {
    Place {
        file,
        first: d.first,
        last: d.last,
        name: plain_name(d.name).into(),
        container: d.container.map(Into::into),
        kind: d.kind,
        test: d.test || test_path(path),
        matched,
    }
}

fn pop_scopes(scopes: &mut Vec<usize>, defs: &[Definition<'_>], at: usize) {
    while scopes.last().is_some_and(|i| defs[*i].span.end <= at) {
        scopes.pop();
    }
}

pub(super) fn test_path(path: &str) -> bool {
    path.split('/').any(|p| matches!(p, "tests" | "tests.rs") || p.ends_with("_test.rs"))
}

pub(super) fn word_file(file: usize, text: &str, words: &Words<'_>, stopped: &dyn Fn() -> bool) -> Option<WordFile> {
    let mut found = WordFile { file, lines: Vec::new(), more: 0, hits: 0 };
    if words.terms.is_empty() {
        return None;
    }
    for (line, text) in text.lines().enumerate() {
        if line % 64 == 0 && stopped() {
            return None;
        }
        let hits = words.within(text);
        if hits != 0 {
            found.hits |= hits;
            if found.lines.len() < 3 {
                let head = text.trim();
                found.lines.push((line + 1, head[..head.floor_char_boundary(240)].into()));
            } else {
                found.more += 1;
            }
        }
    }
    (found.hits == words.full()).then_some(found)
}
