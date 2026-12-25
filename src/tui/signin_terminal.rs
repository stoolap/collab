use super::{field_bar, key_lines, selection, setup_terminal};
use crate::app::signin::*;

impl Window {
    pub(crate) fn terminal(
        &self,
        waiting: &[&str],
        frame: &mut ratatui::Frame,
        selection: &mut selection::Region,
        mut hit: impl FnMut(ratatui::layout::Rect, Action),
    ) {
        use ratatui::{
            layout::{Margin, Rect},
            style::{Color, Modifier, Style},
            text::{Line, Span},
            widgets::{Clear, Paragraph, Wrap},
        };
        let available =
            if self.first_member { setup_terminal::brand_column(frame.area(), setup_terminal::START_WIDTH) } else { frame.area().inner(Margin::new(2, 1)) };
        if available.width < 4 || available.height < 4 {
            selection.hide();
            return;
        }
        let border = if self.first_member { 0 } else { 2 };
        let width = available.width - border;
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let muted = Style::default().add_modifier(Modifier::DIM);
        let red = Style::default().fg(Color::Red);
        let mut lines = Vec::new();
        if self.first_member {
            lines.push(setup_terminal::start_brand());
            lines.push(Line::default());
            lines.push(Line::styled(self.title(), bold));
        }
        let [why, then] = self.before(waiting);
        lines.push(Line::styled(why, muted));
        lines.push(Line::default());
        if let Some(error) = self.failure.as_ref().filter(|_| !self.field_failure()) {
            lines.extend(setup_terminal::error_lines(error, self.failure_title()));
            lines.push(Line::default());
        }
        if self.unopened && self.address.is_some() {
            lines.extend(setup_terminal::notice_lines(UNOPENED, OPEN_LINK, None));
        }
        let field = |placeholder: &str, submitted| {
            let (text, count, style) = match self.shown() {
                Some((shown, count)) => (shown, count, field_bar(false)),
                None if submitted => (API_MASK.into(), String::new(), field_bar(false)),
                None => (placeholder.into(), String::new(), field_bar(true)),
            };
            if self.api_key && !self.first_member {
                return Line::from(vec![Span::styled(text, style), Span::raw(format!("  {count}"))]);
            }
            let suffix = if self.first_member && count.is_empty() { String::new() } else { format!("  {count}") };
            let width = usize::from(width).saturating_sub(suffix.chars().count() + 1);
            let width = if self.first_member { width } else { width.max(20) };
            Line::from(vec![Span::styled(format!(" {text:<width$}"), style), Span::raw(suffix)])
        };
        let mut actions = Vec::new();
        let mut foot = None;
        if self.api_key {
            lines.extend([Line::raw(self.api_prompt()), field(API_INPUT, self.submitted)]);
            if self.submitted {
                lines.push(Line::raw("Checking the API key…"));
            } else if self.can_save_key() {
                actions.push(("Enter", self.key_button(), Action::Submit));
            }
            if let Some(failure) = self.failure.as_ref().filter(|_| self.field_failure()) {
                lines.push(Line::styled(failure.as_str(), red));
            }
        } else if let Some((_, port)) = &self.address {
            lines.push(Line::raw(WAIT_BROWSER));
            foot = Some(Line::styled(self.time_left(), muted));
            if self.return_field() {
                let [first, second, tunnel, _] = self.steps(*port);
                lines.extend([Line::raw(first), Line::raw(second), field("Paste return address", false)]);
                if self.can_submit_address() {
                    actions.push(("Enter", "Submit return address", Action::Submit));
                }
                if let Some((said, error)) = self.verdict(*port) {
                    lines.push(if error { Line::styled(said, red) } else { Line::raw(said) });
                }
                lines.extend([Line::raw(TUNNEL), Line::raw(tunnel)]);
            }
            actions.extend([("Ctrl+O", "Open sign-in page", Action::Open), ("Ctrl+C", "Copy sign-in link", Action::Copy)]);
            if !self.return_field() {
                actions.push(("R", OTHER_COMPUTER, Action::OtherComputer));
            }
        } else if self.preparing() {
            lines.push(Line::raw("Preparing sign-in…"));
        } else {
            lines.push(Line::raw(then));
            if let Some((label, action)) = self.begin_button() {
                actions.push(("Enter", label, action));
            }
            if !matches!(self.begin_button(), Some((_, Action::ApiKey))) {
                actions.push(("Ctrl+K", "Use an API key", Action::ApiKey));
            }
        }
        actions.push(("Esc", self.exit_label(), Action::Cancel));
        let (body_actions, edge_actions, edge_keys) = if self.first_member {
            (&actions[..], &actions[..0], Vec::new())
        } else {
            let mut keys: Vec<_> = actions.iter().map(|&(key, label, _)| (key, label)).collect();
            let start = key_lines::edge_start(&keys, available.width);
            keys.drain(..start);
            (&actions[..start], &actions[start..], keys)
        };
        let mut clicks = Vec::new();
        if !body_actions.is_empty() {
            lines.push(Line::default());
            if !self.first_member {
                lines.extend(foot.take());
            }
            let mut row = Line::default();
            for &(key, label, action) in body_actions {
                let hint = key_lines::key_hints(&[(key, label)]);
                if !row.spans.is_empty() {
                    if row.width() + 4 + hint.width() > usize::from(width) {
                        lines.push(std::mem::take(&mut row));
                    } else {
                        row.spans.push(Span::raw("    "));
                    }
                }
                clicks.push((lines.len(), row.width() as u16, hint.width() as u16, action));
                row.spans.extend(hint.spans);
            }
            lines.push(row);
        }
        lines.extend(foot);
        let lines: Vec<_> = lines
            .into_iter()
            .map(|line| {
                let text = line.to_string();
                let paragraph = Paragraph::new(line).wrap(Wrap { trim: false });
                let rows = paragraph.line_count(width) as u16;
                (text, paragraph, rows)
            })
            .collect();
        let height = available.height.min(border + lines.iter().map(|(_, _, rows)| rows).sum::<u16>());
        let area = Rect { y: available.y + (available.height - height) / 2, height, ..available };
        frame.render_widget(Clear, area);
        let inner = if self.first_member {
            area
        } else {
            let block = key_lines::window(self.title(), &edge_keys, area.width);
            let inner = block.inner(area);
            frame.render_widget(block, area);
            for (rect, &(_, _, action)) in key_lines::edge_hits(&edge_keys, area).into_iter().zip(edge_actions) {
                hit(rect, action);
            }
            inner
        };
        let mut y = inner.y;
        let mut displayed = selection::Displayed::default();
        for (i, (visible, p, rows)) in lines.into_iter().enumerate() {
            let height = rows.min(inner.bottom().saturating_sub(y));
            if height == 0 {
                break;
            }
            let rect = Rect { y, height, ..inner };
            frame.render_widget(p, rect);
            displayed.paragraph_line(&visible, rect, inner, frame.buffer_mut(), false);
            for &(_, x, width, action) in clicks.iter().filter(|(at, ..)| *at == i) {
                hit(Rect { x: rect.x + x, width: width.min(rect.width - x), ..rect }, action);
            }
            y += height;
        }
        selection.record(frame, inner, displayed);
    }
}
