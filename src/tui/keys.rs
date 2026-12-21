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

//! Keys, clicks and the wheel, the shortcuts, and the composer's completion.

use super::decision::Decision;
use super::*;

mod panels;

impl App {
    pub(super) fn key(&mut self, k: KeyEvent) {
        self.key_at(k, Instant::now());
    }

    pub(super) fn plan_decision(&self) -> Option<Decision> {
        let (i, _) = self.plan.as_ref()?;
        self.plan_waiting(*i).then(|| Decision::Plan(self.entries[*i].post))
    }

    fn plan_key(&mut self, ok: bool, now: Instant) {
        if self.plan_decision().is_some_and(|decision| self.decision_is_ready(decision, now)) {
            self.plan_verdict(ok);
        }
    }

    pub(super) fn key_at(&mut self, k: KeyEvent, now: Instant) {
        self.terminal_hint = None;
        self.handle_key(k, now);
        self.settle_review_navigation();
        self.refresh_review_draft();
    }

    fn handle_key(&mut self, k: KeyEvent, now: Instant) {
        let canceled_check = k.code == KeyCode::Esc && self.has_tool_check();
        if canceled_check {
            self.cancel_model_choice(None);
        }
        if let Some(window) = &mut self.other_endpoints {
            if window.key(k) {
                self.other_endpoints = None;
            }
            return;
        }
        if let Some(group) = &mut self.sign_in {
            if let Some(action) = group.window.key(k)
                && let Some(copy) = self.on_msg(tsp::Msg::SignInAction(action)).copy
            {
                let mut out = io::stdout();
                let _ = out.write_all(copy.as_bytes());
                let _ = out.flush();
            }
            return;
        }
        if self.close_key(k) || self.member_command_key(k) || self.question_key(k, now) {
            return;
        }
        if k.code == KeyCode::Esc && self.web_tasks_back() {
            return;
        }
        if self.check_key(k) {
            return;
        }
        if k.code == KeyCode::Esc && self.task_verdict_open() {
            return self.close_review_panel();
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        // Ctrl+D leaves, as a shell's end of input: only with nothing being
        // written, so a slip loses no message; Ctrl+C no longer
        // does, so a copy's habit does not stop the group
        if ctrl && k.code == KeyCode::Char('d') {
            if self.input.is_empty() {
                self.ask_to_close();
            }
            return;
        }
        if self.tape_key(k) || self.inbox_key(k, ctrl) || self.review_panel_key(k, ctrl, now) || self.other_panel_key(k, ctrl) {
            return;
        }
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        // with the stream lifted or an entry picked, Esc returns it to its
        // end, as its last row says, and denies or puts off nothing
        if k.code == KeyCode::Esc && (self.sel.is_some() || self.lift.get() != 0) {
            return self.key_rest(k, now);
        }
        if !ctrl
            && !alt
            && self.panel.is_none()
            && self.searching.is_none()
            && !self.tern
            && self.input.is_empty()
            && (self.permission_key(k, now) || self.poll_key(k, now))
        {
            return;
        }
        let copy_key = ctrl && k.code == KeyCode::Char('c');
        // Esc that did nothing else can explain how to stop a member.
        let bare_escape = k.code == KeyCode::Esc && !canceled_check && self.input.is_empty() && self.pasted.is_empty();
        if (copy_key || bare_escape) && !self.tern && self.panel.is_none() && self.detail.is_none() && self.searching.is_none() && !self.card() {
            let working = self.agents.iter().any(|a| !a.removed && matches!(a.status, Status::Working | Status::Asking));
            if copy_key || working {
                self.terminal_hint = Some(match (working, self.input.is_empty()) {
                    (true, true) => "Use /stop to stop members. Press Ctrl+D to exit.",
                    (true, false) => "Use /stop to stop members. Clear the draft, then press Ctrl+D to exit.",
                    (false, true) => "Press Ctrl+D to exit.",
                    (false, false) => "Clear the draft, then press Ctrl+D to exit.",
                });
            }
        }
        self.key_rest(k, now)
    }

    fn permission_key(&mut self, k: KeyEvent, now: Instant) -> bool {
        // a member's permission ask takes them first, as Claude Code's,
        // with nothing written: ↑↓ or 1–3 move its ❯, Enter
        // answers with it, Esc denies; a number does not answer, so a
        // message begun "1." as the ask comes allows nothing
        if let Some(&ix) = self.asks.front() {
            let serial = self.entries[ix].serial;
            let at = if self.navigation.ask_at.0 == serial { self.navigation.ask_at.1 } else { 0 };
            let answers = self.answers();
            let n = answers.len();
            let decision = Decision::Ask(serial);
            if match k.code {
                KeyCode::Up | KeyCode::Down | KeyCode::Char('1'..='3') => !self.decision_is_shown(decision),
                KeyCode::Enter | KeyCode::Esc => !self.decision_is_ready(decision, now),
                _ => false,
            } {
                return true;
            }
            match k.code {
                KeyCode::Up => self.navigation.ask_at = (serial, (at + n - 1) % n),
                KeyCode::Down => self.navigation.ask_at = (serial, (at + 1) % n),
                KeyCode::Char(c @ '1'..='3') if ((c as u8 - b'1') as usize) < n => self.navigation.ask_at = (serial, (c as u8 - b'1') as usize),
                KeyCode::Enter => self.answer(answers[at].1, answers[at].2),
                KeyCode::Esc => self.answer(false, false),
                _ => return false,
            }
            return true;
        }
        false
    }

    fn poll_key(&mut self, k: KeyEvent, now: Instant) -> bool {
        // a poll not voted on takes the keys as Claude Code's question
        // does, with nothing written: ↑↓ move its ❯,
        // Enter or 1–n votes at once, ←→ go to the other polls, Esc puts
        // it off; None of these first takes its why in its row; under an
        // ask the keys it leaves start a message
        if self.asks.is_empty()
            && let Some((id, .., options, tabs)) = self.ballot()
        {
            let n = options.len();
            let at = if self.poll_at.0 == id { self.poll_at.1.min(n - 1) } else { 0 };
            let decision = Decision::Poll(id);
            if match k.code {
                KeyCode::Up | KeyCode::Down | KeyCode::Left | KeyCode::Right => !self.decision_is_shown(decision),
                KeyCode::Enter | KeyCode::Esc | KeyCode::Char('0'..='9') => !self.decision_is_ready(decision, now),
                _ => false,
            } {
                return true;
            }
            if let Some((w, mut why)) = self.navigation.poll_why.take()
                && w == id
            {
                match k.code {
                    KeyCode::Char(c) => why.push(c),
                    KeyCode::Backspace if why.pop().is_none() => return true,
                    KeyCode::Enter if !why.trim().is_empty() => {
                        self.vote_now(id, at + 1, why.trim());
                        return true;
                    }
                    KeyCode::Esc | KeyCode::Up | KeyCode::Down => return true,
                    _ => {}
                }
                self.navigation.poll_why = Some((w, why));
                return true;
            }
            match k.code {
                KeyCode::Up => self.poll_at = (id, (at + n - 1) % n),
                KeyCode::Down => self.poll_at = (id, (at + 1) % n),
                KeyCode::Left | KeyCode::Right if tabs.len() > 1 => {
                    let i = tabs.iter().position(|&t| t == id).unwrap_or(0);
                    let next = if k.code == KeyCode::Left { (i + tabs.len() - 1) % tabs.len() } else { (i + 1) % tabs.len() };
                    self.put_off.remove(&tabs[next]);
                    self.poll_at = (tabs[next], 0);
                }
                KeyCode::Enter => self.poll_pick(id, at + 1),
                KeyCode::Esc => _ = self.put_off.insert(id),
                KeyCode::Char(c) => {
                    if let Some(d) = c.to_digit(10).map(|d| d as usize).filter(|d| (1..=n).contains(d)) {
                        self.poll_pick(id, d);
                    }
                }
                _ => return false,
            }
            return true;
        }
        false
    }

    /// The keys past the poll's: the composer's and the screen's.
    fn key_rest(&mut self, k: KeyEvent, now: Instant) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        // while Ctrl+R searches, the message line is its query: Esc gives
        // the draft back, an Enter that finds nothing sends nothing
        if self.searching.is_some() {
            match k.code {
                KeyCode::Esc => return self.input.set(self.searching.take().unwrap_or_default()),
                KeyCode::Enter | KeyCode::Tab if self.list().is_empty() => return,
                _ => {}
            }
        }
        // while a / or @ list shows: ↑↓ pick, Tab or Enter completes
        let listed = self.list().len();
        if listed > 0 && !ctrl && !alt {
            match k.code {
                KeyCode::Up => return self.pick = (self.pick.min(listed - 1) + listed - 1) % listed,
                KeyCode::Down => return self.pick = (self.pick.min(listed - 1) + 1) % listed,
                KeyCode::Tab | KeyCode::Enter if self.complete(k.code == KeyCode::Enter) => return,
                _ => {}
            }
        }
        self.pick = 0;
        // Tab, or → at the end, takes the rest of a message sent before
        if matches!(k.code, KeyCode::Tab | KeyCode::Right)
            && !ctrl
            && !alt
            && let Some(rest) = self.history_ghost()
        {
            let text = format!("{}{rest}", self.input.text());
            return self.input.set(text);
        }
        // Tab takes the newest suggestion, or only the reply recipient's.
        // A key already in flight may arrive as the deadline passes.
        if k.code == KeyCode::Tab && self.input.is_empty() && !self.ghosts.is_empty() {
            let now = Instant::now();
            if let Some(e) = self.replying() {
                if let Some((i, body)) = self.ghosts.iter().enumerate().find_map(|(i, g)| (g.expires > now).then_some((i, g.for_member(&e.who)?))) {
                    let body = body.to_owned();
                    self.ghosts.remove(i);
                    return self.input.set(body);
                }
            } else if self.ghosts.last().is_some_and(|g| g.expires > now)
                && let Some(g) = self.ghosts.pop()
            {
                return self.input.set(g.text);
            }
        }
        match k.code {
            // while something is written, permission requests take Ctrl keys
            // only, so typing never answers one
            KeyCode::Char(c @ ('y' | 'a' | 'n')) if ctrl => {
                if self.ask_serial().is_some_and(|id| self.decision_is_ready(Decision::Ask(id), now)) {
                    self.answer(c != 'n', c == 'a');
                }
            }
            // some terminals send Ctrl+H for Backspace
            // a reference ("pr://1364") goes whole
            KeyCode::Backspace | KeyCode::Char('h') if k.code == KeyCode::Backspace || ctrl => match refs::token_at(self.input.text(), self.input.cursor()) {
                Some((s, e)) => {
                    let (s, e) = (self.input.text()[..s].encode_utf16().count(), self.input.text()[..e].encode_utf16().count());
                    self.input.edit(s, e, "", s);
                }
                None => self.input.backspace(),
            },
            KeyCode::Delete => self.input.delete(),
            KeyCode::Left => self.input.left(),
            KeyCode::Right => self.input.right(),
            KeyCode::Home => self.input.home(),
            KeyCode::End => self.input.end(),
            KeyCode::Char('e') if ctrl => self.input.end(),
            KeyCode::Char('w') if ctrl => self.input.delete_word(),
            KeyCode::Char('u') if ctrl => self.input.delete_to_home(),
            KeyCode::Char('j') if ctrl => self.input.insert('\n'),
            KeyCode::Enter if alt || k.modifiers.contains(KeyModifiers::SHIFT) => self.input.insert('\n'),
            KeyCode::Char('g') if ctrl => self.next_mention(),
            KeyCode::Char('r') if ctrl && self.searching.is_none() => {
                self.searching = Some(self.input.text().to_owned());
                self.input.clear();
            }
            KeyCode::Char('t') if ctrl => self.panel = Some((Panel::Tasks, 0)),
            KeyCode::Char('o') if ctrl => self.panel = self.open_models(),
            KeyCode::Char('f') if ctrl => {
                self.filter = match self.filter {
                    Filter::All => Filter::Group,
                    Filter::Group if !self.agents.is_empty() => Filter::Agent(0),
                    Filter::Agent(i) if i + 1 < self.agents.len() => Filter::Agent(i + 1),
                    _ => Filter::All,
                };
                self.sel = None;
            }
            KeyCode::Char(c) if !ctrl => self.input.insert(c),
            // a pick in the composer votes, the why after it if any
            KeyCode::Enter if !self.tern && self.voting().is_some() && self.cast() => {}
            KeyCode::Enter if !self.input.is_empty() => self.submit_input(true),
            KeyCode::Enter => {
                // a done notice waiting on a review opens its change
                // and a plan post, its rows to note
                if let Some(s) = self.sel {
                    match self.review_of(&self.entries[s]).map(|r| r.id).filter(|_| !self.tern) {
                        Some(id) => {
                            self.open_diff(id);
                            self.sel = None;
                        }
                        // or the notice that one waits for the person
                        None if !self.tern
                            && let Some(p) = Some(s).filter(|&s| is_plan(&self.entries[s])).or_else(|| self.approval_plan(&self.entries[s])) =>
                        {
                            self.open_plan(p);
                            self.sel = None;
                        }
                        None => self.detail = Some((s, 0)),
                    }
                }
            }
            KeyCode::Esc => {
                // lifted or with an entry picked, it returns the stream to
                // its end, as the stream's last row says, and keeps what is
                // written
                let picked = self.sel.take().is_some();
                if self.lift.replace(0) == 0 && !picked && !(self.tern && self.clear_address(None)) {
                    if self.tern && k.modifiers.is_empty() && self.panel.is_none() && self.input.is_empty() && self.pasted.is_empty() {
                        self.filter = Filter::All;
                    } else {
                        self.input.clear();
                        self.pasted.clear();
                    }
                }
            }
            // in a draft of several lines they move the caret, past its
            // first or last line they pick in the stream, as tern's own
            // editor does
            KeyCode::Up if !self.tern && self.sel.is_none() && self.input.up() => {}
            KeyCode::Down if !self.tern && self.sel.is_none() && self.input.down() => {}
            KeyCode::Up => self.select(-1),
            KeyCode::Down => self.select(1),
            KeyCode::PageUp => self.select(-10),
            KeyCode::PageDown => self.select(10),
            // to see what a terminal sends for a key collab does not know
            _ => crate::log!("key not handled: {k:?}"),
        }
    }

