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

//! The terminal's key lines: one form, "Enter  Label    Esc  Label", and
//! the keys and labels of every window. A window shows its line in its
//! box's lower edge; a card with no frame shows it as its last line.

use super::render::hint;
use crate::app::help::deny_shortcut;
use crate::app::member_command::Action;
use crate::app::question::Enter;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Block;
use unicode_width::UnicodeWidthStr;

/// A key and what it does.
pub(crate) type Key<'a> = (&'a str, &'a str);

const GAP: &str = "    ";
const INNER: &str = "  ";

/// The keys in one line, in the order given.
pub(crate) fn key_hints<'a>(keys: &[Key<'a>]) -> Line<'a> {
    line(keys.iter())
}

fn line<'k, 'a: 'k>(keys: impl Iterator<Item = &'k Key<'a>>) -> Line<'a> {
    let mut spans = Vec::with_capacity(4 * keys.size_hint().0);
    for &(key, label) in keys {
        if !spans.is_empty() {
            spans.push(Span::raw(GAP));
        }
        spans.extend([Span::styled(key, Style::default().add_modifier(Modifier::BOLD)), Span::raw(INNER), Span::raw(label)]);
    }
    Line::from(spans)
}

fn width(key: &Key) -> usize {
    key.0.width() + INNER.len() + key.1.width()
}

/// Start of the final key row when earlier keys can wrap into the box.
pub(super) fn edge_start(keys: &[Key], w: u16) -> usize {
    let room = usize::from(w).saturating_sub(4);
    let mut used = 0;
    for (i, key) in keys.iter().enumerate().rev() {
        used += width(key) + if i + 1 == keys.len() { 0 } else { GAP.len() };
        if used > room {
            return (i + 1).min(keys.len().saturating_sub(1));
        }
    }
    0
}

/// The keys that fit in `room` cells. The last key is the way out, so it
/// stays; the others go whole, from the one before it.
fn fitting<'k, 'a>(keys: &'k [Key<'a>], room: usize) -> impl Iterator<Item = &'k Key<'a>> + use<'k, 'a> {
    let (exit, rest) = keys.split_last().map_or((None, keys), |(exit, rest)| (Some(exit), rest));
    let mut used = exit.map_or(0, width);
    let shown = rest
        .iter()
        .take_while(|key| {
            used += width(key) + GAP.len();
            used <= room
        })
        .count();
    rest[..shown].iter().chain(exit)
}

/// A window's box `w` cells wide: its name alone in the upper edge, its
/// keys in the lower one.
pub(super) fn window<'a>(title: &str, keys: &[Key<'a>], w: u16) -> Block<'a> {
    let title = Line::styled(hint(title, w), Style::default().add_modifier(Modifier::BOLD));
    Block::bordered().title(title).title_bottom(edge(keys, w))
}

/// The keys in the lower edge of a box `w` cells wide.
fn edge<'a>(keys: &[Key<'a>], w: u16) -> Line<'a> {
    let mut line = line(fitting(keys, usize::from(w).saturating_sub(4)));
    if !line.spans.is_empty() {
        line.spans.insert(0, Span::raw(" "));
        line.spans.push(Span::raw(" "));
    }
    line
}

/// Where each key of `edge` is on the lower edge of `area`, for its click.
pub(super) fn edge_hits(keys: &[Key], area: Rect) -> Vec<Rect> {
    let mut x = area.x + 2;
    fitting(keys, usize::from(area.width).saturating_sub(4))
        .map(|key| {
            let rect = Rect { x, y: area.bottom().saturating_sub(1), width: width(key) as u16, height: 1 };
            x += rect.width + GAP.len() as u16;
            rect.intersection(area)
        })
        .collect()
}

/// The keys as the last line of a card `w` cells wide with no frame, then
/// why the others wait, where there is room for it.
pub(super) fn card(keys: &[Key<'static>], note: &'static str, w: u16) -> Line<'static> {
    let room = usize::from(w).saturating_sub(2);
    let mut line = line(fitting(keys, room));
    line.spans.insert(0, Span::raw(" "));
    if !note.is_empty() && line.width() + GAP.len() + note.width() <= room {
        line.spans.extend([Span::raw(GAP), Span::styled(note, Style::default().fg(Color::DarkGray))]);
    }
    line
}

type Keys = &'static [Key<'static>];

const CLOSE: Key = ("Esc", "Close");
const BACK: Key = ("Esc", "Back");
const CANCEL: Key = ("Esc", "Cancel");
const PICK: Key = ("↑↓", "Pick");
const LINE: Key = ("↑↓", "Line");
const SCROLL: Key = ("↑↓", "Scroll");
const PAGE: Key = ("PgUp/PgDn", "Scroll");
const FILE: Key = ("←→", "File");
const NOTE: Key = ("Enter", "Add note");

