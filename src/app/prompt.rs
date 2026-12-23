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

//! The line the user writes on: a small text editor with a cursor, several
//! lines, and wrapping to the screen's width.

use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};
use unicode_width::UnicodeWidthStr;

use super::key::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Clone, Default)]
pub struct Prompt {
    text: String,
    /// The cursor, a byte offset into `text` at a grapheme boundary.
    cur: usize,
    /// All the text is selected (tern's Cmd+A).
    all: bool,
}

impl Prompt {
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// The cursor, a byte offset into `text`.
    pub fn cursor(&self) -> usize {
        self.cur
    }

    /// Selects all the text; the cursor goes to its end.
    pub fn select_all(&mut self) {
        self.cur = self.text.len();
        self.all = !self.text.is_empty();
    }

    /// Whether all the text is selected.
    pub fn all(&self) -> bool {
        self.all
    }

    /// Drops the selection, telling whether there was one.
    pub fn take_all(&mut self) -> bool {
        std::mem::take(&mut self.all)
    }

    pub(super) fn clear_selected(&mut self) {
        if self.take_all() {
            self.clear();
        }
    }

    /// Drops the selection. Returns true if deleting the selection handled the key.
    pub(super) fn consume_key_selection(&mut self, key: KeyEvent) -> bool {
        let typed = matches!(key.code, KeyCode::Char(_)) && !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        self.cut_selection(key, typed)
    }

    /// Drops the selection, clearing the text when the key types (`typed`)
    /// or deletes. True when it was a delete, which the cut handled.
    fn cut_selection(&mut self, key: KeyEvent, typed: bool) -> bool {
        let deleted = matches!(key.code, KeyCode::Backspace | KeyCode::Delete);
        let cut = self.take_all() && (typed || deleted);
        if cut {
            self.clear();
        }
        cut && deleted
    }

    /// A text field's editing keys: a typed character (with Windows'
    /// AltGr too), Backspace, Delete, the arrows along the line, Home, End
    /// and Ctrl+A. False for any other key, which the field's owner handles.
    pub(super) fn edit_key(&mut self, key: KeyEvent) -> bool {
        if self.cut_selection(key, matches!(key.code, KeyCode::Char(_)) && typed(key.modifiers)) {
            return true;
        }
        match key.code {
            KeyCode::Char('a') if key.modifiers == KeyModifiers::CONTROL => self.select_all(),
            KeyCode::Char(c) if typed(key.modifiers) => self.insert_str(c.encode_utf8(&mut [0; 4])),
            KeyCode::Backspace => self.backspace(),
            KeyCode::Delete => self.delete(),
            KeyCode::Left => self.left(),
            KeyCode::Right => self.right(),
            KeyCode::Home => self.home(),
            KeyCode::End => self.end(),
            _ => return false,
        }
        true
    }

    /// Replaces the text; the cursor goes to its end.
    pub fn set(&mut self, text: String) {
        self.all = false;
        self.cur = text.len();
        self.text = text;
    }

    /// Undo's edit: `range` and `cursor` are byte offsets of a text the
    /// prompt had.
    pub(super) fn put_back(&mut self, range: std::ops::Range<usize>, s: &str, cursor: usize) {
        self.all = false;
        self.text.replace_range(range, s);
        self.cur = cursor;
    }

    /// Replaces UTF-16 `[from, to)` with `s` and puts the cursor at UTF-16
    /// `cursor`, as tern's native editing reports a click or a selection
    /// typed over; offsets past the text are clamped.
    pub fn edit(&mut self, from: usize, to: usize, s: &str, cursor: usize) {
        self.all = false;
        let (from, to) = (self.byte(from), self.byte(to));
        if s.is_empty() && from < to {
            // A native delete can describe only part of a grapheme. Preserve
            // replacement offsets for input methods that are composing text.
            let mut start = self.grapheme_cursor(from);
            let mut end = self.grapheme_cursor(to);
            let first = if start.is_boundary(&self.text, 0) == Ok(false) { start.prev_boundary(&self.text, 0).ok().flatten().unwrap_or(0) } else { from };
            let last =
                if end.is_boundary(&self.text, 0) == Ok(false) { end.next_boundary(&self.text, 0).ok().flatten().unwrap_or(self.text.len()) } else { to };
            if (first, last) != (from, to) {
                self.text.replace_range(first..last, "");
                self.cur = first;
                return self.finish_grapheme();
            }
        }
        self.text.replace_range(from..to.max(from), s);
        self.cur = self.byte(cursor);
        self.finish_grapheme();
    }