    pub(super) fn submit_input(&mut self, reply_in_inbox: bool) {
        self.submit_input_to(reply_in_inbox, self.watched().map(str::to_owned));
    }

    /// The member a draft that names no one goes to: the one whose stream
    /// shows, unless a reply is written.
    pub(super) fn watched(&self) -> Option<&str> {
        let Filter::Agent(i) = self.filter else { return None };
        self.replying().is_none().then_some(self.agents[i].name.as_str())
    }

    /// Sends the draft; one that names no one goes to `watched`, the member
    /// watched when it was sent.
    pub(super) fn submit_input_to(&mut self, reply_in_inbox: bool, watched: Option<String>) {
        if self.task_verdict_open() {
            return self.finish_task_verdict();
        }
        let input = self.input.text().trim();
        if input == "/review" || input.starts_with("/review ") {
            return self.submit_review_draft();
        }
        if input.starts_with('/') {
            use super::skill_commands::Submission;
            let draft = self.input.text().to_owned();
            match self.submit_skill(&draft, watched.as_deref(), reply_in_inbox) {
                Some(Submission::Sent) => {
                    self.input.take();
                    self.pasted.clear();
                    self.sel = None;
                    if !self.tern {
                        self.unread.clear();
                    }
                    return;
                }
                Some(Submission::Replace(text)) => {
                    self.input.set(text);
                    return;
                }
                Some(Submission::Keep) => return,
                None => (),
            }
        }
        let input = self.input.text().trim();
        if self.keeps_member_command(input) {
            let input = input.to_owned();
            return self.submit_text(&input, reply_in_inbox);
        }
        // An emoticon last, with no space after it, is an emoji too.
        self.input.emoji_word();
        let draft = self.input.take();
        let mut text = self.prepare_input(&draft);
        if let Some(addressed) = watched.and_then(|name| self.address_to(&name, &text)) {
            text = addressed;
        }
        self.pasted.clear();
        self.submit_text(text.trim(), reply_in_inbox);
        self.sel = None;
        // Tern My messages keeps each message unread until it is opened there.
        if !self.tern {
            self.unread.clear();
        }
    }

