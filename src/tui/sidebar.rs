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

//! My messages in the terminal: its rows, as the popup and the sidebar
//! beside the stream draw them.

use tern_sdk::ui::Token;
use unicode_width::UnicodeWidthStr;

use super::*;

/// The most lines of a picked row's post the sidebar shows; Open has all.
pub(super) const BODY_LINES: usize = 12;

/// A category's color in tern as a terminal color.
fn token_color(t: Token) -> Color {
    match t {
        Token::Error => Color::Red,
        Token::Accent => Color::Magenta,
        Token::Warning => Color::Yellow,
        Token::Info => Color::Blue,
        Token::Success => Color::Green,
        _ => Color::Gray,
    }
}

/// What an empty tab says.
pub(super) fn inbox_empty(waiting: bool) -> [Line<'static>; 2] {
    let dim = Style::default().fg(Color::DarkGray);
    if waiting {
        [Line::raw("Nothing waits on you"), Line::styled("Plans, questions and polls for you show here.", dim)]
    } else {
        [Line::raw("Nothing for you yet"), Line::styled("Posts that mention you show here.", dim)]
    }
}

impl App {
    /// The tabs' labels, "Waiting 2" and "Info 14".
    fn inbox_tab_labels(&self) -> (String, String) {
        let rows = self.inbox();
        let waiting = rows.iter().filter(|r| r.waiting).count();
        (format!("Waiting {waiting}"), format!("Info {}", rows.len() - waiting))
    }