/// Nothing to pick or scroll: a list with no row, or a text that fits.
pub(super) const NOTHING: Keys = &[CLOSE];
pub(super) const SCROLLS: Keys = &[SCROLL, CLOSE];
pub(super) const SHEET: Keys = &[("↑↓/PgUp/PgDn", "Scroll"), CLOSE];
pub(super) const USAGE: Keys = &[SCROLL, ("←→", "Show details"), ("Enter", "Hide details"), ("Click", "Filter chart"), CLOSE];
pub(super) const MEMBERS: Keys = &[("Tab", "Member"), ("↑↓", "Model"), ("Enter", "Use this model"), ("←→", "Effort"), ("r", "Role"), CLOSE];
pub(super) const MODEL: Keys = &[PICK, ("Enter", "Use this model"), CLOSE];
pub(super) const EFFORT: Keys = &[PICK, ("Enter", "Use this effort"), CLOSE];
pub(super) const REWIND: Keys = &[PICK, ("Enter", "Rewind"), CLOSE];
pub(super) const REWIND_ASK: Keys = &[("Enter", "Rewind"), ("Esc", "Keep")];
pub(super) const SESSIONS: Keys = &[PICK, ("Enter", "Add member"), CLOSE];
pub(super) const COPY: Keys = &[PICK, ("Enter", "Copy"), PAGE, CLOSE];
pub(super) const CONTEXT: Keys = &[PICK, ("Enter", "Ask again"), CLOSE];
pub(super) const INBOX: Keys = &[PICK, ("Enter", "Open"), CLOSE];
pub(super) const PLAN_CANCEL: Keys = &[("Enter", "Cancel plan"), ("Esc", "Keep plan")];
pub(super) const CLOSE_QUESTION: Keys = &[("Ctrl+D", "Close Collab"), CANCEL];

const ADD_NOTE: Keys = &[NOTE, CANCEL];

pub(super) fn conversation(plan: bool) -> Keys {
    const KEYS: Keys = &[("Ctrl+R", "Review plan"), ("Ctrl+G", "Show in stream"), PAGE, BACK];
    if plan { KEYS } else { &KEYS[1..] }
}

pub(super) fn tasks(waits: bool) -> Keys {
    const KEYS: Keys = &[("Ctrl+P", "My messages"), SCROLL, CLOSE];
    if waits { KEYS } else { &KEYS[1..] }
}

pub(super) fn tape(scrolls: bool) -> Keys {
    const KEYS: Keys = &[("↑↓", "Lanes"), ("Click", "Open a member's stream"), CLOSE];
    if scrolls { KEYS } else { &KEYS[1..] }
}

pub(super) fn branch(ready: bool) -> Keys {
    if ready { &[PICK, ("m", "Merge"), PAGE, CLOSE] } else { &[PICK, PAGE, CLOSE] }
}

pub(super) fn member_command(action: Action) -> Keys {
    match action {
        Action::Stop => &[PICK, ("Enter", "Stop"), CLOSE],
        Action::Compact => &[PICK, ("Enter", "Compact"), CLOSE],
        Action::Rewind => &[PICK, ("Enter", "Open messages"), CLOSE],
    }
}

/// Of a change with no file, the task's verdict is all there is to give.
pub(super) fn no_diff(task: bool) -> Keys {
    if task { &[("a", "Approve"), ("b", "Send back"), CLOSE] } else { NOTHING }
}

pub(super) fn diff(task: bool, noting: bool) -> Keys {
    match (task, noting) {
        (true, true) => ADD_NOTE,
        (true, false) => &[FILE, LINE, NOTE, ("a", "Approve"), ("b", "Send back"), CLOSE],
        (false, _) => &[FILE, SCROLL, CLOSE],
    }
}

/// What the Plan panel's keys write to: a line's note, or why it goes back.
pub(super) fn plan_field(back: bool) -> Keys {
    if back { &[("Enter", "Send back"), CANCEL] } else { ADD_NOTE }
}

pub(super) fn plan(waiting: bool, notes: bool, cancellable: bool) -> Vec<Key<'static>> {
    let mut keys = vec![LINE, NOTE];
    if waiting {
        keys.extend([("a", "Approve"), ("b", "Send back")]);
    } else if notes {
        keys.push(("s", "Send notes"));
    }
    if cancellable {
        keys.push(("c", "Cancel plan"));
    }
    keys.push(CLOSE);
    keys
}

/// Who has the keys while a decision card is on screen.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Focus {
    Card,
    /// A panel or the search: Esc closes it.
    Window,
    /// The composer has text.
    Draft,
    /// The permission ask over the poll.
    Ask,
}

impl Focus {
    /// Why the card's own keys do nothing now.
    pub(super) fn note(self) -> &'static str {
        match self {
            Focus::Card => "",
            Focus::Window => "Its keys work after Esc",
            Focus::Draft => "Its keys work with an empty message",
            Focus::Ask => "Its keys work after the answer above",
        }
    }
}

