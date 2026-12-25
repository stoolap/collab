use super::*;
use crate::app::other_endpoints::*;
use unicode_width::UnicodeWidthStr;

impl Window {
    pub(crate) fn terminal(&self, frame: &mut Frame, selection: &mut selection::Region, mut hit: impl FnMut(Rect, Action)) {
        use ratatui::widgets::{Block, Clear, Paragraph, Wrap};
        let screen = frame.area();
        let width = screen.width.saturating_sub(4).min(80);
        let height = screen.height.saturating_sub(2).min(21);
        let area = Rect::new((screen.width - width) / 2, (screen.height - height) / 2, width, height);
        let block = Block::bordered().title(" Saved endpoints ");
        let inner = block.inner(area);
        frame.render_widget(Clear, area);
        frame.render_widget(block, area);
        let mut y = inner.y;
        let mut caret = None;
        let mut displayed = selection::Displayed::default();
        let mut draw = |text: &str, selected, action: Option<Action>| {
            let line = if selected { Line::styled(text, Style::default().fg(Color::Cyan)) } else { Line::raw(text) };
            let p = Paragraph::new(line).wrap(Wrap { trim: false });
            let h = (p.line_count(inner.width) as u16).min(inner.bottom().saturating_sub(y));
            if h > 0 {
                let rect = Rect { y, height: h, ..inner };
                frame.render_widget(p, rect);
                displayed.paragraph_line(text, rect, inner, frame.buffer_mut(), false);
                if let Some(act) = action {
                    hit(rect, act);
                }
                y += h;
                return Some(rect);
            }
            None
        };
        if let Some(prompt) = self.prompt() {
            for line in prompt.lines() {
                draw(line, false, None);
            }
        }
        if self.busy() {
            draw(self.checking(), false, None);
        } else {
            if let Page::Window { input, .. } = &self.page {
                let label = format!("{WINDOW_LABEL}: ");
                caret = draw(&format!("{label}{}", input.text()), false, None).map(|rect| (rect, label.width() + input.text()[..input.cursor()].width()));
                draw(WINDOW_HINT, false, None);
            }
            if let Some(note) = self.message() {
                draw(note, false, None);
            }
            if let Some((_, reason)) = self.invalid {
                draw(reason, false, None);
            }
            for (i, row) in self.shown_rows(usize::from(inner.height.saturating_sub(8)).clamp(1, 8)) {
                let text = cut(&row.text, usize::from(inner.width.saturating_sub(2)));
                let rect = draw(&format!("{} {text}", if i == self.pick { "›" } else { " " }), i == self.pick, Some(row.action));
                if let Page::Add { fields, .. } = &self.page
                    && i == self.pick
                    && text == row.text
                    && (i == KEY_FIELD || field_value(fields, i) == fields[i].text())
                {
                    // the caret where the keys edit, while the whole text shows
                    let field = &fields[i];
                    let at = if i == KEY_FIELD { field_value(fields, i).width() } else { field.text()[..field.cursor()].width() };
                    caret = rect.map(|rect| (rect, 2 + FIELDS[i].len() + 2 + at));
                }
            }
        }
        if !self.busy()
            && let Some(label) = self.save_button()
        {
            draw(&setup_terminal::key_hints(&[("Enter", label)]).to_string(), false, Some(Action::Save));
        }
        let exit = if self.close_label() == "Close" { "Back" } else { self.close_label() };
        draw(&setup_terminal::key_hints(&[("Esc", exit)]).to_string(), false, Some(Action::Back));
        if let Some((rect, x)) = caret
            && x < usize::from(rect.width)
        {
            frame.set_cursor_position((rect.x + x as u16, rect.y));
        }
        selection.record(frame, inner, displayed);
    }
}
