use super::*;
use crate::app::close_screen::*;

impl Progress {
    pub(crate) fn terminal_lines(&self, visible: usize, title: &'static str, usage: Option<Vec<String>>, incomplete: bool) -> Vec<Line<'static>> {
        let mut lines = vec![Line::from(title).centered()];
        lines.extend(
            self.lines(visible)
                .map(|(line, pending)| Line::styled(line, if pending { Style::default().add_modifier(Modifier::DIM) } else { Style::default() })),
        );
        lines.extend(log_tail(usage, incomplete));
        lines
    }
}

impl App {
    pub(in crate::tui) fn draw_close_prompt(&self, f: &mut Frame) {
        let summary = self.close_summary();
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let mut lines = vec![Line::styled("Close Collab?", bold).centered(), summary.working_line().into()];
        lines.extend(summary.usage.into_iter().map(Line::from));
        lines.push(Line::default());
        lines.push(Line::from(vec![Span::styled("Ctrl+D", bold.fg(LOGO_BLUE)), "  Close    ".into(), Span::styled("Esc", bold), "  Back".into()]).centered());
        draw(f, lines, Dissolve::ALL, None);
    }
}
pub(crate) fn log_tail(usage: Option<Vec<String>>, incomplete: bool) -> impl Iterator<Item = Line<'static>> {
    let pending = usage.is_none();
    usage
        .into_iter()
        .flatten()
        .map(Line::from)
        .chain(pending.then(Line::default))
        .chain(pending.then(|| FORCE_HINT.into()))
        .chain((pending && incomplete).then(|| UNFINISHED_HINT.into()))
}

pub(crate) fn draw(f: &mut Frame, mut lines: Vec<Line<'static>>, lit: u32, stable_width: Option<u16>) {
    // Reserve the same height for confirmation and progress. The mark stays
    // in place as its dots go out.
    const BODY_ROWS: usize = 8;
    lines.resize_with(BODY_ROWS.max(lines.len()), Line::default);
    f.render_widget(setup_terminal::branded_mark(lines, lit, stable_width), f.area());
}
