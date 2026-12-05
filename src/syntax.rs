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

//! Syntax colours for a line of code, as the terminal screen shows an
//! edit's lines and a fenced block: keywords, strings, comments, numbers
//! and type names. A line at a time, with no state between lines: a string
//! or a comment that spans lines colours only where it starts.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;

// light ones: they read on an edit's green and red grounds too
const KEYWORD: Color = Color::LightMagenta;
const STRING: Color = Color::LightGreen;
const NUMBER: Color = Color::LightYellow;
const TYPE: Color = Color::LightBlue;
const COMMENT: Color = Color::Gray;

/// The languages coloured; the rest show plain.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Lang {
    Rust,
    Js,
    Py,
    Go,
    Sh,
    Toml,
    Json,
    C,
}

/// The language a fence's word or a file's name (`src/lib.rs:12`) names.
pub fn lang(name: &str) -> Option<Lang> {
    let name = name.split(':').next().unwrap_or(name);
    let ext = name.rsplit('.').next().unwrap_or(name).to_ascii_lowercase();
    Some(match ext.as_str() {
        "rs" | "rust" => Lang::Rust,
        "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "javascript" | "typescript" => Lang::Js,
        "py" | "python" => Lang::Py,
        "go" | "golang" => Lang::Go,
        "sh" | "bash" | "zsh" | "shell" => Lang::Sh,
        "toml" | "yaml" | "yml" | "ini" => Lang::Toml,
        "json" => Lang::Json,
        "c" | "h" | "cc" | "cpp" | "hpp" | "cxx" | "java" | "cs" | "swift" | "kt" => Lang::C,
        _ => return None,
    })
}

fn keywords(lang: Lang) -> &'static [&'static str] {
    match lang {
        Lang::Rust => &[
            "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let",
            "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type", "unsafe",
            "use", "where", "while",
        ],
        Lang::Js => &[
            "async",
            "await",
            "break",
            "case",
            "catch",
            "class",
            "const",
            "continue",
            "default",
            "delete",
            "do",
            "else",
            "enum",
            "export",
            "extends",
            "false",
            "finally",
            "for",
            "from",
            "function",
            "if",
            "implements",
            "import",
            "in",
            "instanceof",
            "interface",
            "let",
            "new",
            "null",
            "of",
            "return",
            "static",
            "super",
            "switch",
            "this",
            "throw",
            "true",
            "try",
            "type",
            "typeof",
            "undefined",
            "var",
            "void",
            "while",
            "yield",
        ],
        Lang::Py => &[
            "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif", "else", "except", "False", "finally", "for", "from",
            "global", "if", "import", "in", "is", "lambda", "None", "nonlocal", "not", "or", "pass", "raise", "return", "self", "True", "try", "while", "with",
            "yield",
        ],
        Lang::Go => &[
            "break",
            "case",
            "chan",
            "const",
            "continue",
            "default",
            "defer",
            "else",
            "fallthrough",
            "false",
            "for",
            "func",
            "go",
            "goto",
            "if",
            "import",
            "interface",
            "map",
            "nil",
            "package",
            "range",
            "return",
            "select",
            "struct",
            "switch",
            "true",
            "type",
            "var",
        ],
        Lang::Sh => &[
            "case", "do", "done", "elif", "else", "esac", "exit", "export", "fi", "for", "function", "if", "in", "local", "return", "set", "then", "unset",
            "until", "while",
        ],
        Lang::Toml | Lang::Json => &["true", "false", "null"],
        Lang::C => &[
            "auto",
            "bool",
            "break",
            "case",
            "char",
            "class",
            "const",
            "continue",
            "default",
            "delete",
            "do",
            "double",
            "else",
            "enum",
            "extern",
            "false",
            "float",
            "for",
            "goto",
            "if",
            "int",
            "long",
            "namespace",
            "new",
            "nullptr",
            "private",
            "protected",
            "public",
            "return",
            "short",
            "signed",
            "sizeof",
            "static",
            "struct",
            "switch",
            "template",
            "this",
            "true",
            "typedef",
            "union",
            "unsigned",
            "void",
            "volatile",
            "while",
        ],
    }
}