    /// The byte offset of UTF-16 offset `u`, at a char boundary.
    fn byte(&self, u: usize) -> usize {
        let mut n = 0;
        for (i, c) in self.text.char_indices() {
            if n >= u {
                return i;
            }
            n += c.len_utf16();
        }
        self.text.len()
    }

    pub fn take(&mut self) -> String {
        self.all = false;
        self.cur = 0;
        std::mem::take(&mut self.text)
    }

    pub fn clear(&mut self) {
        self.take();
    }

    pub fn insert(&mut self, c: char) {
        // a space or a line end ends a word: an emoticon becomes its emoji
        if c.is_whitespace() {
            self.emoji_word();
        }
        self.text.insert(self.cur, c);
        self.cur += c.len_utf8();
        self.finish_grapheme();
    }

    pub fn insert_str(&mut self, s: &str) {
        // terminals paste line ends as \r
        let s = s.replace("\r\n", "\n").replace('\r', "\n");
        self.text.insert_str(self.cur, &s);
        self.cur += s.len();
        self.finish_grapheme();
    }

    /// An edit can join characters on either side of the cursor.
    fn finish_grapheme(&mut self) {
        let mut pos = self.grapheme_cursor(self.cur);
        if pos.is_boundary(&self.text, 0) == Ok(false) {
            self.cur = self.next().unwrap_or(self.text.len());
        }
    }

    fn grapheme_cursor(&self, offset: usize) -> GraphemeCursor {
        GraphemeCursor::new(offset, self.text.len(), true)
    }

    fn prev(&self) -> Option<usize> {
        self.grapheme_cursor(self.cur).prev_boundary(&self.text, 0).ok().flatten()
    }

    fn next(&self) -> Option<usize> {
        self.grapheme_cursor(self.cur).next_boundary(&self.text, 0).ok().flatten()
    }

    pub fn left(&mut self) {
        if let Some(i) = self.prev() {
            self.cur = i;
        }
    }

    pub fn right(&mut self) {
        if let Some(i) = self.next() {
            self.cur = i;
        }
    }

    /// To the start of the cursor's line.
    pub fn home(&mut self) {
        self.cur = self.text[..self.cur].rfind('\n').map_or(0, |i| i + 1);
    }

    /// To the end of the cursor's line.
    pub fn end(&mut self) {
        self.cur = self.text[self.cur..].find('\n').map_or(self.text.len(), |i| self.before_line_end(self.cur + i));
    }

    fn before_line_end(&self, newline: usize) -> usize {
        newline - usize::from(self.text[..newline].ends_with('\r'))
    }

    /// To the line above, at the same column or its end; false on the
    /// first line, where it stays.
    pub fn up(&mut self) -> bool {
        let start = self.text[..self.cur].rfind('\n').map_or(0, |i| i + 1);
        if start == 0 {
            return false;
        }
        let col = self.text[start..self.cur].graphemes(true).count();
        let above = self.text[..start - 1].rfind('\n').map_or(0, |i| i + 1);
        let stop = self.before_line_end(start - 1);
        self.cur = self.text[above..stop].grapheme_indices(true).nth(col).map_or(stop, |(i, _)| above + i);
        true
    }

    /// To the line below, at the same column or its end; false on the
    /// last line, where it stays.
    pub fn down(&mut self) -> bool {
        let Some(end) = self.text[self.cur..].find('\n').map(|i| self.cur + i) else { return false };
        let start = self.text[..self.cur].rfind('\n').map_or(0, |i| i + 1);
        let col = self.text[start..self.cur].graphemes(true).count();
        let below = end + 1;
        let stop = self.text[below..].find('\n').map_or(self.text.len(), |i| self.before_line_end(below + i));
        self.cur = self.text[below..stop].grapheme_indices(true).nth(col).map_or(stop, |(i, _)| below + i);
        true
    }

