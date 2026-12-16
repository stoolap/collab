// Copyright 2026 Stoolap Contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use super::*;

#[derive(Clone, Copy)]
enum Action {
    Stop,
    Compact,
    Rewind,
}

pub(super) struct Pick {
    action: Action,
    // Keep these names in place until the picker closes. A change in the
    // live roster must not move Enter's target to another name or to @all.
    names: Vec<String>,
}

impl Action {
    fn accepts(self, a: &Agent) -> bool {
        !a.removed
            && match self {
                Self::Stop => matches!(a.status, Status::Working | Status::Asking),
                Self::Compact => !a.compacting && matches!(a.status, Status::Idle | Status::Working | Status::Asking),
                Self::Rewind => a.harness.features().rewind && !a.turns.is_empty(),
            }
    }

    fn empty(self) -> &'static str {
        match self {
            Self::Stop => "No members are working.",
            Self::Compact => "No members can compact a conversation.",
            Self::Rewind => "No members have messages they can rewind to.",
        }
    }
}

impl App {
    pub(super) fn open_member_command(&mut self, command: &str) -> bool {
        let action = match command {
            "/stop" => Action::Stop,
            "/compact" => Action::Compact,
            "/rewind" => Action::Rewind,
            "/model" => {
                self.panel = self.open_models();
                return true;
            }
            _ => return false,
        };
        let mut names: Vec<_> = self.agents.iter().filter(|a| action.accepts(a)).map(|a| a.name.clone()).collect();
        if names.is_empty() {
            self.info(action.empty().into());
        } else {
            if matches!(action, Action::Stop) {
                names.push("all".into());
            }
            self.member_command = Some(Pick { action, names });
            self.panel = Some((Panel::MemberCommand, 0));
        }
        true
    }

    pub(super) fn keeps_member_command(&self, draft: &str) -> bool {
        let (cmd, rest) = draft.split_once(' ').map_or((draft, ""), |(c, r)| (c, r.trim()));
        match cmd {
            "/stop" | "/compact" if !rest.is_empty() => {
                let mut mentioned = false;
                for_each_mention(rest, |_| mentioned = true);
                !mentioned && !(cmd == "/stop" && rest == "$")
            }
            "/stop" | "/model" | "/compact" | "/rewind" => self.tern && rest.is_empty(),
            "/kill" | "/effort" => rest.is_empty(),
            "/role" => rest.split_whitespace().nth(1).is_none(),
            "/btw" => {
                let mut words = rest.split_whitespace();
                let Some(name) = words.next() else { return true };
                words.next().is_none()
                    && agents::find(&self.agents, name.trim_start_matches('@')).is_none_or(|i| self.agents[i].removed || self.agents[i].side.is_empty())
            }
            _ => false,
        }
    }

    pub(super) fn member_command_key(&mut self, key: KeyEvent) -> bool {
        let Some((Panel::MemberCommand, at)) = self.panel else { return false };
        let Some(pick) = &self.member_command else { return false };
        if key.modifiers.is_empty() {
            match key.code {
                KeyCode::Up => self.panel = Some((Panel::MemberCommand, at.saturating_sub(1))),
                KeyCode::Down => self.panel = Some((Panel::MemberCommand, at.saturating_add(1).min(pick.names.len().saturating_sub(1) as u16))),
                KeyCode::Esc | KeyCode::Char('q') => {
                    self.panel = None;
                    self.member_command = None;
                }
                KeyCode::Enter if key.kind == KeyEventKind::Press => {
                    if let Some(pick) = self.member_command.take() {
                        self.panel = None;
                        if let Some(name) = pick.names.get(usize::from(at)) {
                            self.run_member_command(pick.action, name);
                        }
                    }
                }
                _ => {}
            }
        }
        true
    }

    fn run_member_command(&mut self, action: Action, name: &str) {
        if !self.agents.iter().any(|a| (name == "all" || a.name == name) && action.accepts(a)) {
            let text = match action {
                Action::Stop if name != "all" => format!("@{name} is not working. No member stopped."),
                Action::Stop => action.empty().into(),
                Action::Compact => format!("@{name} cannot compact its conversation now."),
                Action::Rewind => format!("@{name} has no messages it can rewind to."),
            };
            self.info(text);
            return;
        }
        let command = match action {
            Action::Stop => "/stop",
            Action::Compact => "/compact",
            Action::Rewind => "/rewind",
        };
        self.submit_text(&format!("{command} @{name}"), false);
    }

    pub(super) fn draw_member_command(&self, frame: &mut Frame, room: Rect, at: usize) {
        let Some(pick) = &self.member_command else { return };
        let (title, keys) = match pick.action {
            Action::Stop => ("Stop a member", "↑↓ pick · Enter stops · Esc closes"),
            Action::Compact => ("Compact a member's conversation", "↑↓ pick · Enter compacts · Esc closes"),
            Action::Rewind => ("Rewind a member", "↑↓ pick · Enter opens · Esc closes"),
        };
        let area = Rect { height: room.height.min((pick.names.len() + 3).min(u16::MAX as usize) as u16), ..room };
        let visible = usize::from(area.height.saturating_sub(3));
        let first = (at + 1).saturating_sub(visible);
        let mut lines: Vec<_> =
            pick.names.iter().enumerate().skip(first).take(visible).map(|(i, n)| Line::raw(format!("{} @{n}", if at == i { "❯" } else { " " }))).collect();
        lines.push(Line::raw(keys));
        frame.render_widget(Clear, area);
        frame.render_widget(Paragraph::new(lines).block(Block::default().borders(Borders::ALL).title(hint(title, area.width))), area);
    }
}