fn ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// `line` in `base` style, its tokens in their colours over it.
pub fn highlight(lang: Lang, line: &str, base: Style) -> Vec<Span<'static>> {
    let comment = match lang {
        Lang::Rust | Lang::Js | Lang::Go | Lang::C => Some("//"),
        Lang::Py | Lang::Sh | Lang::Toml => Some("#"),
        Lang::Json => None,
    };
    let block = matches!(lang, Lang::Rust | Lang::Js | Lang::Go | Lang::C);
    let words = keywords(lang);
    let b = line.as_bytes();
    let mut out = Vec::new();
    // the plain text since the last token
    let mut plain = 0;
    let mut i = 0;
    while i < b.len() {
        let rest = &line[i..];
        // where the token at i ends and its style, if one starts there
        let token: Option<(usize, Style)> = if comment.is_some_and(|c| rest.starts_with(c) && (lang != Lang::Sh || i == 0 || b[i - 1] == b' ')) {
            Some((b.len(), base.fg(COMMENT).add_modifier(Modifier::ITALIC)))
        } else if block && rest.starts_with("/*") {
            Some((rest[2..].find("*/").map_or(b.len(), |e| i + e + 4), base.fg(COMMENT).add_modifier(Modifier::ITALIC)))
        } else if b[i] == b'"' || (b[i] == b'\'' && lang != Lang::Rust) || (b[i] == b'`' && matches!(lang, Lang::Js | Lang::Go)) {
            let mut j = i + 1;
            while j < b.len() && b[j] != b[i] {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            Some(((j + 1).min(b.len()), base.fg(STRING)))
        } else if b[i] == b'\'' {
            // Rust: a char ('a', '\n'), not a lifetime ('a)
            let close = if b.get(i + 1) == Some(&b'\\') {
                rest[2..].find('\'').map(|e| i + e + 3)
            } else {
                rest.char_indices().nth(2).filter(|c| c.1 == '\'').map(|c| i + c.0 + 1)
            };
            close.map(|end| (end, base.fg(STRING)))
        } else if b[i].is_ascii_digit() && (i == 0 || !ident(b[i - 1])) {
            let mut j = i;
            while j < b.len() && (ident(b[j]) || (b[j] == b'.' && b.get(j + 1).is_some_and(u8::is_ascii_digit))) {
                j += 1;
            }
            Some((j, base.fg(NUMBER)))
        } else if (b[i].is_ascii_alphabetic() || b[i] == b'_') && (i == 0 || !ident(b[i - 1])) {
            let mut j = i;
            while j < b.len() && ident(b[j]) {
                j += 1;
            }
            let word = &line[i..j];
            if words.contains(&word) {
                Some((j, base.fg(KEYWORD)))
            } else if matches!(lang, Lang::Rust | Lang::Js | Lang::Go | Lang::C)
                && word.starts_with(|c: char| c.is_ascii_uppercase())
                && word.contains(|c: char| c.is_ascii_lowercase())
            {
                Some((j, base.fg(TYPE)))
            } else {
                // a plain word: past it whole, so no token starts inside it
                i = j;
                continue;
            }
        } else {
            None
        };
        match token {
            Some((end, style)) => {
                if plain < i {
                    out.push(Span::styled(line[plain..i].to_owned(), base));
                }
                out.push(Span::styled(line[i..end].to_owned(), style));
                (plain, i) = (end, end);
            }
            None => i += rest.chars().next().map_or(1, char::len_utf8),
        }
    }
    if plain < b.len() || out.is_empty() {
        out.push(Span::styled(line[plain..].to_owned(), base));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn styled(spans: &[Span], text: &str) -> Option<Color> {
        spans.iter().find(|s| s.content == text).and_then(|s| s.style.fg)
    }

    #[test]
    fn a_line_gets_its_tokens_coloured() {
        let s = highlight(Lang::Rust, r#"    let n: Option<u8> = f("a \" b", 'x', 42); // why"#, Style::default());
        assert_eq!(s.iter().map(|s| s.content.as_ref()).collect::<String>(), r#"    let n: Option<u8> = f("a \" b", 'x', 42); // why"#);
        assert_eq!(styled(&s, "let"), Some(KEYWORD));
        assert_eq!(styled(&s, "Option"), Some(TYPE));
        assert_eq!(styled(&s, r#""a \" b""#), Some(STRING));
        assert_eq!(styled(&s, "'x'"), Some(STRING));
        assert_eq!(styled(&s, "42"), Some(NUMBER));
        assert_eq!(styled(&s, "// why"), Some(COMMENT));
        // a lifetime is no char; a word holding a keyword is none
        let s = highlight(Lang::Rust, "fn f<'a>(x: &'a str) -> letter", Style::default());
        assert_eq!(styled(&s, "fn"), Some(KEYWORD));
        assert!(s.iter().all(|s| s.style.fg != Some(STRING)), "{s:?}");
        assert!(s.iter().all(|s| !s.content.contains("let") || s.style.fg.is_none()), "{s:?}");
        // a shell's # starts a comment only after a space
        let s = highlight(Lang::Sh, "echo a#b # c", Style::default());
        assert_eq!(styled(&s, "# c"), Some(COMMENT));
        // multibyte text passes through whole
        let s = highlight(Lang::Py, "x = 'ğü' # ş", Style::default());
        assert_eq!(styled(&s, "'ğü'"), Some(STRING));
        assert_eq!(styled(&s, "# ş"), Some(COMMENT));
    }

    #[test]
    fn a_name_says_its_language() {
        assert_eq!(lang("src/lib.rs:12"), Some(Lang::Rust));
        assert_eq!(lang("rust"), Some(Lang::Rust));
        assert_eq!(lang("web/app.tsx"), Some(Lang::Js));
        assert_eq!(lang("README.md"), None);
        assert_eq!(lang(""), None);
    }
}
