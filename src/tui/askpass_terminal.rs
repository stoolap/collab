use super::*;
use crate::app::askpass::*;

impl View<'_> {
    pub(crate) fn terminal(&self, frame: &mut Frame, selection: &mut selection::Region, mut hit: impl FnMut(Rect, Action)) {
        let screen = frame.area();
        let width = screen.width.saturating_sub(4).min(80);
        let text = |text: &str, style| Text::from(text.lines().map(|line| Line::styled(line.to_owned(), style)).collect::<Vec<_>>());
        let (plain, muted) = (Style::default(), Style::default().fg(Color::DarkGray));
        let field = match &self.typed {
            Some((text, count)) => {
                let count = count.as_ref().map(|count| Span::raw(format!("  {count}")));
                Line::from_iter([Some(Span::styled(format!(" {text} "), field_bar(false))), count].into_iter().flatten())
            }
            None => Line::styled(format!(" {} ", self.words.input), field_bar(true)),
        };
        // The program's text comes last: a long one cannot push the field off the screen.
        let mut rows = vec![text(&format!("$ {}", self.command), plain.add_modifier(Modifier::BOLD)), Text::raw(format!("Asked by: {}", self.caller))];
        rows.extend(self.note.map(|note| Text::styled(note, plain.fg(Color::Red))));
        rows.extend([Text::from(field), Text::styled(self.words.foot, muted)]);
        rows.extend(self.more.as_ref().map(|more| Text::styled(more.as_str(), muted)));
        rows.extend([Text::styled("The program's text:", muted), text(self.prompt, plain)]);
        let rows: Vec<_> = rows.into_iter().map(|text| (text.to_string(), Paragraph::new(text).wrap(Wrap { trim: false }))).collect();
        // A long command is cut, so the field shows on a small screen too.
        let tall = |p: &Paragraph| (p.line_count(width.saturating_sub(2)) as u16).min(4);
        let last = rows.len() - 1;
        let need = rows.iter().enumerate().map(|(i, (_, p))| if i == last { p.line_count(width.saturating_sub(2)) as u16 } else { tall(p) }).sum::<u16>() + 2;
        let height = need.min(screen.height);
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
        for (i, (visible, paragraph)) in rows.into_iter().enumerate() {
            let lines = if i == last { inner.height } else { tall(&paragraph) };
            let rect = Rect { y, height: lines.min(inner.bottom().saturating_sub(y)), ..inner };
            if rect.height == 0 {
                break;
            }
            frame.render_widget(paragraph, rect);
            displayed.paragraph_line(&visible, rect, inner, frame.buffer_mut(), false);
            y += rect.height;
        }
        selection.record(frame, inner, displayed);
    }
}