/// A permission ask's keys, with ❯ on `answer`: whether it allows, and
/// whether always. `scrolls`: its text has more rows than show.
pub(super) fn ask(focus: Focus, once_only: bool, (allow, always): (bool, bool), scrolls: bool) -> Vec<Key<'static>> {
    const DENY: Key = (deny_shortcut!("", ""), "Deny");
    let label = match (allow, always) {
        (false, _) => "Deny",
        (true, false) => "Allow once",
        (true, true) => "Always allow",
    };
    let mut keys = match focus {
        Focus::Window | Focus::Ask => return vec![("Click", "Answer")],
        Focus::Draft if once_only => vec![("Ctrl+Y", "Allow once"), DENY],
        Focus::Draft => vec![("Ctrl+Y", "Allow once"), ("Ctrl+A", "Always allow"), DENY],
        Focus::Card => vec![(if once_only { "↑↓/1–2" } else { "↑↓/1–3" }, "Pick"), ("Enter", label), ("Esc", "Deny")],
    };
    if scrolls {
        keys.insert(keys.len() - 1, PAGE);
    }
    keys
}

pub(super) const POLL_WHY: Keys = &[("Enter", "Vote"), BACK];

pub(super) fn poll(focus: Focus, options: usize, polls: usize) -> Vec<Key<'static>> {
    /// By how many options a digit votes for.
    const VOTE: [&str; 10] = ["Enter", "Enter/1", "Enter/1–2", "Enter/1–3", "Enter/1–4", "Enter/1–5", "Enter/1–6", "Enter/1–7", "Enter/1–8", "Enter/1–9"];
    if focus != Focus::Card {
        return vec![("Click", "Vote")];
    }
    let mut keys = vec![PICK, (VOTE[options.min(9)], "Vote")];
    if polls > 1 {
        keys.push(("←→", "Poll"));
    }
    keys.push(("Esc", "Write a message"));
    keys
}

pub(super) const QUESTION_OTHER: Keys = &[("Enter", "Save"), CANCEL];

/// The rarer keys come last, so a narrow card drops those.
pub(crate) fn question(enter: Enter, questions: usize, cards: usize, scrolls: bool) -> Vec<Key<'static>> {
    let label = match enter {
        Enter::Write => "Write answer",
        Enter::Choose => "Choose",
        Enter::TakeBack => "Take back",
        Enter::Next => "Next question",
        Enter::Send => "Send",
    };
    let mut keys = vec![("Enter", label)];
    if enter != Enter::Send {
        keys.push(("s", "Send"));
    }
    if questions > 1 {
        keys.push(("←→", "Question"));
    }
    if cards > 1 {
        keys.push(("Tab", "Card"));
    }
    keys.push(PICK);
    if scrolls {
        keys.push(("PgDn", "Scroll"));
    }
    // a final answer: the question does not come back
    keys.push(("Esc", "Dismiss"));
    keys
}

/// The password window's: Enter only once the text can go.
pub(super) fn password(ready: bool, send: &str) -> Vec<Key<'_>> {
    let stop = ("Esc", "Stop the command");
    if ready { vec![("Enter", send), stop] } else { vec![stop] }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_narrow_line_drops_whole_keys_and_keeps_the_way_out() {
        let shown = |w| edge(MEMBERS, w).to_string();
        assert_eq!(shown(100), " Tab  Member    ↑↓  Model    Enter  Use this model    ←→  Effort    r  Role    Esc  Close ");
        assert_eq!(shown(84), " Tab  Member    ↑↓  Model    Enter  Use this model    ←→  Effort    Esc  Close ");
        assert_eq!(shown(60), " Tab  Member    ↑↓  Model    Esc  Close ");
        assert_eq!(shown(20), " Esc  Close ");
        // the line and its two spaces fit between the corners at any width
        for w in 14..120 {
            assert!(edge(MEMBERS, w).width() <= usize::from(w) - 2, "{w}");
        }
    }

    #[test]
    fn each_click_is_on_its_own_key() {
        let keys = password(true, "Send password");
        let area = Rect::new(10, 5, 80, 9);
        let line = edge(&keys, area.width).to_string();
        let hits = edge_hits(&keys, area);
        assert_eq!(hits.len(), 2);
        for (rect, text) in hits.into_iter().zip(["Enter  Send password", "Esc  Stop the command"]) {
            let at = line.find(text).unwrap();
            assert_eq!((rect.x, rect.y, rect.width), (area.x + 1 + at as u16, 13, text.len() as u16));
        }
    }

    #[test]
    fn a_card_says_why_its_keys_wait_only_where_it_fits() {
        let keys = poll(Focus::Draft, 3, 1);
        assert_eq!(card(&keys, Focus::Draft.note(), 100).to_string(), " Click  Vote    Its keys work with an empty message");
        assert_eq!(card(&keys, Focus::Draft.note(), 30).to_string(), " Click  Vote");
    }
}
