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

//! The markdown members and the user write, as styled terminal lines:
//! headings, **bold**, `code`, lists, quotes and fenced code blocks. What it
//! does not know (tables, links) shows as written.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;
use unicode_width::UnicodeWidthChar;

/// One rendered line: its styled pieces.
pub type MdLine = Vec<Span<'static>>;

const CODE: Color = Color::Cyan;

/// Renders `text` into lines at most `width` columns wide, in `base` style
/// where markdown says nothing.
pub fn render(text: &str, width: usize, base: Style) -> Vec<MdLine> {
    let width = width.max(8);
    let mut out = Vec::new();
    let mut fence: Option<usize> = None; // indent of the open ``` line
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            fence = match fence {
                Some(_) => None,
                None => Some(line.len() - trimmed.len()),
            };
            continue;
        }
        if let Some(indent) = fence {
            let code = line.get(indent.min(line.len() - trimmed.len())..).unwrap_or(line);
            let bar = Span::styled("│ ", Style::default().fg(Color::DarkGray));
            for piece in split_width(code, width - 2) {
                out.push(vec![bar.clone(), Span::styled(piece, base.fg(CODE))]);
            }
            continue;
        }
        if trimmed.is_empty() {
            out.push(Vec::new());
            continue;
        }
        // headings
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) && trimmed[hashes..].starts_with(' ') {
            let mut style = base.add_modifier(Modifier::BOLD);
            if hashes == 1 {
                style = style.add_modifier(Modifier::UNDERLINED);
            }
            wrap_into(&mut out, &inline(trimmed[hashes + 1..].trim(), style), width, "", "");
            continue;
        }
        // quotes, list items: a marker, then the text hanging after it
        let indent = " ".repeat((line.len() - trimmed.len()).min(8));
        if let Some(rest) = trimmed.strip_prefix("> ").or_else(|| (trimmed == ">").then_some("")) {
            let quiet = base.fg(Color::DarkGray);
            wrap_into(&mut out, &inline(rest, quiet), width, &format!("{indent}│ "), &format!("{indent}│ "));
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
            let first = format!("{indent}• ");
            let hang = " ".repeat(first.chars().count());
            wrap_into(&mut out, &inline(rest, base), width, &first, &hang);
            continue;
        }
        let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && digits < 4 && trimmed[digits..].starts_with(". ") {
            let first = format!("{indent}{} ", &trimmed[..digits + 1]);
            let hang = " ".repeat(first.chars().count());
            wrap_into(&mut out, &inline(&trimmed[digits + 2..], base), width, &first, &hang);
            continue;
        }
        wrap_into(&mut out, &inline(line, base), width, "", "");
    }
    if out.is_empty() {
        out.push(Vec::new());
    }
    out
}

/// Whether `text` begins with a block (heading, list, quote, code), which
/// needs a line of its own.
pub fn starts_with_block(text: &str) -> bool {
    let t = text.trim_start();
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    t.starts_with('#')
        || t.starts_with("- ")
        || t.starts_with("* ")
        || t.starts_with('>')
        || t.starts_with("```")
        || (digits > 0 && t[digits..].starts_with(". "))
}

/// The text of a rendered line, for tests and widths.
pub fn plain(line: &MdLine) -> String {
    line.iter().map(|s| s.content.as_ref()).collect()
}

/// Splits a line into styled runs: `code`, **bold**.
fn inline(s: &str, base: Style) -> Vec<(String, Style)> {
    let mut runs: Vec<(String, Style)> = Vec::new();
    let mut cur = String::new();
    let mut bold = false;
    let mut rest = s;
    let flush = |runs: &mut Vec<(String, Style)>, cur: &mut String, bold: bool| {
        if !cur.is_empty() {
            let st = if bold { base.add_modifier(Modifier::BOLD) } else { base };
            runs.push((std::mem::take(cur), st));
        }
    };
    while let Some(c) = rest.chars().next() {
        if c == '`'
            && let Some(end) = rest[1..].find('`')
            && end > 0
        {
            flush(&mut runs, &mut cur, bold);
            runs.push((rest[1..1 + end].to_owned(), base.fg(CODE)));
            rest = &rest[end + 2..];
            continue;
        }
        if rest.starts_with("**") && (bold || rest[2..].contains("**")) {
            flush(&mut runs, &mut cur, bold);
            bold = !bold;
            rest = &rest[2..];
            continue;
        }
        cur.push(c);
        rest = &rest[c.len_utf8()..];
    }
    flush(&mut runs, &mut cur, bold);
    runs
}

