use super::*;
use crate::app::help::deny_shortcut;
use crate::app::project_check::*;

impl App {
    pub(in crate::tui) fn draw_project_check(&self, f: &mut ratatui::Frame, area: ratatui::layout::Rect) {
        use ratatui::{
            layout::Rect,
            style::{Color, Style},
            text::Line,
            widgets::{Block, Borders, Clear, Paragraph, Wrap},
        };
        let check = &self.project_check;
        if area.width < 4 || area.height < 4 {
            return;
        }
        let width = area.width - 2;
        let (rows, (x, y)) = check.draft.layout(usize::from(width));
        let intro = self.check_intro();
        let mut head = vec![Line::raw(intro), Line::raw(TIMING)];
        if check.proposed.is_none() {
            head.push(Line::raw(EMPTY));
        }
        if check.draft.text() == "npm ci && npm test" {
            head.push(Line::raw(NPM));
        }
        if let Some(error) = &check.error {
            head.push(Line::styled(error, Style::default().fg(Color::Red)));
        }
        let head = Paragraph::new(head).wrap(Wrap { trim: false });
        let head_height = head.line_count(width).min(usize::from(area.height.saturating_sub(4))) as u16;
        let actions = if check.work.is_some() {
            "Saving… · Esc closes"
        } else if check.editing && check.proposed.is_some() {
            deny_shortcut!("Ctrl+S save · Ctrl+E cancel edit · ", " don't ask · Esc closes")
        } else if check.editing {
            deny_shortcut!("Ctrl+S save · ", " don't ask · Esc closes")
        } else {
            "s Save check · e Edit · n Don't ask again · Esc closes"
        };
        let foot = Paragraph::new(actions).wrap(Wrap { trim: false });
        let foot_height = foot.line_count(width).min(usize::from(area.height.saturating_sub(head_height + 3))) as u16;
        let command_height = rows.len().min(usize::from(area.height.saturating_sub(head_height + foot_height + 2))) as u16;
        let height = head_height + command_height + foot_height + 2;
        let area = Rect { y: area.bottom() - height, height, ..area };
        f.render_widget(Clear, area);
        f.render_widget(Block::default().borders(Borders::ALL).title(" Project check "), area);
        let inner = Rect { x: area.x + 1, y: area.y + 1, width, height: head_height };
        f.render_widget(head, inner);
        let body = Rect { y: inner.bottom(), height: command_height, ..inner };
        let end = rows.len().saturating_sub(usize::from(command_height));
        let scroll = if check.editing { y.saturating_sub(usize::from(command_height).saturating_sub(1)) } else { usize::from(check.scroll) }.min(end);
        let rows: Vec<_> = rows
            .into_iter()
            .skip(scroll)
            .take(usize::from(command_height))
            .map(|s| Line::raw(s.chars().filter(|c| !c.is_control()).collect::<String>()))
            .collect();
        f.render_widget(Paragraph::new(rows).style(Style::default().fg(Color::Cyan)), body);
        f.render_widget(foot, Rect { y: body.bottom(), height: foot_height, ..inner });
        if check.editing && command_height > 0 {
            f.set_cursor_position((
                body.x + x.min(usize::from(width - 1)) as u16,
                body.y + y.saturating_sub(scroll).min(usize::from(command_height - 1)) as u16,
            ));
        }
    }
}