    pub fn backspace(&mut self) {
        if let Some(i) = self.prev() {
            self.text.replace_range(i..self.cur, "");
            self.cur = i;
            self.finish_grapheme();
        }
    }

    pub fn delete(&mut self) {
        if let Some(i) = self.next() {
            self.text.replace_range(self.cur..i, "");
            self.finish_grapheme();
        }
    }

    /// Deletes the word before the cursor, and the spaces after it.
    pub fn delete_word(&mut self) {
        let before = &self.text[..self.cur];
        if before.ends_with('\n') {
            return self.backspace();
        }
        let trimmed = before.trim_end_matches([' ', '\t']);
        let start = trimmed.rfind([' ', '\t', '\n']).map_or(0, |i| i + 1);
        self.text.replace_range(start..self.cur, "");
        self.cur = start;
        self.finish_grapheme();
    }

    /// The word the cursor ends: what is written since the last space or
    /// line end before it.
    pub fn word(&self) -> &str {
        let before = &self.text[..self.cur];
        &before[before.rfind([' ', '\t', '\n']).map_or(0, |i| i + 1)..]
    }

    /// Replaces the word the cursor ends with `s`; the cursor goes after it.
    pub fn replace_word(&mut self, s: &str) {
        let start = self.cur - self.word().len();
        self.text.replace_range(start..self.cur, s);
        self.cur = start + s.len();
        self.finish_grapheme();
    }

    /// Turns the word the cursor ends into its emoji when it is an emoticon
    /// (":-)", ":D", "<3"; ":-)))" as ":-)"; ":)," as "😊,"), not inside `code`.
    pub fn emoji_word(&mut self) {
        let word = self.word();
        let code = self.text[..self.cur - word.len()].matches('`').count() % 2 == 1;
        let mark = word.ends_with([',', '.', '!', '?']) as usize;
        let (word, tail) = word.split_at(word.len() - mark);
        let last = word.chars().last().unwrap_or(' ');
        let face = word.trim_end_matches(last).to_owned() + &last.to_string();
        let emoji = match face.as_str() {
            _ if code => return,
            // Unicode 6 faces: tern's fallback font has no 🙂 or 🙁
            ":)" | ":-)" => "😊",
            ":D" | ":-D" => "😀",
            ";)" | ";-)" => "😉",
            ":(" | ":-(" => "😞",
            ":'(" => "😢",
            ":P" | ":-P" | ":p" | ":-p" => "😛",
            ":O" | ":-O" | ":o" | ":-o" => "😮",
            ":*" | ":-*" => "😘",
            "<3" => "❤️",
            _ => return,
        };
        let emoji = format!("{emoji}{tail}");
        self.replace_word(&emoji);
    }

    /// Deletes from the start of the cursor's line to the cursor.
    pub fn delete_to_home(&mut self) {
        let end = self.cur;
        self.home();
        self.text.replace_range(self.cur..end, "");
        self.finish_grapheme();
    }

    /// The text cut into rows at most `width` columns wide, and the cursor's
    /// (column, row).
    pub fn layout(&self, width: usize) -> (Vec<String>, (usize, usize)) {
        self.layout_mapped(width, |_, _| {})
    }

    /// The source byte offset of each row, excluding a preceding hard break.
    pub(crate) fn layout_mapped(&self, width: usize, mut row_start: impl FnMut(usize, usize)) -> (Vec<String>, (usize, usize)) {
        let width = width.max(1);
        let mut rows = vec![String::new()];
        let mut col = 0;
        let mut cursor = (0, 0);
        row_start(0, 0);
        for (i, grapheme) in self.text.grapheme_indices(true) {
            if i == self.cur {
                cursor = (col, rows.len() - 1);
            }
            if matches!(grapheme, "\n" | "\r\n") {
                row_start(rows.len(), i + grapheme.len());
                rows.push(String::new());
                col = 0;
                continue;
            }
            let w = grapheme.width();
            if col != 0 && col + w > width {
                row_start(rows.len(), i);
                rows.push(String::new());
                col = 0;
                if i == self.cur {
                    cursor = (0, rows.len() - 1);
                }
            }
            rows.last_mut().expect("one row").push_str(grapheme);
            col += w;
        }
        if self.cur == self.text.len() {
            // the cursor after a full row goes to the next one
            if col >= width {
                row_start(rows.len(), self.text.len());
                rows.push(String::new());
                col = 0;
            }
            cursor = (col, rows.len() - 1);
        }
        (rows, cursor)
    }
}

