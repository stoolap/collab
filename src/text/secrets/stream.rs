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

use super::{BODY, HIDDEN, PREFIXES, key_body_valid, mask, pem_body, token};

// Hold only an unfinished candidate, not the text already on screen.
// An overlong candidate stays hidden until its delimiter.
const TAIL: usize = 128;
const PEM: &str = "-----BEGIN ";
const END: &str = "-----END ";
const BEARER: &str = "Bearer ";

#[derive(Default)]
pub(crate) struct Stream {
    tail: String,
    word: bool,
    hide: Hide,
}

#[derive(Default)]
enum Hide {
    #[default]
    None,
    Token(bool),
    Url,
    PemHead,
    PemEnd(usize),
    PemDashes(usize),
}

fn token_body(c: char, bearer: bool) -> bool {
    token(c) || bearer && ".+/=".contains(c)
}

fn url_end(c: char) -> bool {
    "/?#@".contains(c) || c.is_whitespace()
}

fn prefix_start(rest: &str) -> bool {
    let Some((&first, tail)) = rest.as_bytes().split_first() else { return false };
    let second = tail.first().copied();
    // Fast rejection before scanning the known full prefixes.
    let next: &[u8] = match first {
        b'-' => b"-",
        b'A' => b"KSI",
        b'B' => b"e",
        b'g' => b"hil",
        b's' => b"k",
        b'r' => b"k",
        b'w' => b"h",
        b'x' => b"o",
        b'n' => b"p",
        b'h' => b"f",
        _ => return false,
    };
    second.is_none_or(|c| next.contains(&c))
}

impl Stream {
    pub(crate) fn pending(&self) -> bool {
        !self.tail.is_empty() || !matches!(self.hide, Hide::None)
    }

    pub(crate) fn replace(&mut self, text: String) -> String {
        // ACP can repeat an interrupted response as final text. Apply the
        // same rules to the replacement, including its unfinished tail.
        *self = Self::default();
        let mut safe = self.push_owned(text);
        safe.push_str(&self.finish());
        safe
    }

    pub(crate) fn push_owned(&mut self, piece: String) -> String {
        if self.tail.is_empty() && matches!(self.hide, Hide::None) {
            let mut word = self.word;
            let mut chars = piece.char_indices();
            if !chars.any(|(i, c)| {
                let candidate = c == ':' || !word && prefix_start(&piece[i..]);
                word = token(c);
                candidate
            }) {
                self.word = word;
                return piece;
            }
        }
        self.push(&piece)
    }

    fn push(&mut self, piece: &str) -> String {
        if self.tail.is_empty() {
            self.scan(piece, false)
        } else {
            let mut rest = std::mem::take(&mut self.tail);
            rest.push_str(piece);
            let out = self.scan(&rest, false);
            // Keep the allocation when the next candidate still fits.
            if self.tail.is_empty() {
                rest.clear();
                if rest.capacity() <= TAIL {
                    self.tail = rest;
                }
            }
            out
        }
    }

    pub(crate) fn finish(&mut self) -> String {
        let mut old = std::mem::take(self);
        let rest = std::mem::take(&mut old.tail);
        old.scan(&rest, true)
    }

    fn scan(&mut self, mut rest: &str, end: bool) -> String {
        let mut out = String::with_capacity(rest.len());
        while let Some(c) = rest.chars().next() {
            if self.hidden(c) {
                rest = &rest[c.len_utf8()..];
                continue;
            }
            if let Some(url) = rest.strip_prefix("://") {
                let close = url.find(url_end);
                let n = close.unwrap_or(url.len());
                if n + 3 > TAIL || end && close.is_none() && url.contains(':') {
                    out.push_str("://");
                    out.push_str(HIDDEN);
                    rest = &url[n..];
                    self.hide = if close.is_none() { Hide::Url } else { Hide::None };
                    self.word = false;
                    continue;
                } else if let Some(n) = close {
                    if url[n..].starts_with('@') {
                        let len = 4 + n;
                        out.push_str(&mask(&rest[..len]));
                        rest = &rest[len..];
                        self.word = false;
                        continue;
                    }
                } else if !end {
                    self.tail.push_str(rest);
                    break;
                }
            }
            if !self.word && prefix_start(rest) {
                if rest.starts_with(PEM) {
                    if let Some(body) = pem_body(rest) {
                        out.push_str(&rest[..body]);
                        out.push_str(HIDDEN);
                        self.hide = Hide::PemEnd(0);
                        rest = &rest[body..];
                        continue;
                    }
                    let line = rest.find('\n').or_else(|| rest.find("\\n"));
                    if line.is_none() && !end {
                        if rest.len() <= TAIL {
                            self.tail.push_str(rest);
                            break;
                        }
                        out.push_str(PEM);
                        out.push_str(HIDDEN);
                        self.hide = Hide::PemHead;
                        rest = &rest[PEM.len()..];
                        continue;
                    }
                }
                let prefixes = PREFIXES.iter().map(|&(p, _)| p).chain([BEARER, PEM]);
                if !end && prefixes.clone().any(|p| p.len() > rest.len() && p.starts_with(rest)) {
                    self.tail.push_str(rest);
                    break;
                }
                if let Some((p, aws)) = PREFIXES.iter().copied().chain([(BEARER, false)]).find(|(p, _)| rest.starts_with(p)) {
                    let bearer = p == BEARER;
                    let body = &rest[p.len()..];
                    let stop = body.find(|c| !token_body(c, bearer));
                    let n = stop.unwrap_or(body.len());
                    let whole = &rest[..p.len() + n];
                    let valid = if bearer { n >= BODY } else { key_body_valid(&body[..n], aws) };
                    if stop.is_some() || end || whole.len() > TAIL || valid {
                        if valid || whole.len() > TAIL || end && n > 0 && stop.is_none() {
                            out.push_str(p);
                            out.push_str(HIDDEN);
                        } else {
                            out.push_str(&mask(whole));
                        }
                        self.word = true;
                        if stop.is_none() {
                            self.hide = Hide::Token(bearer);
                        }
                        rest = &body[n..];
                    } else {
                        self.tail.push_str(rest);
                        break;
                    }
                    continue;
                }
            }
            if !end && (rest == ":" || rest == ":/") {
                self.tail.push_str(rest);
                break;
            }
            out.push(c);
            self.word = token(c);
            rest = &rest[c.len_utf8()..];
        }
        out
    }

