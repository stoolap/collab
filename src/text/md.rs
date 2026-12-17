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
//! headings, **bold**, *italic*, ~~struck~~, `code`, [links](url) as their
//! text, lists, quotes, rules, tables as columns and fenced code blocks.
//! What it does not know (images, html) shows as written.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;
use std::borrow::Cow;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::LineBreak;

/// One rendered line: its styled pieces.
pub type MdLine = Vec<Span<'static>>;

const CODE: Color = Color::Cyan;

/// Renders `text` into lines at most `width` columns wide, in `base` style
/// where markdown says nothing.
pub fn render(text: &str, width: usize, base: Style) -> Vec<MdLine> {
    render_mapped(text, width, base, |_, _, _| {})
}

/// Report each row's break and the number of columns in its display prefix.
pub(crate) fn render_mapped(text: &str, width: usize, base: Style, mut row_start: impl FnMut(usize, LineBreak, usize)) -> Vec<MdLine> {
    let width = width.max(8);
    let mut out = Vec::new();
    let mut fence: Option<usize> = None; // indent of the open ``` line
    let mut lang = None; // the language it names, for its colours
    let all: Vec<&str> = text.lines().collect();
    let mut at = 0;
    while at < all.len() {
        let line = all[at];
        at += 1;
        let trimmed = line.trim_start();
        if let Some(word) = trimmed.strip_prefix("```") {
            fence = match fence {
                Some(_) => None,
                None => Some(line.len() - trimmed.len()),
            };
            // its first word: ```rust,ignore and ```rust title=x are Rust
            lang = word.split([' ', ',']).next().and_then(super::syntax::lang);
            continue;
        }
        if let Some(indent) = fence {
            let code = line.get(indent.min(line.len() - trimmed.len())..).unwrap_or(line);
            let bar = Span::styled("│ ", Style::default().fg(Color::DarkGray));
            for (i, piece) in split_width(code, width - 2).into_iter().enumerate() {
                row_start(out.len(), if i == 0 { LineBreak::Hard } else { LineBreak::Soft(0) }, 2);
                let mut row = vec![bar.clone()];
                match lang {
                    Some(lang) => row.extend(super::syntax::highlight(lang, &piece, base)),
                    None => row.push(Span::styled(piece, base.fg(CODE))),
                }
                out.push(row);
            }
            continue;
        }
        if trimmed.is_empty() {
            out.push(Vec::new());
            continue;
        }
        // a table: a head of cells, its rule, then its rows
        if trimmed.contains('|') && all.get(at).is_some_and(|l| table_rule(l)) {
            let mut rows = vec![cells(line)];
            at += 1;
            while let Some(row) = all.get(at).filter(|l| l.contains('|') && !l.trim().is_empty()) {
                rows.push(cells(row));
                at += 1;
            }
            table(&mut out, &rows, width, base, &mut row_start);
            continue;
        }
        // a rule: ---, *** or ___ alone
        let marks: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
        if marks.len() >= 3 && ["-", "*", "_"].iter().any(|m| marks.chars().all(|c| m.starts_with(c))) {
            out.push(vec![Span::styled("─".repeat(width), Style::default().fg(Color::DarkGray))]);
            continue;
        }
        // headings
        if let Some(hashes) = heading_level(trimmed) {
            let mut style = base.add_modifier(Modifier::BOLD);
            if hashes == 1 {
                style = style.add_modifier(Modifier::UNDERLINED);
            }
            wrap_into(&mut out, &inline(trimmed[hashes + 1..].trim(), style), width, ("", ""), &mut row_start);
            continue;
        }
        // quotes, list items: a marker, then the text hanging after it
        let indent = " ".repeat((line.len() - trimmed.len()).min(8));
        if let Some(rest) = trimmed.strip_prefix("> ").or_else(|| (trimmed == ">").then_some("")) {
            let quiet = base.fg(Color::DarkGray);
            let lead = format!("{indent}│ ");
            wrap_into(&mut out, &inline(rest, quiet), width, (&lead, &lead), &mut row_start);
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
            let first = format!("{indent}• ");
            let hang = " ".repeat(first.chars().count());
            wrap_into(&mut out, &inline(rest, base), width, (&first, &hang), &mut row_start);
            continue;
        }
        let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && digits < 4 && trimmed[digits..].starts_with(". ") {
            let first = format!("{indent}{} ", &trimmed[..digits + 1]);
            let hang = " ".repeat(first.chars().count());
            wrap_into(&mut out, &inline(&trimmed[digits + 2..], base), width, (&first, &hang), &mut row_start);
            continue;
        }
        wrap_into(&mut out, &inline(line, base), width, ("", ""), &mut row_start);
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
    t.starts_with('#') || starts_with_other_block(t)
}

fn heading_level(t: &str) -> Option<usize> {
    let hashes = t.bytes().take_while(|&b| b == b'#').count();
    ((1..=6).contains(&hashes) && t[hashes..].starts_with(' ')).then_some(hashes)
}

fn starts_with_other_block(t: &str) -> bool {
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    t.starts_with("- ") || t.starts_with("* ") || t.starts_with('>') || t.starts_with("```") || (digits > 0 && t[digits..].starts_with(". "))
}

/// The text of a rendered line, for tests and widths.
pub fn plain(line: &MdLine) -> String {
    line.iter().map(|s| s.content.as_ref()).collect()
}

/// Whether one line of prose fits, without counting its Markdown delimiters
/// or the destinations of its links. Block Markdown needs its own space.
pub(crate) fn inline_fits(text: &str, width: usize) -> bool {
    let t = text.trim_start();
    if text.contains(['\n', '\r']) || heading_level(t).is_some() || starts_with_other_block(t) || text.contains("![") {
        return false;
    }
    if text.width() <= width {
        return true;
    }
    // Plain text needs no parser. Bound the inline parse even for a long URL.
    text.len() <= 4096 && text.contains(['`', '[', '*', '_', '~']) && inline(text, Style::default()).iter().map(|(run, _)| run.width()).sum::<usize>() <= width
}

/// Splits a line into styled runs: `code`, **bold**, *italic* or _italic_,
/// ~~struck~~, and a [link](url) as its text.
fn inline(s: &str, base: Style) -> Vec<(String, Style)> {
    let mut runs: Vec<(String, Style)> = Vec::new();
    let mut cur = String::new();
    let (mut bold, mut strike) = (false, false);
    let mut italic: Option<char> = None; // the * or _ that opened it
    let mut prev: Option<char> = None; // the character before `rest`
    let mut rest = s;
    let mut may_end_link = true;
    let style = |bold: bool, italic: bool, strike: bool| {
        let mut st = base;
        for (on, m) in [(bold, Modifier::BOLD), (italic, Modifier::ITALIC), (strike, Modifier::CROSSED_OUT)] {
            if on {
                st = st.add_modifier(m);
            }
        }
        st
    };
    let flush = |runs: &mut Vec<(String, Style)>, cur: &mut String, st: Style| {
        if !cur.is_empty() {
            runs.push((std::mem::take(cur), st));
        }
    };
    // inside a word (snake_case, 2*3) or before a space it is no mark
    let word = |ch: Option<char>| ch.is_some_and(char::is_alphanumeric);
    // Where the last * and the last _ that can close stand. An opener needs
    // one after it: found once here, not by a scan of the rest per opener.
    let last_closer =
        |c: char| s.match_indices(c).rev().find(|&(q, _)| !s[..q].ends_with(char::is_whitespace) && !word(s[q + 1..].chars().next())).map(|(q, _)| q);
    let closers = [last_closer('*'), last_closer('_')];
    while let Some(c) = rest.chars().next() {
        let now = style(bold, italic.is_some(), strike);
        let next = rest[c.len_utf8()..].chars().next();
        if c == '`'
            && let Some(end) = rest[1..].find('`')
            && end > 0
        {
            flush(&mut runs, &mut cur, now);
            runs.push((rest[1..1 + end].to_owned(), base.fg(CODE)));
            rest = &rest[end + 2..];
            prev = Some('`');
            continue;
        }
        if rest.starts_with("**") && (bold || rest[2..].contains("**")) {
            flush(&mut runs, &mut cur, now);
            bold = !bold;
            rest = &rest[2..];
            continue;
        }
        if rest.starts_with("~~") && (strike || rest[2..].contains("~~")) {
            flush(&mut runs, &mut cur, now);
            strike = !strike;
            rest = &rest[2..];
            continue;
        }
        if c == '['
            && may_end_link
            && let Some(close) = link_label_end(rest)
            && close > 1
        {
            if let Some(end) = rest[close + 2..].find(')') {
                flush(&mut runs, &mut cur, now);
                runs.push((rest[1..close].to_owned(), now.add_modifier(Modifier::UNDERLINED)));
                rest = &rest[close + 2 + end + 1..];
                prev = Some(')');
                continue;
            }
            // No later label can have a destination end either.
            may_end_link = false;
        }
        if c == '*' || c == '_' {
            let closes = italic == Some(c) && prev.is_some_and(|p| !p.is_whitespace()) && !word(next);
            let at = s.len() - rest.len();
            let opens =
                italic.is_none() && !word(prev) && next.is_some_and(|n| !n.is_whitespace() && n != c) && closers[usize::from(c == '_')].is_some_and(|q| q > at);
            if opens || closes {
                flush(&mut runs, &mut cur, now);
                italic = if opens { Some(c) } else { None };
                rest = &rest[1..];
                prev = Some(c);
                continue;
            }
        }
        cur.push(c);
        rest = &rest[c.len_utf8()..];
        prev = Some(c);
    }
    flush(&mut runs, &mut cur, style(bold, italic.is_some(), strike));
    runs
}

/// The first `](` after `[`, unless another `[` makes its label invalid.
fn link_label_end(s: &str) -> Option<usize> {
    let mut at = 1;
    while let Some(skip) = s[at..].find(['[', ']']) {
        at += skip;
        match s.as_bytes()[at] {
            b'[' => return None,
            _ if s.as_bytes().get(at + 1) == Some(&b'(') => return Some(at),
            _ => at += 1,
        }
    }
    None
}

/// A table's row as its cells: `| a | b |` gives a and b.
fn cells(line: &str) -> Vec<String> {
    cell_texts(line).map(str::to_owned).collect()
}

fn cell_texts(line: &str) -> impl Iterator<Item = &str> {
    let t = line.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let t = t.strip_suffix('|').unwrap_or(t);
    t.split('|').map(str::trim)
}

/// Whether a line is a table's rule under its head: `|---|:--:|`.
fn table_rule(line: &str) -> bool {
    // a bare --- is a rule across the width, not a one-column table's
    line.contains('|') && cell_texts(line).all(|c| c.contains('-') && c.trim_matches(':').bytes().all(|b| b == b'-'))
}

/// A pipe table outside top-level fenced or indented code. Tern lays it out;
/// this just selects the message width without parsing or copying its cells.
pub(crate) fn has_pipe_table(text: &str) -> bool {
    if !text.contains('|') {
        return false;
    }
    let mut fence = None;
    let mut head = None;
    for line in text.lines() {
        let t = line.trim_start_matches(' ');
        let indent = line.len() - t.len();
        let mark = t.as_bytes().first().copied().filter(|b| matches!(b, b'`' | b'~'));
        let run = mark.map_or(0, |b| t.bytes().take_while(|&c| c == b).count());
        if let Some((open, len)) = fence {
            if indent <= 3 && mark == open && run >= len && t[run..].trim().is_empty() {
                fence = None;
            }
        } else if indent <= 3 && run >= 3 {
            fence = Some((mark, run));
        } else if indent <= 3 && !t.starts_with('\t') && !t.trim().is_empty() {
            if head.is_some_and(|n| table_rule(t) && cell_texts(t).count() == n) {
                return true;
            }
            let mut escaped = false;
            let mut columns = 1;
            let t = t.trim_end();
            for (i, b) in t.bytes().enumerate() {
                if b == b'|' && !escaped && i != 0 && i + 1 != t.len() {
                    columns += 1;
                }
                escaped = b == b'\\' && !escaped;
            }
            head = Some(columns);
            continue;
        }
        head = None;
    }
    false
}

/// A table as columns: each as wide as its widest cell while they fit,
/// the wide ones sharing what is left and wrapping in it; a rule under the
/// head, │ between the columns.
fn table(out: &mut Vec<MdLine>, rows: &[Vec<String>], width: usize, base: Style, row_start: &mut impl FnMut(usize, LineBreak, usize)) {
    let quiet = Style::default().fg(Color::DarkGray);
    let n = rows.iter().map(Vec::len).max().unwrap_or(0).max(1);
    let avail = width.saturating_sub(3 * (n - 1));
    if avail < 3 * n {
        // too narrow for columns: each row a line, its cells apart; no
        // rows × columns grid of runs, which one long row makes huge
        for row in rows {
            wrap_into(out, &inline(&row.join(" │ "), base), width, ("", ""), &mut *row_start);
        }
        return;
    }
    let runs: Vec<Vec<Vec<(String, Style)>>> = rows
        .iter()
        .enumerate()
        .map(|(r, row)| (0..n).map(|k| inline(row.get(k).map_or("", String::as_str), if r == 0 { base.add_modifier(Modifier::BOLD) } else { base })).collect())
        .collect();
    let natural: Vec<usize> = (0..n)
        .map(|k| runs.iter().map(|row| row[k].iter().flat_map(|(t, _)| t.chars()).map(|c| c.width().unwrap_or(0)).sum::<usize>()).max().unwrap_or(0).max(1))
        .collect();
    // the narrow columns whole, the rest sharing the room left
    let mut widths = natural.clone();
    let mut left: Vec<usize> = (0..n).collect();
    let mut room = avail;
    while !left.is_empty() {
        let fair = room / left.len();
        let (fit, wide): (Vec<usize>, Vec<usize>) = left.iter().partition(|&&k| natural[k] <= fair);
        if fit.is_empty() {
            for (j, &k) in wide.iter().enumerate() {
                widths[k] = fair + usize::from(j < room % wide.len());
            }
            break;
        }
        room -= fit.iter().map(|&k| natural[k]).sum::<usize>();
        left = wide;
    }
    for (r, row) in runs.iter().enumerate() {
        let wrapped: Vec<Vec<MdLine>> = row
            .iter()
            .zip(&widths)
            .map(|(cell, &w)| {
                let mut v = Vec::new();
                wrap_into(&mut v, cell, w, ("", ""), |_, _, _| {});
                v
            })
            .collect();
        let high = wrapped.iter().map(Vec::len).max().unwrap_or(1);
        for at in 0..high {
            let mut line: MdLine = Vec::new();
            for (k, cell) in wrapped.iter().enumerate() {
                if k > 0 {
                    line.push(Span::styled(" │ ", quiet));
                }
                let piece = cell.get(at).cloned().unwrap_or_default();
                let used: usize = piece.iter().map(Span::width).sum();
                line.extend(piece);
                if k + 1 < n && used < widths[k] {
                    line.push(Span::raw(" ".repeat(widths[k] - used)));
                }
            }
            // no spaces at its end, where the last cells ran out
            while let Some(last) = line.last_mut() {
                let kept = last.content.trim_end().len();
                if kept > 0 {
                    last.content.to_mut().truncate(kept);
                    break;
                }
                line.pop();
            }
            row_start(out.len(), LineBreak::Table, 0);
            out.push(line);
        }
        if r == 0 {
            let rule: Vec<String> = widths.iter().map(|&w| "─".repeat(w)).collect();
            out.push(vec![Span::styled(rule.join("─┼─"), quiet)]);
        }
    }
}

/// Wraps styled runs at spaces into lines of `width` columns, the first
/// starting with `first`, the rest with `hang`.
fn wrap_into(out: &mut Vec<MdLine>, runs: &[(String, Style)], width: usize, (first, hang): (&str, &str), mut row_start: impl FnMut(usize, LineBreak, usize)) {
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
    row_start(out.len(), LineBreak::Hard, w);
    for (word, spaces) in words(runs) {
        let spaced = spaces != 0;
        // A style change can be inside a grapheme. Join those pieces before
        // finding the boundary, and use the style where the grapheme starts.
        let unicode = word.iter().any(|(t, _)| !t.is_ascii()).then(|| match word.as_slice() {
            [(t, _)] => Cow::Borrowed(t.as_str()),
            _ => Cow::Owned(word.iter().map(|(t, _)| t.as_str()).collect::<String>()),
        });
        let ww = unicode.as_ref().map_or_else(|| word.iter().flat_map(|(t, _)| t.chars()).map(|c| c.width().unwrap_or(0)).sum(), |t| t.width());
        if !empty && w + usize::from(spaced) + ww > width {
            out.push(std::mem::take(&mut line));
            new_line(&mut line, &mut w, hang);
            row_start(out.len(), LineBreak::Soft(spaces), w);
            empty = true;
        }
        if spaced && !empty {
            push(&mut line, " ", word[0].1);
            w += 1;
        }
        let mut put = |text: &str, st, cw| {
            // A word wider than the line is cut between graphemes.
            if !empty && w + cw > width {
                out.push(std::mem::take(&mut line));
                new_line(&mut line, &mut w, hang);
                row_start(out.len(), LineBreak::Soft(0), w);
            }
            push(&mut line, text, st);
            w += cw;
            empty = false;
        };
        if let Some(text) = unicode {
            let mut end = word[0].0.len();
            let mut run = 0;
            for (i, grapheme) in text.grapheme_indices(true) {
                while i >= end {
                    run += 1;
                    end += word[run].0.len();
                }
                put(grapheme, word[run].1, grapheme.width());
            }
        } else {
            for (t, st) in word {
                for c in t.chars() {
                    let mut buf = [0; 4];
                    put(c.encode_utf8(&mut buf), st, c.width().unwrap_or(0));
                }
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

/// Splits runs into words and counts the spaces before each word.
fn words(runs: &[(String, Style)]) -> Vec<(Vec<(String, Style)>, usize)> {
    let mut out = Vec::new();
    let mut word: Vec<(String, Style)> = Vec::new();
    let mut spaces = 0;
    for (t, st) in runs {
        for (k, part) in t.split(' ').enumerate() {
            if k > 0 {
                if !word.is_empty() {
                    out.push((std::mem::take(&mut word), spaces));
                    spaces = 0;
                }
                spaces += 1;
            }
            if !part.is_empty() {
                word.push((part.to_owned(), *st));
            }
        }
    }
    if !word.is_empty() {
        out.push((word, spaces));
    }
    out
}

/// Cuts a line into pieces of at most `width` columns.
fn split_width(s: &str, width: usize) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut w = 0;
    for grapheme in s.graphemes(true) {
        let cw = grapheme.width();
        if w != 0 && w + cw > width.max(1) {
            out.push(String::new());
            w = 0;
        }
        out.last_mut().expect("one").push_str(grapheme);
        w += cw;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_virtual_prefixes_and_original_spaces_at_wraps() {
        let mut starts = Vec::new();
        let source = "- örnek  adres/x\n```\n  ab👩‍💻d漢e\n```";
        let rows = render_mapped(source, 9, Style::default(), |at, join, skip| starts.push((at, join, skip)));
        assert_eq!(rows.iter().map(plain).collect::<Vec<_>>(), ["• örnek", "  adres/x", "│   ab👩‍💻d", "│ 漢e"]);
        assert_eq!(starts, [(0, LineBreak::Hard, 2), (1, LineBreak::Soft(2), 2), (2, LineBreak::Hard, 2), (3, LineBreak::Soft(0), 2)]);
    }

    #[test]
    fn wrapping_does_not_split_a_grapheme() {
        let text = |runs: &[(String, Style)]| {
            let mut out = Vec::new();
            wrap_into(&mut out, runs, 2, ("", ""), |_, _, _| {});
            out.into_iter().map(|line| line.into_iter().map(|s| s.content.into_owned()).collect::<String>()).collect::<Vec<_>>()
        };
        let plain = Style::default();
        assert_eq!(text(&[("a👩‍💻b".into(), plain)]), ["a", "👩‍💻", "b"]);
        assert_eq!(text(&[("a🇹🇷b".into(), plain)]), ["a", "🇹🇷", "b"]);
        assert_eq!(text(&[("👩".into(), plain.add_modifier(Modifier::BOLD)), ("‍💻a".into(), plain)]), ["👩‍💻", "a"]);
        assert_eq!(text(&[("abe\u{301}d".into(), plain)]), ["ab", "e\u{301}d"]);
        assert_eq!(text(&[("abc def".into(), plain)]), ["ab", "c", "de", "f"]);
        assert_eq!(split_width("a👩‍💻b", 1), ["a", "👩‍💻", "b"]);
    }

    #[test]
    fn broken_links_do_not_hide_later_link_labels() {
        let r = inline("[[plain] [café](url) [](empty) [tail](open", Style::default());
        assert_eq!(r.iter().map(|(run, _)| run.as_str()).collect::<String>(), "[[plain] café [](empty) [tail](open");
        assert_eq!(r.iter().filter(|(_, style)| style.add_modifier.contains(Modifier::UNDERLINED)).map(|(run, _)| run.as_str()).collect::<Vec<_>>(), ["café"]);
    }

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
        // a block in a language collab knows is in its colours; the rest in code's
        let r = render("```rust,ignore\nlet x = 1;\n```\n```\nlet x\n```", 80, Style::default());
        assert!(r[0].iter().any(|s| s.content == "let" && s.style.fg != Some(CODE)), "{:?}", r[0]);
        assert_eq!(r[1][1].style.fg, Some(CODE));
        assert_eq!(lines("> quoted", 80), ["│ quoted"]);
        // a lone star or backtick stays as written
        assert_eq!(lines("a * b ` c", 80), ["a * b ` c"]);
    }

    #[test]
    fn italic_struck_links_and_rules() {
        let r = render("an *aside*, _too_, ~~gone~~ and [the PR](https://x/1)", 80, Style::default());
        assert_eq!(plain(&r[0]), "an aside, too, gone and the PR");
        let has = |word: &str, m: Modifier| r[0].iter().any(|s| s.content.contains(word) && s.style.add_modifier.contains(m));
        assert!(has("aside", Modifier::ITALIC) && has("too", Modifier::ITALIC) && has("gone", Modifier::CROSSED_OUT) && has("the PR", Modifier::UNDERLINED));
        // marks inside words and before spaces stay as written
        assert_eq!(lines("snake_case_name, 2*3*4 and a * b", 80), ["snake_case_name, 2*3*4 and a * b"]);
        assert_eq!(lines("above\n---\nbelow", 10), ["above", "──────────", "below"]);
    }

    #[test]
    fn a_table_is_columns_under_a_rule() {
        let t = "| Task | Who | What |\n|---|:-:|---|\n| 575 | alice | a click selects |\n| 5 | bob | ok |";
        assert_eq!(lines(t, 80), ["Task │ Who   │ What", "─────┼───────┼────────────────", "575  │ alice │ a click selects", "5    │ bob   │ ok"]);
        // narrower: the wide column wraps in the room the narrow ones leave
        assert_eq!(lines(t, 24), ["Task │ Who   │ What", "─────┼───────┼──────────", "575  │ alice │ a click", "     │       │ selects", "5    │ bob   │ ok"]);
        // its head bold; a pipe in a line with no rule under it is no table
        assert!(render(t, 80, Style::default())[0][0].style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(lines("a | b", 80), ["a | b"]);
        // a bare --- under a line with a pipe is a rule, not a table
        assert_eq!(lines("a | b\n---", 8), ["a | b", "────────"]);
    }

    #[test]
    fn wraps_with_a_hanging_indent() {
        assert_eq!(lines("- one two three four", 11), ["• one two", "  three", "  four"]);
        assert_eq!(lines("**bold words** wrap here", 10), ["bold words", "wrap here"]);
        assert_eq!(lines("abcdefghijkl", 8), ["abcdefgh", "ijkl"]);
    }

    #[test]
    fn a_table_too_wide_for_columns_allocates_no_cell_grid() {
        use std::sync::atomic::Ordering::Relaxed;
        let mut t = String::from("| a | b |\n|---|---|\n");
        t.push_str(&"| x ".repeat(2000));
        t.push_str("|\n");
        t.push_str(&"| y | z |\n".repeat(2000));
        let bytes = crate::ALLOC_BYTES.load(Relaxed);
        let out = render(&t, 100, Style::default());
        // 2001 rows by 2000 columns of cell runs took 100 MB
        assert!(crate::ALLOC_BYTES.load(Relaxed) - bytes < 10_000_000);
        let out: Vec<String> = out.iter().map(plain).collect();
        assert_eq!(out[0], "a │ b");
        assert_eq!(out.last().unwrap(), "y │ z");
        assert_eq!(out.iter().filter(|l| l.as_str() == "y │ z").count(), 2000);
    }

    #[test]
    fn emphasis_opens_only_before_a_valid_closer() {
        // the italic runs in /slashes/
        let shown = |s: &str| {
            inline(s, Style::default())
                .into_iter()
                .map(|(run, st)| if st.add_modifier.contains(Modifier::ITALIC) { format!("/{run}/") } else { run })
                .collect::<String>()
        };
        let cases = ["*a* b", "*a *b c*", "snake_case_name", "2*3*4", "*a b *", "_x_ y", "**b** *i*", "*a `b*`", "*a* *b ", "çé *ğü* ş", "*ğ *ü"];
        let got: Vec<String> = cases.iter().map(|s| shown(s)).collect();
        // the closer in a code span still opens: as before the scan was hoisted
        assert_eq!(got, ["/a/ b", "/a *b c/", "snake_case_name", "2*3*4", "*a b *", "/x/ y", "b /i/", "/a /b*", "/a/ *b ", "çé /ğü/ ş", "*ğ *ü"]);
    }

    /// Renders `text` COLLAB_BENCH_LOOPS times and prints the allocations,
    /// bytes and nanoseconds for `tests/bench-compare.sh`.
    fn render_cost(text: &str, width: usize) {
        use std::sync::atomic::Ordering::Relaxed;
        let n: u64 = std::env::var("COLLAB_BENCH_LOOPS").expect("set loop count").parse().unwrap();
        let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
        let start = std::time::Instant::now();
        for _ in 0..n {
            std::hint::black_box(render(text, width, Style::default()));
        }
        let took = start.elapsed().as_nanos();
        let (allocs, bytes) = (crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
        println!("COLLAB_BENCH {allocs} {bytes} {took}");
    }

    /// A table whose one row has 2000 cells, then 2000 rows, 100 columns wide.
    #[test]
    #[ignore = "measure on a quiet core"]
    fn wide_table_cost() {
        let mut t = String::from("| a | b |\n|---|---|\n");
        t.push_str(&"| x ".repeat(2000));
        t.push_str("|\n");
        t.push_str(&"| y | z |\n".repeat(2000));
        render_cost(&t, 100);
    }

    /// One line of 2000 `*` openers with no closer.
    #[test]
    #[ignore = "measure on a quiet core"]
    fn unmatched_emphasis_cost() {
        render_cost(&"*a ".repeat(2000), 100);
    }
}
