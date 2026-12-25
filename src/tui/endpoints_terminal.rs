use super::*;
use crate::app::other_endpoints::*;
use unicode_width::UnicodeWidthStr;

/// A line of the window: its click, and the cell of the caret in it.
type Row = (Line<'static>, Option<Action>, Option<usize>);

fn inset_notice(text: &str, style: Style, width: usize) -> impl Iterator<Item = Line<'static>> {
    wrap(text, width.saturating_sub(2)).into_iter().map(move |row| Line::from(vec![Span::raw("  "), Span::styled(row, style)]))
}

impl Window {
    /// With a `project` the first setup's column, else a box over the session.
    pub(crate) fn terminal(&self, project: Option<&str>, frame: &mut Frame, selection: &mut selection::Region, mut hit: impl FnMut(Rect, Action)) {
        use ratatui::widgets::{Clear, Paragraph, Wrap};
        let screen = frame.area();
        let border = if project.is_some() { 0 } else { 2 };
        let available = if project.is_some() {
            setup_terminal::brand_column(screen, setup_terminal::START_WIDTH)
        } else {
            let (width, height) = (screen.width.saturating_sub(4).min(80), screen.height.saturating_sub(2));
            Rect::new((screen.width - width) / 2, (screen.height - height) / 2, width, height)
        };
        if available.width < 4 || available.height < 4 {
            selection.hide();
            return;
        }
        let width = available.width - border;

        let mut keys = Vec::new();
        if !self.busy() {
            if let Some(label) = self.save_button() {
                keys.push(("Enter", label, Some(Action::Save)));
                if matches!(self.page, Page::Add { .. }) {
                    keys.push(("Tab", "Next", None));
                }
            } else {
                if self.rows() > 1 {
                    keys.push(("↑↓", "Pick", None));
                }
                keys.extend(self.pick_label().map(|label| ("Enter", label, self.row(self.pick).map(|row| row.action))));
            }
        }
        keys.push(("Esc", self.close_label(), Some(Action::Back)));
        let shown: Vec<_> = keys.iter().map(|&(key, label, _)| (key, label)).collect();

        let mut rows = self.head(project, usize::from(width));
        let used = setup_terminal::wrapped_rows(&rows, width) + if project.is_some() { 2 } else { 0 };
        let room = usize::from(available.height - border).saturating_sub(used);
        let mut rows: Vec<Row> = rows.drain(..).map(|line| (line, None, None)).collect();
        rows.extend(self.fields_or_list(usize::from(width), room, project.is_none()));
        if project.is_some() {
            rows.extend([(Line::default(), None, None), (key_lines::key_hints(&shown), None, None)]);
        }

        let rows: Vec<_> = rows
            .into_iter()
            .map(|(line, action, caret)| {
                let text = line.to_string();
                let paragraph = Paragraph::new(line).wrap(Wrap { trim: false });
                let height = paragraph.line_count(width) as u16;
                (text, paragraph, height, action, caret)
            })
            .collect();
        let height = available.height.min(border + rows.iter().map(|row| row.2).sum::<u16>());
        let area = Rect { y: available.y + (available.height - height) / 2, height, ..available };
        frame.render_widget(Clear, area);
        let inner = if project.is_some() {
            area
        } else {
            let block = key_lines::window(TITLE, &shown, area.width);
            let inner = block.inner(area);
            frame.render_widget(block, area);
            // a narrow box drops keys, but not the last one
            let hits = key_lines::edge_hits(&shown, area);
            let last = hits.len().saturating_sub(1);
            for (i, rect) in hits.into_iter().enumerate() {
                if let Some(action) = keys[if i == last { keys.len() - 1 } else { i }].2 {
                    hit(rect, action);
                }
            }
            inner
        };
        let mut y = inner.y;
        let mut displayed = selection::Displayed::default();
        let last = rows.len() - 1;
        for (i, (text, paragraph, height, action, caret)) in rows.into_iter().enumerate() {
            let rect = Rect { y, height: height.min(inner.bottom().saturating_sub(y)), ..inner };
            if rect.height == 0 {
                break;
            }
            frame.render_widget(paragraph, rect);
            displayed.paragraph_line(&text, rect, inner, frame.buffer_mut(), false);
            if let Some(action) = action {
                hit(rect, action);
            }
            if let Some(x) = caret.filter(|&x| x < usize::from(rect.width)) {
                frame.set_cursor_position((rect.x + x as u16, rect.y));
            }
            if project.is_some() && i == last && height == 1 {
                let mut x = rect.x;
                for &(key, label, action) in &keys {
                    let width = key_lines::key_hints(&[(key, label)]).width() as u16;
                    if let Some(action) = action {
                        hit(Rect { x, width, ..rect }, action);
                    }
                    x += width + 4;
                }
            }
            y += rect.height;
        }
        selection.record(frame, inner, displayed);
    }