    fn hidden(&mut self, c: char) -> bool {
        match &mut self.hide {
            Hide::None => false,
            Hide::Token(bearer) if token_body(c, *bearer) => true,
            Hide::Url if !url_end(c) => true,
            Hide::Token(_) | Hide::Url => {
                self.hide = Hide::None;
                false
            }
            Hide::PemHead => {
                if c == '\n' {
                    self.hide = Hide::PemEnd(0);
                }
                true
            }
            Hide::PemEnd(n) => {
                if Some(c as u32) == END.as_bytes().get(*n).map(|&b| u32::from(b)) {
                    *n += 1;
                    if *n == END.len() {
                        self.hide = Hide::PemDashes(0);
                    }
                } else {
                    *n = if c == '-' { (*n + 1).min(5) } else { 0 };
                }
                true
            }
            Hide::PemDashes(n) => {
                *n = if c == '-' { *n + 1 } else { 0 };
                if *n == 5 {
                    self.hide = Hide::None;
                    self.word = true;
                }
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_masks_complete_credentials_at_every_split() {
        for prefix in PREFIXES.iter().map(|&(p, _)| p).chain([BEARER, PEM]) {
            assert!(prefix_start(prefix), "{prefix}");
        }
        for (text, private) in [
            ("Hi ghp_0123456789abcdef and more.", "0123456789abcdef"),
            ("key sk-proj-fixture0123456789abcdef. End", "fixture0123456789abcdef"),
            ("Authorization: Bearer fixture017.ABC+016= next", "fixture017.ABC+016="),
            ("AKIAIOSFODNN7EXAMPLE and next", "IOSFODNN7EXAMPLE"),
            ("db://user:fixture@host/path", "fixture"),
            ("hi\n-----BEGIN PRIVATE KEY-----\nfixture\n-----END PRIVATE KEY-----\nok", "fixture"),
            (r"-----BEGIN PRIVATE KEY-----\nfixture\n-----END PRIVATE KEY-----\nok", "fixture"),
        ] {
            for (at, _) in text.char_indices().chain([(text.len(), '\0')]) {
                let mut guard = Stream::default();
                let (first, rest) = text.split_at(at);
                let mut shown = guard.push_owned(first.into());
                assert!(!shown.contains(private), "{at}: {shown}");
                for c in rest.chars() {
                    shown.push_str(&guard.push_owned(c.encode_utf8(&mut [0; 4]).into()));
                    assert!(!shown.contains(private), "{at}: {shown}");
                }
                shown.push_str(&guard.finish());
                assert_eq!(shown, mask(text), "{at}: {text}");
            }
        }
    }

    #[test]
    fn a_stream_only_holds_candidates_and_caps_the_buffer() {
        let mut guard = Stream::default();
        assert_eq!(guard.push("Ordinary text and unicode → "), "Ordinary text and unicode → ");
        assert_eq!(guard.push("g"), "");
        assert_eq!(guard.push("reat work"), "great work");
        assert_eq!(guard.push(" ghp_"), " ");
        for _ in 0..2 * TAIL {
            let safe = guard.push("x");
            assert!(!safe.contains('x'));
            assert!(guard.tail.len() <= TAIL);
        }
        assert_eq!(guard.push(" next"), " next");
        assert_eq!(guard.push(" db://user:private"), " db");
        assert_eq!(guard.finish(), "://…[secret]");
        assert_eq!(guard.push("new turn"), "new turn");
    }

    #[test]
    fn a_replacement_masks_an_entirely_held_candidate_and_resets_the_stream() {
        let mut guard = Stream::default();
        assert_eq!(guard.push("Bearer somepartial"), "");
        assert!(guard.pending());
        assert_eq!(guard.replace("Bearer somepartial".into()), "Bearer …[secret]");
        assert!(!guard.pending());
        assert_eq!(guard.push("ordinary text"), "ordinary text");
    }
}
