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

//! How text shows: markdown and code syntax as styled lines.

pub(crate) mod citations;
pub mod md;
pub(crate) mod secrets;
pub mod syntax;

/// How a rendered row continues the preceding row, before its display prefix.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum LineBreak {
    #[default]
    Hard,
    Soft(usize),
    Table,
}

/// Appends `s` to `out` in base64 (standard alphabet, padded).
pub(crate) fn base64(s: impl AsRef<[u8]>, out: &mut String) {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    for c in s.as_ref().chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for k in 0..4 {
            if k <= c.len() {
                out.push(A[(n >> (18 - 6 * k) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
}

/// Decodes base64 with either alphabet. Stops at the first padding character.
pub(crate) fn decode_base64(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for b in s.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        acc = (acc << 6 | v as u32) & 0xffff;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

/// The first `limit` characters of another program's `text` as plain lines: no
/// control or direction character, so it cannot draw over the lines around it.
pub fn plain(text: &str, limit: usize) -> String {
    text.chars().filter(|&c| c == '\n' || !hidden(c)).take(limit).collect::<String>().trim().to_owned()
}

/// `s` cut to `n` cells, with "…" when cut: a wide character counts its
/// two.
pub fn cut(s: &str, n: usize) -> String {
    use unicode_width::UnicodeWidthChar;
    let mut w = 0;
    match s.char_indices().find(|&(_, c)| {
        w += c.width().unwrap_or(0);
        w > n
    }) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_owned(),
    }
}

/// The most characters of a `/rename` name that a title or a list row shows.
pub(crate) const NAME_CHARS: usize = 40;

/// The person's `/rename` name as a title shows it: one line, with no hidden
/// character. None when nothing of it shows.
pub(crate) fn given_name(name: &str) -> Option<String> {
    clean_name(name, NAME_CHARS)
}

/// What a title or a list calls the project in `root`: the person's `/rename`
/// name, else the folder's. None for a folder with no name, as `/`.
pub fn window_name(name: Option<&str>, root: &std::path::Path) -> Option<String> {
    name.and_then(given_name).or_else(|| clean_name(&root.file_name()?.to_string_lossy(), usize::MAX))
}

fn clean_name(name: &str, limit: usize) -> Option<String> {
    let name: String = name.chars().filter(|&c| !hidden(c)).collect();
    let name: String = name.trim().chars().take(limit).collect();
    Some(name.trim_end().to_owned()).filter(|name| !name.is_empty())
}

#[cfg(test)]
#[test]
fn a_window_name_is_the_given_name_on_one_clean_line_else_the_folder() {
    let root = std::path::Path::new("/work/kite\u{202e}");
    for (name, shown) in [
        (None, "kite"),
        (Some("Paper Kite"), "Paper Kite"),
        (Some("  a\"</script>\n\u{202e}b\t "), "a\"</script>b"),
        (Some(" \u{200b}\u{202e}\n"), "kite"),
        (Some(""), "kite"),
    ] {
        assert_eq!(window_name(name, root).as_deref(), Some(shown), "{name:?}");
    }
    assert_eq!(window_name(Some(&"é".repeat(300)), root), Some("é".repeat(NAME_CHARS)));
    let folder = "f".repeat(60);
    assert_eq!(window_name(None, &std::path::Path::new("/work").join(&folder)), Some(folder), "a long folder name stays whole");
    assert_eq!(window_name(None, std::path::Path::new("/")), None);
}

/// A control character, or one that shows nothing or turns the text around it.
pub(crate) fn hidden(c: char) -> bool {
    c.is_control() || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

/// A command's output as plain lines: no terminal sequence (a color, a
/// title, a cursor move) and no hidden character but a tab.
pub(crate) fn output(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                Some('[') => while chars.next().is_some_and(|c| !matches!(c, '@'..='~')) {},
                // a string: to its BEL, or to ESC and the backslash; one
                // that does not end hides no line after its own
                Some(']' | 'P' | 'X' | '^' | '_') => {
                    while let Some(c) = chars.next_if(|&c| c != '\n') {
                        if c == '\u{7}' || c == '\u{1b}' && chars.next_if_eq(&'\\').is_some() {
                            break;
                        }
                    }
                }
                // a character set's name follows
                Some('(' | ')' | '*' | '+' | '#' | '%' | ' ') => _ = chars.next(),
                _ => {}
            },
            // a line drawn again from its start is one more line
            '\r' if chars.peek() != Some(&'\n') => out.push('\n'),
            '\n' | '\t' => out.push(c),
            c if hidden(c) => {}
            c => out.push(c),
        }
    }
    out
}

#[test]
fn output_drops_terminal_sequences_and_hidden_characters() {
    let shown = [
        ("\u{1b}[1;31mred\u{1b}[0m\tend", "red\tend"),
        ("\u{1b}]0;title\u{7}a\u{1b}]8;;http://x\u{1b}\\b", "ab"),
        ("\u{1b}(Bplain\u{1b}7", "plain"),
        ("one\r\ntwo\r50%\r100%", "one\ntwo\n50%\n100%"),
        ("a\u{202e}b\u{200b}c\u{8}\u{0}", "abc"),
        ("\u{1b}]open\nnext", "\nnext"),
        ("cut\u{1b}", "cut"),
    ];
    for (text, plain) in shown {
        assert_eq!(output(text), plain);
    }
}

/// Unix seconds `at` as local "YYYY-MM-DD HH:MM".
pub fn local_time(at: i64) -> String {
    chrono::DateTime::from_timestamp(at, 0).map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}