/// Wraps styled runs at spaces into lines of `width` columns, the first
/// starting with `first`, the rest with `hang`.
fn wrap_into(out: &mut Vec<MdLine>, runs: &[(String, Style)], width: usize, first: &str, hang: &str) {
    let lead_style = Style::default().fg(Color::DarkGray);
    let mut line: MdLine = Vec::new();
    let mut w = 0; // columns used on the line, its lead included
    let mut empty = true; // nothing but the lead yet
    let new_line = |line: &mut MdLine, w: &mut usize, lead: &str| {
        if !lead.is_empty() {
            line.push(Span::styled(lead.to_owned(), lead_style));
        }
        *w = lead.chars().count();
    };
    new_line(&mut line, &mut w, first);
    for (word, spaced) in words(runs) {
        let ww: usize = word.iter().flat_map(|(t, _)| t.chars()).map(|c| c.width().unwrap_or(0)).sum();
        if !empty && w + usize::from(spaced) + ww > width {
            out.push(std::mem::take(&mut line));
            new_line(&mut line, &mut w, hang);
            empty = true;
        }
        if spaced && !empty {
            push(&mut line, " ", word[0].1);
            w += 1;
        }
        for (t, st) in word {
            for c in t.chars() {
                // a word wider than the line is cut
                let cw = c.width().unwrap_or(0);
                if !empty && w + cw > width {
                    out.push(std::mem::take(&mut line));
                    new_line(&mut line, &mut w, hang);
                }
                let mut b = [0; 4];
                push(&mut line, c.encode_utf8(&mut b), st);
                w += cw;
                empty = false;
            }
        }
    }
    out.push(line);
}

/// Appends `s` to the line, joining it to the last span when the style is
/// the same.
fn push(line: &mut MdLine, s: &str, st: Style) {
    if let Some(last) = line.last_mut()
        && last.style == st
    {
        last.content.to_mut().push_str(s);
        return;
    }
    line.push(Span::styled(s.to_owned(), st));
}

/// Splits runs into words: each word's pieces, and whether a space came
/// before it.
fn words(runs: &[(String, Style)]) -> Vec<(Vec<(String, Style)>, bool)> {
    let mut out: Vec<(Vec<(String, Style)>, bool)> = Vec::new();
    let mut word: Vec<(String, Style)> = Vec::new();
    let mut spaced = false;
    for (t, st) in runs {
        for (k, part) in t.split(' ').enumerate() {
            if k > 0 {
                if !word.is_empty() {
                    out.push((std::mem::take(&mut word), spaced));
                }
                spaced = true;
            }
            if !part.is_empty() {
                word.push((part.to_owned(), *st));
            }
        }
    }
    if !word.is_empty() {
        out.push((word, spaced));
    }
    out
}

/// Cuts a line into pieces of at most `width` columns.
fn split_width(s: &str, width: usize) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut w = 0;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if w + cw > width.max(1) {
            out.push(String::new());
            w = 0;
        }
        out.last_mut().expect("one").push(c);
        w += cw;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str, width: usize) -> Vec<String> {
        render(text, width, Style::default()).iter().map(plain).collect()
    }

    #[test]
    fn marks_go_and_styles_stay() {
        let r = render("a **bold** and `code` here", 80, Style::default());
        assert_eq!(plain(&r[0]), "a bold and code here");
        let bold = r[0].iter().find(|s| s.content.trim() == "bold").unwrap();
        assert!(bold.style.add_modifier.contains(Modifier::BOLD));
        let code = r[0].iter().find(|s| s.content.trim() == "code").unwrap();
        assert_eq!(code.style.fg, Some(CODE));
    }

    #[test]
    fn blocks() {
        assert_eq!(lines("## Plan\n- one\n- two\n1. first", 80), ["Plan", "• one", "• two", "1. first"]);
        assert_eq!(lines("```rust\nlet x = 1;\n```\nafter", 80), ["│ let x = 1;", "after"]);
        assert_eq!(lines("> quoted", 80), ["│ quoted"]);
        // a lone star or backtick stays as written
        assert_eq!(lines("a * b ` c", 80), ["a * b ` c"]);
    }

    #[test]
    fn wraps_with_a_hanging_indent() {
        assert_eq!(lines("- one two three four", 11), ["• one two", "  three", "  four"]);
        assert_eq!(lines("**bold words** wrap here", 10), ["bold words", "wrap here"]);
        assert_eq!(lines("abcdefghijkl", 8), ["abcdefgh", "ijkl"]);
    }
}