    /// What stands over the fields or the list.
    fn head(&self, project: Option<&str>, width: usize) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        if let Some(project) = project {
            lines.extend([
                setup_terminal::start_brand(),
                Line::default(),
                Line::styled(TITLE, Style::default().add_modifier(Modifier::BOLD)),
                Line::styled(setup_terminal::path_tail(project, width), Style::default().add_modifier(Modifier::DIM)),
                Line::default(),
            ]);
        }
        if let Some((title, next)) = self.problem() {
            let notice = setup_terminal::notice_lines(title, next, None);
            if project.is_none() {
                for span in notice.into_iter().flat_map(|line| line.spans) {
                    lines.extend(inset_notice(&span.content, span.style, width));
                }
            } else {
                lines.extend(notice);
            }
            lines.push(Line::default());
        }
        if let Some(note) = self.message() {
            lines.push(Line::from(note.to_owned()));
        }
        if let Some(prompt) = self.prompt() {
            lines.extend(prompt.lines().map(|line| Line::from(line.to_owned())));
        }
        if self.busy() {
            lines.push(self.checking().into());
        }
        lines
    }

    fn fields_or_list(&self, width: usize, room: usize, boxed: bool) -> Vec<Row> {
        let mut rows = Vec::new();
        if self.busy() {
            return rows;
        }
        let error = |rows: &mut Vec<Row>, i| {
            if let Some((_, reason)) = self.invalid.filter(|&(at, _)| at == i) {
                let red = Style::default().fg(Color::Red);
                if boxed && matches!(self.page, Page::Add { .. }) {
                    rows.extend(inset_notice(reason, red, width).map(|line| (line, None, None)));
                } else {
                    rows.push((Line::styled(reason, red), None, None));
                }
            }
        };
        if let Page::Window { input, .. } = &self.page {
            let label = format!("{WINDOW_LABEL}: ");
            let caret = label.width() + input.text()[..input.cursor()].width();
            rows.push((Line::from(format!("{label}{}", input.text())), None, Some(caret)));
            error(&mut rows, 0);
            rows.push((Line::styled(WINDOW_HINT, Style::default().add_modifier(Modifier::DIM)), None, None));
        }
        for (i, row) in self.shown_rows(room.clamp(1, 8)) {
            let picked = i == self.pick;
            let text = cut(&row.text, width.saturating_sub(2));
            let mut caret = None;
            if let Page::Add { fields, .. } = &self.page
                && picked
                && text == row.text
                && (i == KEY_FIELD || field_value(fields, i) == fields[i].text())
            {
                // the caret where the keys edit, while the whole text shows
                let field = &fields[i];
                let at = if i == KEY_FIELD { field_value(fields, i).width() } else { field.text()[..field.cursor()].width() };
                caret = Some(2 + FIELDS[i].len() + 2 + at);
            }
            let style = if picked { Style::default().fg(Color::Cyan) } else { Style::default() };
            rows.push((Line::styled(format!("{} {text}", if picked { "›" } else { " " }), style), Some(row.action), caret));
            error(&mut rows, i);
        }
        rows
    }
}
