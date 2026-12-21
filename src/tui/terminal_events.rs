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
    pub(super) fn handle_drawn(&mut self, ev: Ev) -> bool {
        if let Ev::Mouse(pointer) = ev {
            return !self.close_screen.confirming && self.terminal_pointer(pointer);
        }
        match self.local_event(ev) {
            Some(ev) => self.app.handle_drawn(ev),
            None => true,
        }
    }

    pub(super) fn handle(&mut self, ev: Ev) {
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
                    Some((Panel::Members | Panel::Model(_) | Panel::Effort(_) | Panel::Rewind(_) | Panel::MemberCommand, _)) => true,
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