    pub(super) fn prepare_input(&self, text: &str) -> String {
        // Wrap attachments before putting back any previously marked paste.
        refs::written(&self.unmarked(attachments(text)))
    }

    pub(super) fn mark_image(&mut self, path: &str) -> String {
        let name = Path::new(path).file_name().map_or_else(|| path.into(), |name| name.to_string_lossy());
        let mut mark = format!("[image {name}]");
        let mut n = 2;
        while self.input.text().contains(&mark) || self.pasted.iter().any(|(used, _)| *used == mark) {
            mark = format!("[image {name} #{n}]");
            n += 1;
        }
        self.pasted.push((mark.clone(), format!("[image: {path} (open it with Read)]")));
        mark
    }

    /// The post what is written answers: in the conversation read in My
    /// messages, its newest not the person's.
    pub(super) fn replying(&self) -> Option<&Entry> {
        if !matches!(self.panel, Some((Panel::Inbox, _))) {
            return None;
        }
        let i = self.reading.filter(|&i| i < self.entries.len())?;
        if let Some(question) = self.surface.task_wait_reply
            && let Some(e) = self.entries.iter().rev().find(|e| e.post == question)
        {
            return Some(e);
        }
        let newest = self.thread(i).into_iter().rev().find(|&j| self.entries[j].kind != Kind::Mine);
        self.entries.get(newest.unwrap_or(i)).filter(|e| e.post > 0)
    }

