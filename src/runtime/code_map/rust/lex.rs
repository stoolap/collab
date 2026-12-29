#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Class {
    Word,
    Literal,
    Doc,
    Other,
}

pub(super) struct Token {
    pub class: Class,
    pub start: usize,
    pub end: usize,
    pub line: usize,
    pub mate: Option<usize>,
}

impl Token {
    pub fn text<'a>(&self, source: &'a str) -> &'a str {
        &source[self.start..self.end]
    }
}

struct Lexer<'a> {
    source: &'a str,
    at: usize,
    line: usize,
    check_at: usize,
    stopped: &'a dyn Fn() -> bool,
}

impl Lexer<'_> {
    fn byte(&self) -> Option<u8> {
        self.source.as_bytes().get(self.at).copied()
    }

    fn starts(&self, bytes: &[u8]) -> bool {
        self.source.as_bytes()[self.at..].starts_with(bytes)
    }

    fn advance(&mut self) -> Option<()> {
        if self.at >= self.check_at {
            self.check_at = self.at + 4096;
            if (self.stopped)() {
                return None;
            }
        }
        self.line += usize::from(self.byte()? == b'\n');
        self.at += 1;
        Some(())
    }

    fn line_comment(&mut self) -> Option<()> {
        while self.byte().is_some_and(|b| b != b'\n') {
            self.advance()?;
        }
        Some(())
    }

    fn block_comment(&mut self) -> Option<()> {
        let mut depth = 1;
        self.at += 2;
        while self.byte().is_some() {
            if self.starts(b"*/") {
                self.advance()?;
                self.advance()?;
                depth -= 1;
                if depth == 0 {
                    break;
                }
            } else if self.starts(b"/*") {
                self.advance()?;
                self.advance()?;
                depth += 1;
            } else {
                self.advance()?;
            }
        }
        Some(())
    }

    fn quoted(&mut self) -> Option<()> {
        self.at += 1;
        while let Some(b) = self.byte() {
            self.advance()?;
            if b == b'"' {
                break;
            }
            if b == b'\\' && self.byte().is_some() {
                self.advance()?;
            }
        }
        Some(())
    }

    fn raw(&mut self, quote: usize, hashes: usize) -> Option<()> {
        self.at = quote + 1;
        while let Some(b) = self.byte() {
            self.advance()?;
            if b == b'"' && self.source.as_bytes().get(self.at..self.at + hashes).is_some_and(|s| s.iter().all(|c| *c == b'#')) {
                self.at += hashes;
                break;
            }
        }
        Some(())
    }

    fn word(&mut self) -> Option<()> {
        while let Some(c) = self.source[self.at..].chars().next().filter(|c| name_part(*c)) {
            self.advance()?;
            self.at += c.len_utf8() - 1;
        }
        Some(())
    }
}

fn name_start(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}

fn name_part(c: char) -> bool {
    name_start(c) || c.is_alphanumeric()
}

fn char_end(source: &str, start: usize) -> Option<usize> {
    let rest = source.get(start + 1..)?;
    let n = if let Some(escaped) = rest.strip_prefix('\\') {
        match escaped.as_bytes().first()? {
            b'u' => escaped.bytes().take(12).position(|b| b == b'}')? + 2,
            b'x' => 4,
            b'\n' | b'\r' => return None,
            _ => escaped.chars().next()?.len_utf8() + 1,
        }
    } else {
        let c = rest.chars().next()?;
        if matches!(c, '\'' | '\n' | '\r') {
            return None;
        }
        c.len_utf8()
    };
    (rest.as_bytes().get(n) == Some(&b'\'')).then_some(start + n + 2)
}

pub(super) fn scan(source: &str, stopped: &dyn Fn() -> bool) -> Option<Vec<Token>> {
    let mut lex = Lexer { source, at: 0, line: 1, check_at: 0, stopped };
    let mut tokens: Vec<Token> = Vec::new();
    let mut stack: Vec<(u8, usize)> = Vec::new();
    while let Some(b) = lex.byte() {
        if lex.at >= lex.check_at {
            lex.check_at = lex.at + 4096;
            if stopped() {
                return None;
            }
        }
        let start = lex.at;
        let line = lex.line;
        let next = source.as_bytes().get(start + 1).copied();
        let raw = if b == b'r' {
            1
        } else if matches!(b, b'b' | b'c') && next == Some(b'r') {
            2
        } else {
            0
        };
        let raw_hashes = (raw > 0).then(|| source.as_bytes()[start + raw..].iter().take(256).take_while(|c| **c == b'#').count());
        let mut mate = None;
        let class = if b.is_ascii_whitespace() {
            lex.advance()?;
            continue;
        } else if lex.starts(b"//") || start == 0 && lex.starts(b"#!") && !lex.starts(b"#![") {
            let doc = lex.starts(b"///") && !lex.starts(b"////");
            lex.line_comment()?;
            if !doc {
                continue;
            }
            Class::Doc
        } else if lex.starts(b"/*") {
            let doc = lex.starts(b"/**") && !lex.starts(b"/***") && !lex.starts(b"/**/");
            lex.block_comment()?;
            if !doc {
                continue;
            }
            Class::Doc
        } else if let Some(n) = raw_hashes.filter(|n| source.as_bytes().get(start + raw + n) == Some(&b'"')) {
            lex.raw(start + raw + n, n)?;
            Class::Literal
        } else if b == b'"' || matches!(b, b'b' | b'c') && next == Some(b'"') {
            lex.at += usize::from(b != b'"');
            lex.quoted()?;
            Class::Literal
        } else if matches!(b, b'\'' | b'b')
            && (b == b'\'' || next == Some(b'\''))
            && let Some(end) = char_end(source, start + usize::from(b != b'\''))
        {
            lex.at = end;
            Class::Literal
        } else if lex.starts(b"r#") && source[start + 2..].chars().next().is_some_and(name_start) {
            lex.at += 2;
            lex.word()?;
            Class::Word
        } else if source[start..].chars().next().is_some_and(name_start) {
            lex.word()?;
            Class::Word
        } else if b == b'\'' {
            lex.advance()?;
            lex.word()?;
            Class::Other
        } else {
            match b {
                b'{' | b'(' | b'[' => stack.push((b, tokens.len())),
                b'}' | b')' | b']' => {
                    let open = match b {
                        b'}' => b'{',
                        b')' => b'(',
                        _ => b'[',
                    };
                    if stack.last().is_some_and(|(c, _)| *c == open)
                        && let Some((_, index)) = stack.pop()
                    {
                        tokens[index].mate = Some(tokens.len());
                        mate = Some(index);
                    }
                }
                _ => {}
            }
            lex.at += if lex.starts(b"::") || lex.starts(b"->") || lex.starts(b"=>") { 2 } else { source[start..].chars().next()?.len_utf8() };
            Class::Other
        };
        tokens.push(Token { class, start, end: lex.at, line, mate });
    }
    (!stopped()).then_some(tokens)
}