    /// The tabs' line: the shown one in bold and underlined.
    pub(super) fn inbox_tabs_line(&self) -> Line<'static> {
        let (w, i) = self.inbox_tab_labels();
        let on = Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
        let off = Style::default().fg(Color::Gray);
        let waiting = self.inbox_waiting_tab();
        Line::from(vec![Span::styled(w, if waiting { on } else { off }), Span::raw("   "), Span::styled(i, if waiting { off } else { on })])
    }

    /// A click on a tab's label shows it.
    pub(super) fn hit_inbox_tabs(&self, line: Rect) {
        let (w, i) = self.inbox_tab_labels();
        let (w, i) = (w.width() as u16, i.width() as u16);
        self.hit(Rect { width: w.min(line.width), ..line }, tsp::Msg::InboxTab(true));
        let x = w + 3;
        if x < line.width {
            self.hit(Rect { x: line.x + x, width: i.min(line.width - x), ..line }, tsp::Msg::InboxTab(false));
        }
    }

    /// A row as two lines `width` wide: the picked one marked, an unread
    /// one with a dot and in bold; its subject, and at the right its
    /// category and time; under it who wrote it.
    pub(super) fn inbox_lines(&self, r: &tsp::Row, width: usize, picked: bool) -> [Line<'static>; 2] {
        let dim = Style::default().fg(Color::DarkGray);
        let tag = format!("{} · {}", r.category.label(), self.entries[r.i].at);
        let lead = if picked { "› " } else { "  " };
        let dot = if r.unread { "● " } else { "  " };
        let room = width.saturating_sub(lead.width() + 2 + tag.width() + 1);
        // cut leaves room for its …
        let subject = cut(&r.subject, room.saturating_sub(1));
        let pad = room.saturating_sub(subject.width()) + 1;
        let strong = if r.unread { Style::default().add_modifier(Modifier::BOLD) } else { Style::default() };
        [
            Line::from(vec![
                Span::styled(lead, Style::default().fg(Color::Cyan)),
                Span::styled(dot, Style::default().fg(Color::Cyan)),
                Span::styled(subject, strong),
                Span::raw(" ".repeat(pad)),
                Span::styled(tag, Style::default().fg(token_color(r.category.token()))),
            ]),
            Line::styled(format!("    {}", cut(&r.who, width.saturating_sub(4))), dim),
        ]
    }

    /// The sidebar at `area`, beside the stream: its head with ×, the tabs,
    /// a tab's rows, the picked one open under its two lines with its
    /// newest post and its buttons; its keys at the foot.
    pub(super) fn draw_inbox_side(&self, f: &mut Frame, area: Rect) {
        let dim = Style::default().fg(Color::DarkGray);
        let keys = if self.mailbox.keys { "↑↓ pick · Enter open · Tab tab · Ctrl+E done · Esc back" } else { "Ctrl+P pick · Ctrl+E done · × hide" };
        let border = if self.mailbox.keys { Style::default().fg(Color::Cyan) } else { dim };
        let block = Block::default()
            .borders(Borders::LEFT | Borders::TOP)
            .border_style(border)
            .title(Line::styled(" My messages ", Style::default().add_modifier(Modifier::BOLD)))
            .title(Line::styled(" × ", Style::default().fg(Color::Gray)).right_aligned())
            .title_bottom(Line::styled(hint(keys, area.width), dim));
        let inner = block.inner(area);
        f.render_widget(Clear, area);
        f.render_widget(block, area);
        self.hit(Rect { x: area.right().saturating_sub(3), y: area.y, width: 3.min(area.width), height: 1 }, tsp::Msg::InboxHide);
        if inner.height < 2 || inner.width < 8 {
            return;
        }
        let w = inner.width as usize;
        let mut lines: Vec<Line> = vec![self.inbox_tabs_line(), Line::raw("")];
        // each line's click, by its index
        let mut hits: Vec<(usize, u16, u16, tsp::Msg)> = Vec::new();
        let waiting = self.inbox_waiting_tab();
        let all = self.inbox();
        let rows: Vec<&tsp::Row> = all.iter().filter(|r| r.waiting == waiting).collect();
        let pick = self.side_pick();
        let p = pick.as_ref().and_then(|p| rows.iter().position(|r| r.i == p.i));
        // the picked row's body and its buttons, under its two lines
        let mut open: Vec<Line> = Vec::new();
        let mut open_hits: Vec<(usize, u16, u16, tsp::Msg)> = Vec::new();
        if let Some(r) = p.map(|p| rows[p]) {
            let (body, acts) = self.open_row(r);
            for l in md::render(&body, w.saturating_sub(4), Style::default()).into_iter().take(BODY_LINES) {
                open.push(Line::from([vec![Span::raw("    ")], l].concat()));
            }
            // "[Approve] [Send back] [Done]"
            let mut spans = vec![Span::raw("    ")];
            let mut x = 4u16;
            for &(label, ref msg) in acts.iter() {
                let msg = msg.clone();
                let text = format!("[{label}]");
                let width = text.width() as u16;
                open_hits.push((open.len(), x, width, msg));
                spans.push(Span::styled(text, Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)));
                spans.push(Span::raw(" "));
                x += width + 1;
            }
            open.push(Line::from(spans));
        }
        // the picked row's lines in sight, the tabs too while they fit: the
        // tabs and a blank line, then three lines a row
        let h = inner.height as usize;
        let top = p.map_or(0, |p| {
            let at = lines.len() + 3 * p;
            (at + 2 + open.len()).saturating_sub(h).min(at)
        });
        // only the rows in sight are drawn: a long tab costs no more
        for (n, r) in rows.iter().enumerate() {
            let at = lines.len();
            if at >= top + h {
                break;
            }
            if at + 2 > top {
                hits.push((at, 0, inner.width, tsp::Msg::InboxPick(r.i)));
                hits.push((at + 1, 0, inner.width, tsp::Msg::InboxPick(r.i)));
                lines.extend(self.inbox_lines(r, w, p == Some(n)));
            } else {
                lines.extend([Line::default(), Line::default()]);
            }
            if p == Some(n) {
                hits.extend(open_hits.drain(..).map(|(l, x, width, msg)| (at + 2 + l, x, width, msg)));
                lines.append(&mut open);
            }
            lines.push(Line::default());
        }
        if rows.is_empty() {
            lines.extend(inbox_empty(waiting));
        }
        // the rows fit their width; an empty tab's words wrap
        let text = Paragraph::new(lines.split_off(top.min(lines.len())));
        f.render_widget(if rows.is_empty() { text.wrap(Wrap { trim: false }) } else { text }, inner);
        self.hit_inbox_tabs(Rect { height: u16::from(top == 0), ..inner });
        for (line, x, width, msg) in hits {
            let Some(y) = line.checked_sub(top).filter(|&y| y < h) else { continue };
            let x = x.min(inner.width);
            self.hit(Rect { x: inner.x + x, y: inner.y + y as u16, width: width.min(inner.width - x), height: 1 }, msg);
        }
    }
}