/// Whether a character key with `m` types its character: no Ctrl or Alt,
/// or both, as Windows sends AltGr. Windows has no bracketed paste: a
/// paste comes as such keys.
pub(super) fn typed(m: KeyModifiers) -> bool {
    let both = KeyModifiers::CONTROL | KeyModifiers::ALT;
    !m.intersects(both) || m.contains(both)
}

#[cfg(test)]
mod tests {
    use super::{KeyCode, KeyEvent, KeyModifiers, Prompt};

    #[test]
    fn ctrl_alt_types_over_a_selection_only_in_a_field() {
        let altgr_q = KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL | KeyModifiers::ALT);
        // the main box: a chord it does not type keeps the draft
        let mut p = Prompt::default();
        p.set("draft".into());
        p.select_all();
        assert!(!p.consume_key_selection(altgr_q));
        assert_eq!(p.text(), "draft");
        // a field: Windows' AltGr types over the selection
        p.select_all();
        assert!(p.edit_key(altgr_q));
        assert_eq!(p.text(), "q");
    }

    fn p(s: &str) -> Prompt {
        let mut p = Prompt::default();
        p.insert_str(s);
        p
    }

    #[test]
    fn layout_maps_grapheme_wraps_and_explicit_breaks_to_source() {
        let mut starts = Vec::new();
        let (rows, _) = p("ş👩‍💻界\n  z").layout_mapped(3, |row, offset| starts.push((row, offset)));
        assert_eq!(rows, ["ş👩‍💻", "界", "  z", ""]);
        assert_eq!(starts, [(0, 0), (1, "ş👩‍💻".len()), (2, "ş👩‍💻界\n".len()), (3, "ş👩‍💻界\n  z".len())]);
    }

    #[test]
    fn moves_and_deletes_whole_graphemes() {
        let mut x = p("👩‍💻e\u{301}!");
        x.home();
        x.right();
        assert_eq!(x.cursor(), "👩‍💻".len());
        x.delete();
        assert_eq!(x.text(), "👩‍💻!");
        x.backspace();
        assert_eq!((x.text(), x.cursor()), ("!", 0));

        let mut x = p("👩‍💻\nxy");
        x.left();
        assert!(x.up());
        assert_eq!(x.cursor(), "👩‍💻".len());
        assert!(x.down());
        assert_eq!(x.cursor(), "👩‍💻\nx".len());
    }

    #[test]
    fn grapheme_layout_and_native_caret() {
        let mut x = p("a👩‍💻b");
        assert_eq!(x.layout(2), (vec!["a".into(), "👩‍💻".into(), "b".into()], (1, 2)));
        // Tern supplies UTF-16 offsets. A caret inside the emoji goes to its end.
        x.edit(3, 3, "", 3);
        assert_eq!(x.cursor(), "a👩‍💻".len());
        x.left();
        assert_eq!(x.cursor(), 1);
        // A native Backspace may name only the last scalar of the emoji.
        x.edit(4, 6, "", 4);
        assert_eq!((x.text(), x.cursor()), ("ab", 1));
        let mut x = p("e\u{301}x");
        x.edit(1, 2, "\u{300}", 2);
        assert_eq!((x.text(), x.cursor()), ("e\u{300}x", "e\u{300}".len()));
    }

    #[test]
    fn a_native_edit_counts_in_utf16() {
        // a click puts the caret after "a😀" (1 + 2 UTF-16 units)
        let mut x = p("a😀bc");
        x.edit(3, 3, "", 3);
        assert_eq!(x.cursor(), "a😀".len());
        x.insert('!');
        assert_eq!(x.text(), "a😀!bc");
        // a selection typed over: "bc" becomes "d", the caret after it
        x.edit(4, 6, "d", 5);
        assert_eq!((x.text(), x.cursor()), ("a😀!d", "a😀!d".len()));
        // past the end is clamped
        x.edit(99, 99, "", 99);
        assert_eq!(x.cursor(), x.text().len());
    }

    #[test]
    fn up_and_down_move_between_lines_at_the_column() {
        // at the end of "ça va" (col 5): up to "x"'s end (col 1), up again
        // to col 1 of "hello", down to "x"'s end, down to col 1 of "ça va"
        let mut x = p("hello\nx\nça va");
        assert!(x.up());
        assert_eq!(x.cursor(), "hello\nx".len());
        assert!(x.up());
        assert_eq!(x.cursor(), 1);
        assert!(!x.up() && x.cursor() == 1);
        assert!(x.down());
        assert_eq!(x.cursor(), "hello\nx".len());
        assert!(x.down());
        assert_eq!(x.cursor(), "hello\nx\nç".len());
        assert!(!x.down());
        // one line: neither moves
        let mut x = p("abc");
        assert!(!x.up() && !x.down() && x.cursor() == 3);
    }

    #[test]
    fn select_all_holds_until_taken_or_edited() {
        let mut x = p("abc");
        x.home();
        x.select_all();
        assert!(x.all() && x.cursor() == 3);
        assert!(x.take_all() && !x.all());
        x.select_all();
        x.edit(3, 3, "", 1);
        assert!(!x.all());
        // nothing to select
        let mut x = p("");
        x.select_all();
        assert!(!x.all());
    }

    #[test]
    fn edits_at_the_cursor() {
        let mut x = p("çay");
        x.left();
        x.left();
        x.backspace();
        assert_eq!(x.text, "ay");
        x.insert('Ş');
        assert_eq!(x.text, "Şay");
        x.delete();
        assert_eq!(x.text, "Şy");
        x.end();
        x.insert('!');
        x.home();
        x.insert('>');
        assert_eq!(x.text, ">Şy!");
        x.backspace(); // the '>' just typed
        assert_eq!(x.text, "Şy!");
        x.home();
        x.backspace();
        assert_eq!(x.text, "Şy!");
    }

    #[test]
    fn an_emoticon_ended_by_a_space_is_its_emoji() {
        let typed = |s: &str| {
            let mut x = Prompt::default();
            s.chars().for_each(|c| x.insert(c));
            x.emoji_word();
            x.text
        };
        assert_eq!(typed("ok :-) and :D :("), "ok 😊 and 😀 😞");
        assert_eq!(typed(";)\n<3 :P :'("), "😉\n❤️ 😛 😢");
        // a laugh drawn out is the one face
        assert_eq!(typed("güzel :-)))))) "), "güzel 😊 ");
        // a mark after the face stays after its emoji
        assert_eq!(typed("ok :), sure :D. yes <3!"), "ok 😊, sure 😀. yes ❤️!");
        // only a whole word: not in a URL or a name, nor in `code`
        assert_eq!(typed("http://x a:Dog f(:) `:)` x"), "http://x a:Dog f(:) `:)` x");
        // pasted text stays as it is
        assert_eq!(p(":) ").text, ":) ");
    }

    #[test]
    fn lines_and_words() {
        let mut x = p("one\r\ntwo three  ");
        assert_eq!(x.text, "one\ntwo three  ");
        x.delete_word();
        assert_eq!(x.text, "one\ntwo ");
        x.delete_to_home();
        assert_eq!(x.text, "one\n");
        x.backspace();
        x.delete_word();
        assert_eq!(x.take(), "");
    }

    #[test]
    fn layout_wraps_and_places_the_cursor() {
        let x = p("abcdef\ngh");
        assert_eq!(x.layout(4), (vec!["abcd".into(), "ef".into(), "gh".into()], (2, 2)));
        let x = p("abcd");
        assert_eq!(x.layout(4), (vec!["abcd".into(), String::new()], (0, 1)));
        let mut x = p("abcde");
        x.home();
        x.right();
        assert_eq!(x.layout(4).1, (1, 0));
        let x = p("");
        assert_eq!(x.layout(4), (vec![String::new()], (0, 0)));
    }
}
