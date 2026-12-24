use super::*;

impl TerminalApp {
    fn selection_key(&mut self, key: KeyEvent) -> bool {
        if key.code == KeyCode::Esc {
            return self.layout.overlay_selection.get_mut().marked()
                || self.layout.input_selection.get_mut().marked()
                || self.layout.stream_selection.get_mut().marked();
        }
        if selection::recopy(key)
            && let Some(text) = self
                .layout
                .overlay_selection
                .get_mut()
                .text()
                .or_else(|| self.layout.input_selection.get_mut().text())
                .or_else(|| self.layout.stream_selection.get_mut().text())
        {
            self.layout.selection_clipboard.push(text);
            return true;
        }
        false
    }
    pub(crate) fn handle_drawn(&mut self, ev: Ev) -> bool {
        if let Ev::Mouse(pointer) = ev {
            return !self.close_screen.confirming && self.terminal_pointer(pointer);
        }
        match self.local_event(ev) {
            Some(ev) => self.app.handle_drawn(ev),
            None => true,
        }
    }

    pub(crate) fn handle(&mut self, ev: Ev) {
        if let Some(ev) = self.local_event(ev) {
            self.app.handle(ev);
        }
    }

    fn local_event(&mut self, ev: Ev) -> Option<Ev> {
        if matches!(ev, Ev::Key(_) | Ev::Paste(_) | Ev::TerminalResize) || self.close_screen.confirming {
            self.layout.mouse.clear();
            let handled_selection = match ev {
                Ev::Key(k) if !self.tern && !self.close_screen.confirming => self.selection_key(k),
                _ => false,
            };
            self.layout.input_selection.get_mut().clear();
            self.layout.stream_selection.get_mut().clear();
            self.layout.overlay_selection.get_mut().clear();
            if handled_selection {
                self.terminal_hint = None;
                return None;
            }
        }
        match ev {
            Ev::Key(key) if self.terminal_shell_key(key) => {}
            Ev::Mouse(pointer) if !self.close_screen.confirming => {
                self.terminal_pointer(pointer);
            }
            Ev::Scroll(by) if !self.close_screen.confirming => self.scroll(by),
            #[cfg(test)]
            Ev::Click(x, y) if !self.close_screen.confirming => self.click(Position::new(x, y)),
            ev => return Some(ev),
        }
        None
    }

