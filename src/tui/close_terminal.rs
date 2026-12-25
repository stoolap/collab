use super::*;
use crate::app::close_screen::*;
use key_lines::key_hints;
use ratatui::layout::Margin;

impl App {
    /// The question lies over the session, in the frame of its other windows.
    pub(crate) fn draw_close_question(&self, f: &mut Frame) {
        let available = f.area().inner(Margin::new(2, 1));
        if available.width < 4 || available.height < 4 {
            return;
        }
        let summary = self.close_summary();
        let mut lines = vec![
            Line::styled(QUESTION, Style::default().add_modifier(Modifier::BOLD)),
            Line::styled(summary.working_line(), Style::default().add_modifier(Modifier::DIM)),
            Line::default(),
        ];
        lines.extend(summary.usage.into_iter().map(Line::from));
        lines.extend([Line::default(), key_hints(&[("Ctrl+D", "Close Collab"), ("Esc", "Cancel")])]);
        let body = Paragraph::new(lines).wrap(Wrap { trim: false });
        let height = available.height.min(body.line_count(available.width - 2) as u16 + 2);
        let area = Rect { y: available.y + (available.height - height) / 2, height, ..available };
        // The whole rows: a cut time or diff mark beside the frame says nothing.
        f.render_widget(Clear, Rect { x: f.area().x, width: f.area().width, ..area });
        f.render_widget(body.block(Block::default().borders(Borders::ALL)), area);
    }
}

/// `incomplete`: a step still runs, so an exit now can lose work.
pub(crate) fn closing_lines(step: String, incomplete: bool) -> Vec<Line<'static>> {
    let [key, label] = FORCE_HINT;
    let mut lines = vec![
        Line::styled(CLOSING, Style::default().add_modifier(Modifier::BOLD)).centered(),
        Line::styled(step, Style::default().add_modifier(Modifier::DIM)).centered(),
        Line::default(),
        key_hints(&[(key, label)]).centered(),
    ];
    lines.extend(incomplete.then(|| Line::from(UNFINISHED_HINT).centered()));
    lines
}

pub(crate) fn closed_lines(problem: Option<Problem>, usage: Vec<String>) -> Vec<Line<'static>> {
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let muted = Style::default().add_modifier(Modifier::DIM);
    let Some(problem) = problem else {
        return std::iter::once(Line::styled(CLOSED, bold).centered()).chain(usage.into_iter().map(Line::from)).collect();
    };
    vec![
        Line::styled(PROBLEM_TITLE, bold).centered(),
        Line::default(),
        Line::styled(problem.title, bold.fg(Color::Red)),
        Line::from(problem.next),
        Line::styled(problem.detail, muted),
        Line::styled(problem.log, muted),
    ]
}

pub(crate) fn draw(f: &mut Frame, mut lines: Vec<Line<'static>>, lit: u32) {
    // Reserve the same height for progress and result. The mark stays in
    // place as its dots go out.
    const BODY_ROWS: usize = 8;
    lines.resize_with(BODY_ROWS.max(lines.len()), Line::default);
    f.render_widget(setup_terminal::branded_mark(lines, lit), f.area());
}
