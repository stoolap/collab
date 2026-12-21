use super::{selection, setup, setup_terminal};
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
            layout::{Alignment, Margin, Rect},
            style::{Color, Style},
            text::{Line, Span},
            widgets::{Block, Borders, Clear, Paragraph, Wrap},
        };
        const CANCEL: &str = " Cancel [Esc] ";
        const BEGIN: &str = " Sign in with ChatGPT [Enter] ";
        let has_field = self.address.is_some() || self.api_key;
        let intro = (!has_field && !self.preparing()).then(|| self.before(waiting));
        let available = if self.first_member {
            use setup::{BRAND_TEXT_WIDTH, brand_block_width};
            use setup_terminal::brand_column;
            let (text, controls) = if has_field {
                (0, usize::from(BRAND_TEXT_WIDTH))
            } else if let Some(intro) = &intro {
                let text = intro.iter().map(|line| Span::raw(line.as_str()).width()).max().unwrap_or(0);
                (text, BEGIN.len())
            } else {
                ("Preparing sign-in…".chars().count(), CANCEL.len())
            };
            let failure = self.failure.as_deref().map_or(0, |s| s.lines().map(|line| Span::raw(line).width()).max().unwrap_or(0));
            let width = brand_block_width(text.max(failure), controls);
            brand_column(frame.area(), width + 2).inner(Margin::new(0, 1))
        } else {
            frame.area().inner(Margin::new(2, 1))
        };
        // a failure's lines past its first add to the window: it ends in what to do
        let width = available.width.saturating_sub(2);
        let more = self.failure.as_deref().map_or(0, |f| Paragraph::new(f).wrap(Wrap { trim: false }).line_count(width).saturating_sub(1)) as u16;
        let height = available.height.min(if self.address.is_some() { 22 } else { 12 + more });
        let area = Rect { y: available.y + (available.height - height) / 2, height, ..available };
        if area.width < 4 || area.height < 4 {
            selection.hide();
            return;
        }
        let mut block = Block::default().borders(Borders::ALL).title(" Sign in · OpenAI ");
        if self.first_member {
            block = block.title_alignment(Alignment::Center);
        }
        let inner = block.inner(area);
        frame.render_widget(Clear, area);
        frame.render_widget(block, area);
        let mut y = inner.y;
        let mut displayed = selection::Displayed::default();
        let mut row = |text: Line<'_>, action: Option<Action>| {
            let centered = self.first_member && action.is_some();
            let hit_width = if centered { text.width().min(usize::from(inner.width)) as u16 } else { inner.width };
            let visible = text.to_string();
            let p = Paragraph::new(if centered { text.centered() } else { text }).wrap(Wrap { trim: false });
            let h = (p.line_count(inner.width) as u16).min(inner.bottom().saturating_sub(y));
            if h == 0 {
                return;
            }
            let rect = Rect { y, height: h, ..inner };
            frame.render_widget(p, rect);
            displayed.paragraph_line(&visible, rect, inner, frame.buffer_mut(), false);
            if let Some(a) = action {
                hit(Rect { x: rect.x + (rect.width - hit_width) / 2, width: hit_width, ..rect }, a);
            }
            y += h;
        };
        let link = Style::default().fg(Color::Cyan);
        let field = |placeholder: &str, submitted| {
            let bar = Style::default().bg(Color::DarkGray);
            let (text, count, style) = match self.shown() {
                Some((shown, count)) => (shown, count, bar.fg(Color::White)),
                None if submitted => (API_MASK.into(), String::new(), bar.fg(Color::White)),
                None => (placeholder.into(), String::new(), bar.fg(Color::Gray).add_modifier(ratatui::style::Modifier::ITALIC)),
            };
            if self.api_key && !self.first_member {
                return Line::from(vec![Span::styled(text, style), Span::raw(format!("  {count}"))]);
            }
            let suffix = if self.first_member && count.is_empty() { String::new() } else { format!("  {count}") };
            let width = (inner.width as usize).saturating_sub(suffix.chars().count() + 1);
            let width = if self.first_member { width } else { width.max(20) };
            Line::from(vec![Span::styled(format!(" {text:<width$}"), style), Span::raw(suffix)])
        };
        row(Line::styled(CANCEL, link), Some(Action::Cancel));
        row(Line::raw(""), None);
        if self.api_key {
            row(Line::raw(self.api_prompt()), None);
            row(field(API_INPUT, self.submitted), None);
            if self.submitted {
                row(Line::raw("Checking the API key…"), None);
            } else if self.can_save_key() {
                row(Line::styled(" Save API key [Enter] ", link), Some(Action::Submit));
            }
            if let Some(failure) = &self.failure {
                row(Line::styled(failure, Style::default().fg(Color::Red)), None);
            }
        } else if let Some((_, port)) = &self.address {
            let [first, second, tunnel, left] = self.steps(*port);
            row(Line::raw(first), None);
            row(Line::styled(" Open sign-in page [Ctrl+O] ", link), Some(Action::Open));
            row(Line::styled(" Copy sign-in link [Ctrl+C] ", link), Some(Action::Copy));
            if self.unopened {
                row(Line::styled(UNOPENED, Style::default().fg(Color::Red)), None);
            }
            row(Line::raw(""), None);
            row(Line::raw(second), None);
            row(field("Paste return address", false), None);
            if self.can_submit_address() {
                row(Line::styled(" Submit return address [Enter] ", link), Some(Action::Submit));
            }
            if let Some((said, error)) = self.verdict(*port) {
                row(if error { Line::styled(said, Style::default().fg(Color::Red)) } else { Line::raw(said) }, None);
            }
            row(Line::raw(""), None);
            row(Line::raw(TUNNEL), None);
            row(Line::raw(format!("  {tunnel}")), None);
            row(Line::styled(left, Style::default().fg(Color::DarkGray)), None);
        } else if self.preparing() {
            row(Line::raw("Preparing sign-in…"), None);
        } else {
            for line in intro.into_iter().flatten() {
                row(Line::raw(line), None);
            }
            row(Line::raw(""), None);
            row(Line::styled(BEGIN, link), Some(Action::Begin));
            row(Line::styled(" Use an API key [Ctrl+K] ", link), Some(Action::ApiKey));
            if let Some(failure) = &self.failure {
                row(Line::styled(failure, Style::default().fg(Color::Red)), None);
            }
        }
        selection.record(frame, inner, displayed);
    }
}