    fn scroll(&mut self, by: isize) {
        match by {
            by if self.other_endpoints.is_some() => {
                for _ in 0..by.unsigned_abs() {
                    self.key(KeyEvent::from(if by < 0 { KeyCode::Up } else { KeyCode::Down }));
                }
            }
            // the Work Tape over the screen takes the wheel, a lane a step
            by if self.tape => self.scroll_tape(by),
            by if self.terminal_question().is_some() => self.scroll_question(by * 3),
            // where a panel has a row picked the wheel moves it as ↑↓ do,
            // to that panel's own end, not another's (the Diff panel's
            // change did not scroll): 3 lines a step
            // in a change or a plan, a row in a list
            by if !self.tern
                && match self.panel {
                    Some((Panel::Diff | Panel::Plan, _)) => self.noting.is_none(),
                    Some((Panel::Members | Panel::Model(_) | Panel::Effort(_) | Panel::Rewind(_) | Panel::Sessions | Panel::MemberCommand, _)) => true,
                    Some((Panel::Inbox, _)) => self.reading.is_none(),
                    _ => false,
                } =>
            {
                let lines = if matches!(self.panel, Some((Panel::Diff | Panel::Plan, _))) { 3 } else { 1 };
                for _ in 0..by.unsigned_abs() * lines {
                    self.key(KeyEvent::from(if by < 0 { KeyCode::Up } else { KeyCode::Down }));
                }
            }
            by => match &mut self.app.panel {
                // a member's sheet counts up from its newest, as does a
                // conversation in My messages
                Some((open, scroll))
                    if !self.app.tern && (matches!(open, Panel::Member(_) | Panel::Steps) || (*open == Panel::Inbox && self.app.reading.is_some())) =>
                {
                    *scroll = scroll.saturating_add_signed(-by as i16 * 3).min(self.app.panel_end.get())
                }
                Some((_, scroll)) => *scroll = scroll.saturating_add_signed(by as i16 * 3).min(self.app.panel_end.get()),
                // an entry's box scrolls as its arrows do
                None if self.app.detail.is_some() => self.scroll_detail(by * 3),
                // the wheel moves the stream three rows a step, as a
                // terminal's scrollback; down at its end it goes on with
                // the selection, to the newest
                None => match self.lift.get() {
                    0 if by > 0 => {
                        self.layout.view.set(None);
                        self.select(by * 3)
                    }
                    lift => self.lift.set(lift.saturating_add_signed(-by * 3)),
                },
            },
        }
    }
}
impl TerminalApp {
    /// Help's groups, in two columns when `width` holds them. Divide the
    /// wrapped body between groups, not between rows of a group.
    pub(crate) fn keys_lines(&self, width: usize) -> Vec<Line<'static>> {
        let half = width / 2;
        let two = half >= 56;
        let column = if two { half - 2 } else { width };
        let head = |h: &str| Line::styled(h.to_owned(), Style::default().add_modifier(Modifier::BOLD));
        let key = Style::default().fg(Color::Cyan);
        let quiet = Style::default().add_modifier(Modifier::DIM);
        let rows = |label_width: usize, label: &str, what: &str, detail: &str| -> Vec<Line<'static>> {
            let label_width = if column > label_width + 16 && label.chars().count() <= label_width { label_width } else { 0 };
            let mut lines = Vec::new();
            if label_width == 0 {
                lines.extend(wrap(label, column).into_iter().map(|line| Line::styled(line, key)));
            }
            let indent = if label_width == 0 { 0 } else { label_width + 1 };
            for (words, style) in [(what, Style::default()), (detail, quiet)] {
                if words.is_empty() {
                    continue;
                }
                for wording in wrap(words, column - indent) {
                    let mut spans = Vec::new();
                    if indent != 0 {
                        let prefix = if lines.is_empty() { label } else { "" };
                        spans.push(Span::styled(format!("{prefix:<indent$}"), key));
                    }
                    spans.push(Span::styled(wording, style));
                    lines.push(Line::from(spans));
                }
            }
            lines
        };
        let mut blocks = Vec::<Vec<Line<'static>>>::new();
        let mut append = |heading: &str, section: &mut dyn Iterator<Item = Line<'static>>| {
            let mut block = if blocks.is_empty() { Vec::new() } else { vec![Line::default()] };
            block.push(head(heading));
            block.extend(section);
            blocks.push(block);
        };
        for (group, _, keys) in help::KEYS {
            let mut keys = keys.iter().flat_map(|(ids, what)| {
                let label = ids.iter().map(|id| keycap(id)).collect::<Vec<_>>().join(" ");
                rows(16, &label, what.short, what.detail)
            });
            append(group, &mut keys);
        }
        let mut terminal = std::iter::once(("Mouse", selection::HELP)).chain(TERM_KEYS.iter().copied()).flat_map(|(label, what)| rows(20, label, what, ""));
        append("In a terminal", &mut terminal);
        for (group, commands) in help_commands() {
            append(group, &mut commands.flat_map(|(label, what)| rows(25, label, what.short, what.detail)));
        }
        let prose = |text: &str| wrap(text, column).into_iter().map(Line::raw).collect();
        append(
            "Rules",
            &mut [
                prose("A rule refuses a member's tool call before it runs and tells the member why."),
                prose("One rule per line: the tool | text its call holds | what to tell it."),
                wrap("Bash | git stash pop | Never pop the shared stash", column).into_iter().map(|line| Line::styled(line, key)).collect(),
                rows(14, "rules file", &self.paths.data.join(crate::rules::FILE).display().to_string(), ""),
                rows(14, "always allowed", &self.paths.data.join(permissions::ALLOWED).display().to_string(), ""),
                prose("Ctrl+A adds to always allowed; delete a line to take it back."),
            ]
            .into_iter()
            .flatten(),
        );
        if !two {
            return blocks.into_iter().flatten().collect();
        }
        let split = help_split(blocks.iter().map(Vec::len));
        let mut right = blocks.split_off(split).into_iter().flatten().peekable();
        if right.peek().is_some_and(|line| line.spans.is_empty()) {
            right.next();
        }
        let mut left = blocks.into_iter().flatten();
        std::iter::from_fn(|| match (left.next(), right.next()) {
            (None, None) => None,
            (l, r) => {
                let mut line = l.unwrap_or_default();
                if let Some(r) = r {
                    line.spans.push(Span::raw(" ".repeat(half.saturating_sub(line.width()))));
                    line.spans.extend(r.spans);
                }
                Some(line)
            }
        })
        .collect()
    }
    /// A click on the terminal screen: the button drawn last under it
    /// does what tern's click on it does.
    #[cfg(test)]
    pub(crate) fn click(&mut self, at: Position) {
        if let Some(m) = self.hit_at(at) {
            self.click_target(m);
        }
    }

    pub(super) fn terminal_pointer(&mut self, pointer: Pointer) -> bool {
        if let PointerPhase::Scroll(by) = pointer.phase {
            let at = Position::new(pointer.column, pointer.row);
            if !self.terminal_shell_allowed() || !self.layout.shell.scroll(by, Some(at)) {
                self.handle(Ev::Scroll(by));
            }
            return true;
        }
        let event = pointer.to_terminal();
        if self.layout.mouse_revision != self.entry_revision {
            self.layout.mouse.clear();
            self.layout.mouse_revision = self.entry_revision;
        }
        if self.tern {
            self.layout.mouse.clear();
            return false;
        }
        let clear_notice = matches!(event.kind, MouseEventKind::Down(_)) && self.terminal_hint == Some(selection::SENT);
        if clear_notice {
            self.terminal_hint = None;
        }
        let clipboard = &mut self.layout.selection_clipboard;
        let overlay = self.layout.overlay_selection.get_mut();
        let input = self.layout.input_selection.get_mut();
        let stream = self.layout.stream_selection.get_mut();
        let base = if matches!(event.kind, MouseEventKind::Down(_)) && overlay.contains(Position::new(event.column, event.row)) {
            // A peek can cover just part of the stream. Only the topmost
            // region starts a selection at that press.
            let was_marked = input.marked() || stream.marked();
            input.clear();
            stream.clear();
            was_marked
        } else {
            input.mouse_with_copy(event, |text| clipboard.push(text)) | stream.mouse_with_copy(event, |text| clipboard.push(text))
        };
        let selected = clear_notice | base | overlay.mouse_with_copy(event, |text| clipboard.push(text));
        if matches!(self.panel, Some((Panel::MemberCommand, _))) {
            self.layout.mouse.clear();
            return selected;
        }
        let target = self.layout.mouse.update(event, self.layout.hits.borrow().iter().rev(), |m| {
            !matches!(
                m,
                tsp::Msg::Unfold(..)
                    | tsp::Msg::Goto(_)
                    | tsp::Msg::Pick(_)
                    | tsp::Msg::Read(_)
                    | tsp::Msg::DiffLine(..)
                    | tsp::Msg::PlanLine(_)
                    | tsp::Msg::ClosePanel
            )
        });
        if let Some(m) = target {
            self.click_target(m);
            return true;
        }
        selected
    }

    fn click_target(&mut self, m: tsp::Msg) {
        if matches!(self.panel, Some((Panel::MemberCommand, _))) {
            return;
        }
        match m {
            tsp::Msg::ClosePersonalShell(serial) => {
                if self.terminal_shell_allowed() {
                    self.layout.shell.dismiss(serial);
                }
                return;
            }
            tsp::Msg::StopPersonalShell(_) if !self.terminal_shell_allowed() => return,
            _ => {}
        }
        if let Some(name) = tsp::button(&m) {
            self.used(&name);
        }
        let fx = self.on_msg(m);
        if let Some(osc) = fx.copy {
            let mut out = io::stdout();
            let _ = out.write_all(osc.as_bytes());
            let _ = out.flush();
        }
        if let Some(i) = fx.reveal.and_then(|serial| self.entry_index(serial)) {
            self.sel = Some(i);
        }
    }
}