    pub(super) fn visible(&self, e: &Entry) -> bool {
        // a request shows above the message line until answered, and its
        // tool call is already in the stream
        // and a subagent's step is in its sheet
        if e.inbox_only || matches!(e.kind, Kind::Ask(_)) || !e.under.is_empty() || e.attempt == AttemptLine::Discarded {
            return false;
        }
        match self.filter {
            Filter::All => !e.hidden,
            Filter::Group => matches!(e.kind, Kind::Mine | Kind::Post { .. } | Kind::Notice),
            Filter::Agent(i) => e.agent == Some(i) || e.who == self.agents[i].name || e.to.contains(&i),
        }
    }

    /// The members a message of the person's goes to, as the hub reads it:
    /// the members it names outside quotes and code, or every one when it
    /// names none of them or @all.
    pub(super) fn addressed(&self, body: &str) -> Vec<usize> {
        let mut named = Vec::new();
        crate::runtime::hub::for_each_addressed(body, |n| named.push(n.to_owned()));
        let member = |n: &String| n == "all" || self.agents.iter().any(|a| !a.removed && a.name == *n);
        let all = !named.iter().any(member) || named.iter().any(|n| n == "all");
        self.agents.iter().enumerate().filter(|(_, a)| !a.removed && (all || named.contains(&a.name))).map(|(i, _)| i).collect()
    }

