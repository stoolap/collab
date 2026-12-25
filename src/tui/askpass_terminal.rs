use super::*;
use crate::app::askpass::*;
use unicode_width::UnicodeWidthStr;

/// The most rows of the command: a long one ends with `…`.
const COMMAND_ROWS: u16 = 4;

impl View<'_> {
    pub(crate) fn terminal(&self, frame: &mut Frame, selection: &mut selection::Region, mut hit: impl FnMut(Rect, Action)) {
        let screen = frame.area();
        let width = screen.width.saturating_sub(4).min(80);
        let inner_width = width.saturating_sub(2);
        let text = |text: &str, style| Text::from(text.lines().map(|line| Line::styled(line.to_owned(), style)).collect::<Vec<_>>());
        let (plain, muted) = (Style::default(), Style::default().fg(Color::DarkGray));
        let bar = |text: &str, count: &str, empty| {
            let room = usize::from(inner_width).saturating_sub(text.width() + count.width() + 2);
            Text::styled(format!(" {text}{:room$}{count} ", ""), field_bar(empty))
        };
        let field = match &self.typed {
            Some((text, count)) => bar(text, count.as_deref().unwrap_or_default(), false),
            None => bar(self.words.input, "", true),
        };
        // A small screen keeps its rows for the text and the field.
        let small = screen.height < 16;
        let gap = || (!small).then(|| Text::from(Line::default()));
        let mut rows = vec![text(&format!("$ {}", self.command), muted), Text::styled(format!("Asked by: {}", self.caller), muted)];
        rows.extend(gap());
        let prompt = rows.len();
        rows.extend([text(self.prompt, plain), field]);
        rows.extend(self.note.map(|note| Text::styled(note, plain.fg(Color::Red))));
        rows.extend(gap());
        rows.push(Text::styled(self.words.foot, muted));
        rows.extend(self.more.as_ref().map(|more| Text::styled(more.as_str(), muted)));

        let mut rows: Vec<_> = rows
            .into_iter()
            .map(|text| {
                let source = text.to_string();
                let paragraph = Paragraph::new(text).wrap(Wrap { trim: false });
                let full = paragraph.line_count(inner_width) as u16;
                (source, paragraph, full, full)
            })
            .collect();
        rows[0].3 = rows[0].2.min(if small { 1 } else { COMMAND_ROWS });
        // The program's text gives way, so the field always shows.
        let others = rows.iter().enumerate().filter(|&(i, _)| i != prompt).map(|(_, row)| row.3).sum::<u16>();
        rows[prompt].3 = rows[prompt].2.min(screen.height.saturating_sub(others + 2).max(1));
        let height = (others + rows[prompt].3 + 2).min(screen.height);
        let area = Rect::new((screen.width - width) / 2, (screen.height - height) / 2, width, height);
        let keys = key_lines::password(self.ready, self.words.send);
        let block = key_lines::window(self.words.title, &keys, width);
        let inner = block.inner(area);
        frame.render_widget(Clear, area);
        frame.render_widget(block, area);
        let actions = [Action::Send, Action::Cancel];
        for (rect, action) in key_lines::edge_hits(&keys, area).into_iter().rev().zip(actions.into_iter().rev()) {
            hit(rect, action);
        }
        let mut displayed = selection::Displayed::default();
        let mut y = inner.y;
        for (source, paragraph, full, shown) in rows {
            let rect = Rect { y, height: shown.min(inner.bottom().saturating_sub(y)), ..inner };
            // The program's text can be empty; the rows below it still show.
            if rect.is_empty() {
                continue;
            }
            frame.render_widget(paragraph, rect);
            displayed.paragraph_line(&source, rect, inner, frame.buffer_mut(), false);
            if full > rect.height {
                let (row, last) = (rect.bottom() - 1, rect.right() - 1);
                let buffer = frame.buffer_mut();
                let end = (rect.x..=last).rev().find(|&x| buffer[(x, row)].symbol() != " ").map_or(rect.x, |x| (x + 1).min(last));
                buffer[(end, row)].set_symbol("…");
            }
            y += rect.height;
        }
        selection.record(frame, inner, displayed);
    }
}
