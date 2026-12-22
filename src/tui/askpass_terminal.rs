use super::*;
use crate::app::askpass::*;

impl View<'_> {
    pub(crate) fn terminal(&self, frame: &mut Frame, selection: &mut selection::Region, mut hit: impl FnMut(Rect, Action)) {
        let screen = frame.area();
        let width = screen.width.saturating_sub(4).min(80);
        let text = |text: &str, style| Text::from(text.lines().map(|line| Line::styled(line.to_owned(), style)).collect::<Vec<_>>());
        let (plain, muted, link) = (Style::default(), Style::default().fg(Color::DarkGray), Style::default().fg(Color::Cyan));
        // Reversed: gray on gray cannot be read in a light theme.
        let bar = plain.add_modifier(Modifier::REVERSED);
        let field = match &self.typed {
            Some((mask, count)) => Line::from(vec![Span::styled(format!(" {mask} "), bar), Span::raw(format!("  {count}"))]),
            None => Line::styled(format!(" {INPUT} "), bar.add_modifier(Modifier::ITALIC)),
        };
        // The controls come first: a long prompt cannot push them off the screen.
        let mut rows = vec![
            (Text::styled(" Stop the command [Esc] ", link), Some(Action::Cancel)),
            (text(&format!("$ {}", self.command), plain.add_modifier(Modifier::BOLD)), None),
            (Text::raw(format!("Asked by: {}", self.caller)), None),
        ];
        if let Some(note) = self.note {
            rows.push((Text::styled(note, plain.fg(Color::Red)), None));
        }
        rows.extend([(Text::from(field), None), (Text::styled(HIDDEN, muted), None)]);
        if self.typed.is_some() {
            rows.push((Text::styled(" Send password [Enter] ", link), Some(Action::Send)));
        }
        rows.extend(self.more.as_ref().map(|more| (Text::styled(more.as_str(), muted), None)));
        rows.extend([(Text::styled("The program's text:", muted), None), (text(self.prompt, plain), None)]);
        let rows: Vec<_> = rows.into_iter().map(|(text, action)| (text.to_string(), Paragraph::new(text).wrap(Wrap { trim: false }), action)).collect();
        // A long command is cut, so the field shows on a small screen too.
        let tall = |p: &Paragraph| (p.line_count(width.saturating_sub(2)) as u16).min(4);
        let last = rows.len() - 1;
        let need =
            rows.iter().enumerate().map(|(i, (_, p, _))| if i == last { p.line_count(width.saturating_sub(2)) as u16 } else { tall(p) }).sum::<u16>() + 2;
        let height = need.min(screen.height);
        let area = Rect::new((screen.width - width) / 2, (screen.height - height) / 2, width, height);
        let block = Block::bordered().title(format!(" {TITLE} "));
        let inner = block.inner(area);
        frame.render_widget(Clear, area);
        frame.render_widget(block, area);
        let mut displayed = selection::Displayed::default();
        let mut y = inner.y;
        for (i, (visible, paragraph, action)) in rows.into_iter().enumerate() {
            let lines = if i == last { inner.height } else { tall(&paragraph) };
            let rect = Rect { y, height: lines.min(inner.bottom().saturating_sub(y)), ..inner };
            if rect.height == 0 {
                break;
            }
            frame.render_widget(paragraph, rect);
            displayed.paragraph_line(&visible, rect, inner, frame.buffer_mut(), false);
            if let Some(action) = action {
                hit(rect, action);
            }
            y += rect.height;
        }
        selection.record(frame, inner, displayed);
    }
}