    /// The draft as it is sent: while one member's stream shows, a message
    /// that names no one goes to that member. A reply goes as written.
    pub(super) fn addressed_draft(&self, text: &str) -> Option<String> {
        self.address_to(self.watched()?, text)
    }

    /// `text` addressed to `name` when it names no member nor @all outside
    /// quotes and code, `!` cutting in on it. A command and a shell line go
    /// as written.
    pub(super) fn address_to(&self, name: &str, text: &str) -> Option<String> {
        let text = text.trim();
        if text.is_empty() || text.starts_with('/') || text.starts_with('$') {
            return None;
        }
        let mut named = false;
        crate::runtime::hub::for_each_addressed(text, |n| named |= n == "all" || self.agents.iter().any(|a| !a.removed && a.name == n));
        if named {
            return None;
        }
        Some(match text.strip_prefix('!') {
            Some(rest) => format!("!@{name} {}", rest.trim_start()),
            None => format!("@{name} {text}"),
        })
    }

    pub(super) fn select(&mut self, by: isize) {
        let shown: Vec<usize> = (0..self.entries.len()).filter(|&i| self.visible(&self.entries[i])).collect();
        if shown.is_empty() {
            return;
        }
        let at = match self.sel.and_then(|s| shown.iter().position(|&i| i == s)) {
            Some(p) => p as isize + by,
            None if by < 0 => shown.len() as isize + by,
            None => return,
        };
        self.sel = if at >= shown.len() as isize { None } else { Some(shown[at.max(0) as usize]) };
        self.unread.retain(|&i| Some(i) != self.sel);
        // the view goes with the selection, not where the wheel left it
        self.lift.set(0);
    }

