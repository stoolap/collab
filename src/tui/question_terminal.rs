use super::*;
use crate::app::question::*;

impl TerminalApp {
    pub(in crate::tui) fn draw_question(&self, f: &mut Frame) {
        let Some(card) = self.terminal_question() else { return };
        let area = f.area();
        if area.width < 12 || area.height < 6 {
            return;
        }
        let state = &self.question_drafts;
        let draft = state.drafts.get(&card.id);
        let page = draft.map_or(0, |d| d.page);
        state.shown(card.id, page, Instant::now());
        let q = &card.questions[page];
        let answer = draft.and_then(|d| d.answers.get(page));
        let width = area.width.min(78);
        let room = width as usize - 2;
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let muted = Style::default().fg(Color::DarkGray);
        let accent = Style::default().fg(Color::Cyan);
        let labels = if q.multi { "Choose one or more" } else { "Choose one" };
        let editing = state.edit.as_ref().map(|(_, _, p)| p);
        let mut rows = Vec::new();
        let mut caret = (0, 0);
        let mut selected_row = 0;
        if let Some(prompt) = editing {
            rows.push((Line::styled("Other answer", bold), None));
            let (text, cursor) = prompt.layout(room);
            caret = (cursor.0, cursor.1 + 1);
            rows.extend(text.into_iter().map(|row| (Line::raw(row), None)));
        } else {
            rows.extend(wrap(&q.header, room).into_iter().chain(wrap(&q.question, room)).map(|row| (Line::styled(row, bold), None)));
            rows.push((Line::styled(labels, muted), None));
            for (i, option) in q.options.iter().enumerate() {
                let selected = answer.is_some_and(|a| a.selected.contains(&i));
                let mark = match (q.multi, selected) {
                    (true, true) => "☑",
                    (true, false) => "☐",
                    (false, true) => "◉",
                    (false, false) => "○",
                };
                if i == state.cursor {
                    selected_row = rows.len();
                }
                let style = if i == state.cursor { accent } else { Style::default() };
                let pointer = if i == state.cursor { "❯" } else { " " };
                for (line, row) in wrap(&option.label, room - 4).into_iter().enumerate() {
                    let prefix = if line == 0 { format!("{pointer} {mark} ") } else { "    ".into() };
                    rows.push((Line::styled(prefix + &row, style), Some(Action::Toggle(i))));
                }
                rows.extend(wrap(&option.description, room - 4).into_iter().map(|row| (Line::styled(format!("    {row}"), muted), Some(Action::Toggle(i)))));
            }
            let at_other = state.cursor == q.options.len();
            if at_other {
                selected_row = rows.len();
            }
            rows.push((Line::styled(if at_other { "❯ Other…" } else { "  Other…" }, if at_other { accent } else { muted }), Some(Action::EditOther)));
            if let Some(a) = answer.filter(|a| !a.other.trim().is_empty()) {
                rows.extend(wrap(&a.other, room - 2).into_iter().map(|row| (Line::raw(format!("  {row}")), Some(Action::EditOther))));
            }
        }
        let compact = room < 14;
        let footer = if editing.is_some() {
            [Some(("Save", Action::SaveOther)), Some(("Back", Action::BackOther)), None, None]
        } else {
            let [prev, next, send, close] = if compact { ["Prev", "Next", "Send", "Close"] } else { ["← Prev", "Next →", "Send", "Close"] };
            [
                page.checked_sub(1).map(|at| (prev, Action::Go(at))),
                (page + 1 < card.questions.len()).then_some((next, Action::Go(page + 1))),
                Some((send, Action::Send)),
                Some((close, Action::Close)),
            ]
        };
        let (mut x, mut y) = (0, 0);
        let gap = if compact { 1 } else { 2 };
        let buttons = footer.map(|item| {
            item.map(|(label, action)| {
                let w = label.chars().count();
                if x + w > room {
                    x = 0;
                    y += 1;
                }
                let button = (x as u16, y as u16, w as u16, label, action);
                x += w + gap;
                button
            })
        });
        let button_rows = y + 1;
        let error = draft.and_then(|d| d.error.as_deref()).map_or(Vec::new(), |error| wrap(error, room));
        let error_rows = error.len().min(area.height as usize - button_rows - 3);
        let extra = button_rows + error_rows;
        let height = (rows.len() + extra + 2).min(area.height as usize) as u16;
        let rect = Rect::new(area.x + (area.width - width) / 2, area.y + (area.height - height) / 2, width, height);
        self.layout.hits.borrow_mut().retain(|(hit, msg)| matches!(msg, tsp::Msg::StopAll) && !hit.intersects(rect));
        let title = format!(" @{} asks · {}/{} ", card.member, page + 1, card.questions.len());
        f.render_widget(Clear, rect);
        let body = height as usize - 2 - extra;
        let max = rows.len().saturating_sub(body);
        let block = if editing.is_some() {
            key_lines::window(&title, key_lines::QUESTION_OTHER, width)
        } else {
            let keys = key_lines::question(self.question_enter(card, page), card.questions.len(), self.questions.len(), max > 0);
            key_lines::window(&title, &keys, width)
        };
        let inner = block.inner(rect);
        f.render_widget(block, rect);
        let mut top = state.top.get().min(max);
        if editing.is_some() {
            top = caret.1.saturating_sub(body - 1).min(max);
        } else if state.follow.replace(false) {
            top = top.min(selected_row).max(selected_row.saturating_sub(body - 1));
        }
        state.top.set(top);
        let mut displayed = selection::Displayed::default();
        let bounds = Rect { height: body as u16, ..inner };
        for (y, (line, action)) in rows.into_iter().skip(top).take(body).enumerate() {
            let row = Rect::new(inner.x, inner.y + y as u16, inner.width, 1);
            let source = line.to_string();
            f.render_widget(line, row);
            displayed.paragraph_line(&source, row, bounds, f.buffer_mut(), false);
            if let Some(action) = action {
                self.hit(row, tsp::Msg::Question(card.id, page, action));
            }
        }
        displayed.offset(top);
        self.layout.overlay_selection.borrow_mut().next().record(f, bounds, displayed);
        if editing.is_some() {
            f.set_cursor_position(Position::new(inner.x + caret.0 as u16, inner.y + (caret.1 - top) as u16));
        }
        let foot_y = inner.y + body as u16;
        for (x, y, w, label, action) in buttons.into_iter().flatten() {
            let r = Rect::new(inner.x + x, foot_y + y, w, 1);
            f.render_widget(Line::styled(label, accent), r);
            self.hit(r, tsp::Msg::Question(card.id, page, action));
        }
        let y = foot_y + button_rows as u16;
        for (i, line) in error.into_iter().take(error_rows).enumerate() {
            f.render_widget(Line::styled(line, muted), Rect::new(inner.x, y + i as u16, inner.width, 1));
        }
    }
}
