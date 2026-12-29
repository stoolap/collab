use super::*;
use crate::app::help::deny_shortcut;
use crate::app::project_check::*;

impl App {
    pub(crate) fn draw_project_check(&self, f: &mut ratatui::Frame, area: ratatui::layout::Rect) {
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
        let width = (area.width - 2).min(setup_terminal::START_WIDTH);
        let area = Rect { x: area.x + (area.width - width - 2) / 2, width: width + 2, ..area };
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
            head.push(Line::styled("Project check was not updated", Style::default().fg(Color::Red).add_modifier(ratatui::style::Modifier::BOLD)));
            head.push(Line::styled(error, Style::default().fg(Color::Red)));
        }
        if check.work.is_some() {
            head.push(Line::raw("Saving…"));
        }
        let most = usize::from(area.height.saturating_sub(4));
        let head = Paragraph::new(head).wrap(Wrap { trim: false });
        let head_height = head.line_count(width).min(most) as u16;
        // under the command and dim: the rules are not the text to edit here
        let room = most - usize::from(head_height);
        let mut lines = Vec::new();
        let mut rules_height = 0;
        if let Some((path, rules)) = &check.evidence {
            lines.push(Line::raw(evidence_head(path)));
            lines.extend(rules.lines().take(CARD_RULES).map(Line::raw));
            // a line that fits is one row: only the others need the wrap
            let rows_of = |line: &Line| {
                if line.width() <= usize::from(width) { 1 } else { Paragraph::new(line.clone()).wrap(Wrap { trim: false }).line_count(width) }
            };
            rules_height = lines.iter().map(rows_of).sum();
            let all = rules.lines().count();
            // fewer rules on a low screen, which then says how many it left out
            while lines.len() > 1 && rules_height + usize::from(lines.len() <= all) > room {
                rules_height -= lines.pop().as_ref().map_or(0, rows_of);
            }
            let more = all + 1 - lines.len();
            if more > 0 {
                lines.push(Line::raw(format!("and {more} more")));
                rules_height += 1;
            }
        }
        let rules = Paragraph::new(lines).style(Style::default().add_modifier(ratatui::style::Modifier::DIM)).wrap(Wrap { trim: false });
        let rules_height = rules_height.min(room) as u16;
        let around = head_height + rules_height;
        let mut keys = Vec::new();
        if check.work.is_none() && check.editing {
            keys.push(("Ctrl+S", "Save check"));
            if check.proposed.is_some() {
                keys.push(("Ctrl+E", "Cancel edit"));
            }
            keys.push((deny_shortcut!("", ""), "Don't ask again"));
        } else if check.work.is_none() {
            keys.extend([("S", "Save check"), ("E", "Edit"), ("N", "Don't ask again")]);
        }
        keys.push(("Esc", "Cancel"));
        let foot = Paragraph::new(key_lines::key_hints(&keys)).wrap(Wrap { trim: false });
        let foot_height = foot.line_count(width).min(usize::from(area.height.saturating_sub(around + 3))) as u16;
        let command_height = rows.len().min(usize::from(area.height.saturating_sub(around + foot_height + 2))) as u16;
        let height = around + command_height + foot_height + 2;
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
        let under = Rect { y: body.bottom(), height: rules_height, ..inner };
        f.render_widget(rules, under);
        f.render_widget(foot, Rect { y: under.bottom(), height: foot_height, ..inner });
        if check.editing && command_height > 0 {
            f.set_cursor_position((
                body.x + x.min(usize::from(width - 1)) as u16,
                body.y + y.saturating_sub(scroll).min(usize::from(command_height - 1)) as u16,
            ));
        }
    }
}

#[test]
fn a_low_card_says_how_many_evidence_rules_it_leaves_out() {
    let mut app = App::offline(&["cedar"]);
    app.show_project_check("make test");
    app.project_check.evidence = Some(("/work/evidence".into(), "web/**: shot\nsrc/**: metric\ndocs/**: shot".into()));
    let draw = |height| {
        let buf = setup_terminal::capture_start(|f| app.draw_project_check(f, ratatui::layout::Rect { height, ..f.area() }));
        buffer_text(&buf, false)
    };
    let text = draw(30);
    assert!(text.contains("docs/**: shot") && !text.contains("more"), "{text}");
    let at = |part| text.find(part).unwrap_or_else(|| panic!("{part}: {text}"));
    assert!(at("make test") < at("Evidence rules") && at("docs/**") < at("Save check"), "{text}");
    let text = draw(11);
    assert!(text.contains("web/**: shot") && text.contains("and 2 more"), "{text}");
    for part in ["src/**", "docs/**"] {
        assert!(!text.contains(part), "{text}");
    }
    assert!(text.contains("make test") && text.contains("Save check"), "{text}");
}