    /// Selects the oldest post that mentions the user and is not read yet.
    pub(super) fn next_mention(&mut self) {
        if self.unread.is_empty() {
            return;
        }
        let ix = self.unread.remove(0);
        if !self.visible(&self.entries[ix]) {
            self.filter = Filter::All;
        }
        self.sel = Some(ix);
    }

    /// The text with each paste's mark put back as what it stands for.
    pub(super) fn unmarked(&self, mut text: String) -> String {
        for (mark, full) in &self.pasted {
            // One image mark stands for one paste, not for copies typed in the draft.
            text = if mark.starts_with("[image ") { text.replacen(mark, full, 1) } else { text.replace(mark, full) };
        }
        text
    }

    /// Help's groups, in two columns when `width` holds them. Divide the
    /// wrapped body between groups, not between rows of a group.
    pub(super) fn keys_lines(&self, width: usize) -> Vec<Line<'static>> {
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
}

impl TerminalApp {
    /// A click on the terminal screen: the button drawn last under it
    /// does what tern's click on it does.
    #[cfg(test)]
    pub(super) fn click(&mut self, at: Position) {
        if let Some(m) = self.hit_at(at) {
            self.click_target(m);
        }
    }

    pub(super) fn terminal_pointer(&mut self, pointer: Pointer) -> bool {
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

impl App {
    /// Who the message being written goes to, as the rule above it says:
    /// none for a command.
    pub(super) fn recipients(&self) -> Option<String> {
        // what is sent: the pastes in the draft put back, then the watched
        // member's address. It runs each frame: the attachments' wrapping,
        // which reads the disk and names no one, is left to the send.
        let draft = self.input.text().trim();
        let pasted = self.pasted.iter().any(|(mark, _)| draft.contains(mark.as_str())).then(|| self.unmarked(draft.to_owned()));
        let prepared = pasted.as_deref().map_or(draft, str::trim);
        let watched = self.addressed_draft(prepared);
        let text = watched.as_deref().unwrap_or(prepared);
        if text.starts_with('/') {
            return None;
        }
        let (urgent, body) = match text.strip_prefix('!') {
            Some(b) => (true, b),
            None => (false, text),
        };
        let mut named = Vec::new();
        crate::runtime::hub::for_each_addressed(body, |n| named.push(n.to_owned()));
        let verb = if urgent && !named.is_empty() { "interrupts" } else { "→" };
        if named.is_empty() || named.iter().any(|n| n == "all") {
            return Some(format!("{verb} everyone"));
        }
        let members: Vec<String> = named.iter().filter(|n| self.agents.iter().any(|a| !a.removed && a.name == **n)).map(|n| format!("@{n}")).collect();
        Some(if members.is_empty() { format!("→ no one: no member is named @{}", named[0]) } else { format!("{verb} {}", members.join(" ")) })
    }

    /// The members (and `@all`) whose name starts with the `@name` the
    /// cursor ends, with what each is doing: ↑↓ pick one for Tab or Enter.
    pub(super) fn mentions(&self) -> Vec<(String, String)> {
        let w = self.input.word();
        let Some(typed) = w.strip_prefix('@').or_else(|| w.strip_prefix("!@")) else { return Vec::new() };
        let mut out: Vec<(String, String)> =
            self.agents.iter().filter(|a| !a.removed && a.name.starts_with(typed)).map(|a| (format!("@{}", a.name), activity(a))).collect();
        if "all".starts_with(typed) {
            out.push(("@all".into(), "everyone".into()));
        }
        out
    }

    /// Has gh read the CI run `args` name after `after`, for the background
    /// shell `r` that waits on it.
    pub(super) fn read_run(&self, r: String, args: Vec<String>, after: Duration) {
        self.read_run_with(r, args, after, "gh".into());
    }

    pub(super) fn read_run_with(&self, r: String, args: Vec<String>, after: Duration, gh: std::ffi::OsString) {
        let Some(tx) = self.tx.clone() else { return };
        let root = self.paths.root.clone();
        let _ = self.event_workers.after("run", after, move |stop| {
            let out = crate::harness::provider::external_output(std::process::Command::new(gh).args(&args).current_dir(root), &stop, refs::READ_LIMIT);
            let jobs = out.ok().and_then(|o| String::from_utf8(o).ok()).and_then(|o| ci::read(&o));
            let _ = tx.send(Ev::Run(r, args, jobs));
        });
    }

    /// What `#word` offers: the board's tasks, the repository's pull
    /// requests and issues, the recent messages. The first `#` starts gh's
    /// read in the background; its list joins once read.
    fn hashes(&self) -> Vec<(String, String)> {
        let Some(typed) = self.input.word().strip_prefix('#') else { return Vec::new() };
        self.read_refs();
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let messages: Vec<(i64, String, String)> = self
            .entries
            .iter()
            .rev()
            .filter(|e| e.post > 0 && matches!(e.kind, Kind::Post { .. } | Kind::Mine))
            .take(50)
            .map(|e| (e.post, e.who.clone(), e.first_line().to_owned()))
            .collect();
        let now = chrono::Utc::now().timestamp();
        refs::items(typed, self.after_re(), &refs::board_tasks(&board), &self.gh_refs.borrow().refs, &messages, now)
    }

    /// Starts gh's read of the pull requests and issues in the background,
    /// unless it is fresh or under way.
    fn read_refs(&self) {
        if let Some(tx) = &self.tx
            && self.gh_refs.borrow().wants_read()
        {
            self.gh_refs.borrow_mut().reading = true;
            let (tx, root) = (tx.clone(), self.paths.root.clone());
            if self
                .event_workers
                .spawn("refs", move |stop| {
                    let _ = tx.send(Ev::Refs(refs::read(&root, &stop)));
                })
                .is_err()
            {
                self.gh_refs.borrow_mut().reading = false;
            }
        }
    }

    /// Whether "re " comes just before the word being written: "re #" is
    /// a reply, to a message nearly always.
    fn after_re(&self) -> bool {
        let before = &self.input.text()[..self.input.cursor() - self.input.word().len()];
        before.to_lowercase().strip_suffix("re ").is_some_and(|b| b.is_empty() || b.ends_with(char::is_whitespace))
    }

    /// The rest of the newest message the person sent that starts with what
    /// is typed (omp's predict), while the caret is at its end and nothing
    /// else offers a completion.
    pub(super) fn history_ghost(&self) -> Option<&str> {
        let typed = self.input.text();
        if typed.is_empty() || self.input.cursor() < typed.len() || self.input.all() || self.searching.is_some() || self.replying().is_some() {
            return None;
        }
        if !self.list().is_empty() {
            return None;
        }
        self.sent.iter().rev().find(|s| s.len() > typed.len() && s.starts_with(typed)).map(|s| &s[typed.len()..])
    }

    /// The list above the message line: the commands, else the members,
    /// else what `#` offers.
    pub(super) fn list(&self) -> Vec<(String, String)> {
        if self.searching.is_some() {
            return self.found().into_iter().map(|i| self.history_item(i)).collect();
        }
        // a pull request or issue written out, not picked, gets its state's colour too
        if refs::on_github(self.input.text()) {
            self.read_refs();
        }
        let mut commands: Vec<_> = self.commands().into_iter().map(|(c, w)| (c.to_owned(), w.to_owned())).collect();
        if let Some(prefix) = self.input.text().strip_prefix('/').filter(|s| !s.contains(char::is_whitespace)) {
            commands.extend(self.skill_choices(prefix));
        }
        if commands.is_empty() {
            let mentions = self.mentions();
            return if mentions.is_empty() { self.hashes() } else { mentions };
        }
        commands
    }

    /// Completes the item picked in the list. On Enter, an item already
    /// written whole (or a command that takes nothing) is left to send:
    /// returns false then.
    pub(super) fn complete(&mut self, enter: bool) -> bool {
        // Ctrl+R's pick goes in the message line whole, to edit or send
        if self.searching.is_some() {
            let found = self.found();
            let Some(&i) = found.get(self.pick.min(found.len().saturating_sub(1))) else { return false };
            self.pick = 0;
            self.searching = None;
            self.input.set(self.sent[i].clone());
            return true;
        }
        let list = self.list();
        let Some((item, _)) = list.get(self.pick.min(list.len().saturating_sub(1))) else { return false };
        let moved = self.pick > 0;
        self.pick = 0;
        // "#2841" written whole: Enter sends it unless the list's first is
        // that number, or ↑↓ picked another
        if let Some(n) = self.input.word().strip_prefix('#').filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            && enter
            && !moved
            && !refs::names(item, n)
        {
            return false;
        }
        if item.starts_with('/') {
            let name = item.split(' ').next().unwrap_or(item);
            if enter && (!item.contains(' ') || self.input.text() == name) {
                if self.input.text() != name {
                    self.input.set(name.to_owned());
                }
                return false;
            }
            self.input.set(format!("{name} "));
        } else {
            // "!@bo" keeps its "!"
            let w = self.input.word();
            let bang = if w.starts_with('!') { "!" } else { "" };
            if enter && w.trim_start_matches('!') == item {
                return false;
            }
            // "re #" and a message: re://2841 says the reply itself
            if item.starts_with("re://") && self.after_re() {
                let start = self.input.cursor() - w.len() - "re ".len();
                let at = self.input.text()[..start].encode_utf16().count();
                let cursor = self.input.text()[..self.input.cursor()].encode_utf16().count();
                self.input.edit(at, at + 3, "", cursor - 3);
            }
            self.input.replace_word(&format!("{bang}{} ", refs::shown(item)));
        }
        true
    }

    /// What Ctrl+R's query finds in what was sent: each message with every
    /// word of it, in any case, newest first.
    pub(super) fn found(&self) -> Vec<usize> {
        let words: Vec<String> = self.input.text().split_whitespace().map(str::to_lowercase).collect();
        (0..self.sent.len())
            .rev()
            .filter(|&i| {
                let sent = self.sent[i].to_lowercase();
                words.iter().all(|w| sent.contains(w.as_str()))
            })
            .collect()
    }

    pub(super) fn history_item(&self, i: usize) -> (String, String) {
        let lines = self.sent[i].lines().count();
        let more = if lines > 1 { format!("+{} lines", lines - 1) } else { String::new() };
        (self.sent[i].lines().next().unwrap_or_default().to_owned(), more)
    }

    /// The commands that start with what is typed, while only a `/word` is:
    /// ↑↓ pick one for Tab or Enter.
    pub(super) fn commands(&self) -> Vec<(&'static str, &'static str)> {
        let t = self.input.text();
        if !t.starts_with('/') || t.contains([' ', '\n']) {
            return Vec::new();
        }
        COMMANDS.iter().copied().filter(|(c, _)| c.starts_with(t)).collect()
    }
}
