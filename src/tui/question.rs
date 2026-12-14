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

use std::cell::Cell;

use super::*;
use crate::store::questions::{Answer, PendingQuestion};

mod card;
pub(super) use card::OTHER;

#[derive(Clone, Debug)]
pub(super) enum Action {
    Go(usize),
    Toggle(usize),
    ChooseMany(Vec<usize>),
    EditOther,
    EditText { from: usize, to: usize, text: String, cursor: usize, len: usize },
    Other(String),
    SaveOther,
    BackOther,
    Send,
    Close,
}

#[derive(Default)]
pub(super) struct State {
    active: i64,
    drafts: HashMap<i64, Draft>,
    cursor: usize,
    top: Cell<usize>,
    follow: Cell<bool>,
    edit: Option<(i64, usize, Prompt)>,
}

#[derive(Default)]
struct Draft {
    page: usize,
    answers: Vec<Answer>,
    error: Option<String>,
}

impl State {
    pub(super) fn retain(&mut self, cards: &[PendingQuestion]) {
        let present = |id| cards.iter().any(|c| c.id == id);
        self.drafts.retain(|&id, _| present(id));
        if !present(self.active) {
            self.active = cards.first().map_or(0, |card| card.id);
            self.reset_cursor();
        }
        if self.edit.as_ref().is_some_and(|e| !present(e.0)) {
            self.edit = None;
        }
    }

    fn reset_cursor(&mut self) {
        self.cursor = 0;
        self.top.set(0);
        self.follow.set(false);
    }
}

impl App {
    pub(super) fn active_question(&self) -> Option<&PendingQuestion> {
        self.questions.iter().find(|c| c.id == self.question_drafts.active).or_else(|| self.questions.first())
    }

    pub(super) fn show_question(&mut self, id: i64) {
        if self.questions.iter().any(|card| card.id == id) {
            self.question_drafts.active = id;
            self.question_drafts.reset_cursor();
            self.panel = None;
        }
    }

    pub(super) fn terminal_question(&self) -> Option<&PendingQuestion> {
        if self.questions.is_empty()
            || self.tern
            || self.panel.is_some()
            || self.detail.is_some()
            || self.sign_in.is_some()
            || self.searching.is_some()
            || self.tape
            || !self.input.is_empty()
            || !self.asks.is_empty()
        {
            return None;
        }
        self.active_question()
    }

    pub(super) fn question_action(&mut self, id: i64, page: usize, action: Action) {
        let Some(card) = self.questions.iter().find(|c| c.id == id) else { return };
        let Some(q) = card.questions.get(page) else { return };
        let state = &mut self.question_drafts;
        if let Action::EditText { from, to, text, cursor, len } = action {
            if let Some((who, at, prompt)) = &mut state.edit
                && (*who, *at) == (id, page)
                && len == prompt.text().encode_utf16().count()
            {
                prompt.edit(from, to, &text, cursor);
            }
            return;
        }
        let draft = state.drafts.entry(id).or_default();
        draft.answers.resize_with(card.questions.len(), Answer::default);
        draft.error = None;
        let answer = &mut draft.answers[page];
        match action {
            Action::Go(at) if at < card.questions.len() => {
                state.edit = None;
                draft.page = at;
                state.reset_cursor();
            }
            Action::Toggle(n) if n < q.options.len() => {
                if let Some(i) = answer.selected.iter().position(|&i| i == n) {
                    answer.selected.remove(i);
                } else {
                    if !q.multi {
                        answer.other.clear();
                        answer.selected.clear();
                    }
                    answer.selected.push(n);
                }
                state.cursor = n;
            }
            Action::ChooseMany(picks) if q.multi && picks.iter().enumerate().all(|(i, n)| *n < q.options.len() && !picks[..i].contains(n)) => {
                answer.selected = picks;
            }
            Action::EditOther => {
                state.cursor = q.options.len();
                let mut prompt = Prompt::default();
                prompt.set(answer.other.clone());
                state.edit = Some((id, page, prompt));
            }
            Action::Other(text) => {
                if state.edit.as_ref().is_some_and(|(who, at, _)| (*who, *at) == (id, page)) {
                    state.edit = None;
                }
                if !q.multi && !text.trim().is_empty() {
                    answer.selected.clear();
                }
                answer.other = text;
            }
            Action::SaveOther | Action::BackOther if state.edit.as_ref().is_some_and(|(who, at, _)| (*who, *at) == (id, page)) => {
                if let Some((_, _, mut prompt)) = state.edit.take().filter(|_| matches!(action, Action::SaveOther)) {
                    self.question_action(id, page, Action::Other(prompt.take()));
                }
                self.question_drafts.follow.set(true);
            }
            Action::Send | Action::Close => {
                let answers = matches!(action, Action::Send).then_some(draft.answers.as_slice());
                match self.hub.answer_question(id, &self.opts.human, answers, true) {
                    Ok(_) => self.refresh_questions(),
                    Err(error) => draft.error = Some(error),
                }
            }
            _ => {}
        }
    }

    pub(super) fn question_editing(&self) -> bool {
        self.terminal_question().is_some() && self.question_drafts.edit.is_some()
    }

    pub(super) fn paste_question(&mut self, text: &str) {
        if let Some((_, _, prompt)) = &mut self.question_drafts.edit {
            prompt.clear_selected();
            prompt.insert_str(text);
        }
    }

    pub(super) fn select_question_text(&mut self) {
        if let Some((_, _, prompt)) = &mut self.question_drafts.edit {
            prompt.select_all();
        }
    }

    pub(super) fn scroll_question(&self, by: isize) {
        let state = &self.question_drafts;
        state.follow.set(false);
        state.top.set(state.top.get().saturating_add_signed(by));
    }

    pub(super) fn question_edit_key(&mut self, key: KeyEvent) -> bool {
        let Some((id, page, prompt)) = &mut self.question_drafts.edit else { return false };
        if prompt.consume_key_selection(key) {
            return true;
        }
        let (id, page) = (*id, *page);
        match key.code {
            KeyCode::Esc => self.question_action(id, page, Action::BackOther),
            KeyCode::Enter if key.modifiers.is_empty() => self.question_action(id, page, Action::SaveOther),
            KeyCode::Enter => prompt.insert_str("\n"),
            KeyCode::Left => prompt.left(),
            KeyCode::Right => prompt.right(),
            KeyCode::Up => _ = prompt.up(),
            KeyCode::Down => _ = prompt.down(),
            KeyCode::Home => prompt.home(),
            KeyCode::End => prompt.end(),
            KeyCode::Backspace => prompt.backspace(),
            KeyCode::Delete => prompt.delete(),
            KeyCode::Char(c) if !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => prompt.insert_str(c.encode_utf8(&mut [0; 4])),
            _ => return false,
        }
        true
    }

    pub(super) fn question_key(&mut self, key: KeyEvent) -> bool {
        let Some(card) = self.terminal_question() else { return false };
        if self.question_drafts.edit.is_some() {
            return self.question_edit_key(key);
        }
        let id = card.id;
        let page = self.question_drafts.drafts.get(&id).map_or(0, |d| d.page);
        let last = card.questions[page].options.len();
        if !key.modifiers.is_empty() {
            return false;
        }
        let action = match key.code {
            KeyCode::Up | KeyCode::Down => {
                let state = &mut self.question_drafts;
                state.cursor = if key.code == KeyCode::Up { (state.cursor + last) % (last + 1) } else { (state.cursor + 1) % (last + 1) };
                state.follow.set(true);
                return true;
            }
            KeyCode::PageUp | KeyCode::PageDown => {
                self.scroll_question(if key.code == KeyCode::PageUp { -5 } else { 5 });
                return true;
            }
            KeyCode::Tab => {
                let n = self.questions.iter().position(|q| q.id == id).unwrap_or(0);
                self.question_drafts.active = self.questions[(n + 1) % self.questions.len()].id;
                self.question_drafts.reset_cursor();
                return true;
            }
            KeyCode::Left => Action::Go(page.saturating_sub(1)),
            KeyCode::Right => Action::Go(page + 1),
            KeyCode::Enter if self.question_drafts.cursor == last => Action::EditOther,
            KeyCode::Enter => Action::Toggle(self.question_drafts.cursor),
            KeyCode::Char('s') => Action::Send,
            KeyCode::Esc => Action::Close,
            _ => return false,
        };
        self.question_action(id, page, action);
        true
    }

    pub(super) fn draw_question(&self, f: &mut Frame) {
        let Some(card) = self.terminal_question() else { return };
        let area = f.area();
        if area.width < 12 || area.height < 6 {
            return;
        }
        let state = &self.question_drafts;
        let draft = state.drafts.get(&card.id);
        let page = draft.map_or(0, |d| d.page);
        let q = &card.questions[page];
        let answer = draft.and_then(|d| d.answers.get(page));
        let width = area.width.min(78);
        let room = width as usize - 2;
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let muted = Style::default().fg(Color::DarkGray);
        let accent = Style::default().fg(Color::Cyan);
        let labels = if q.multi { "Choose one or more" } else { "Choose one" };
        let editing = state.edit.as_ref().map(|(_, _, p)| p);
        let mut rows = Vec::new();
        let mut caret = (0, 0);
        let mut selected_row = 0;
        if let Some(prompt) = editing {
            rows.push((Line::styled("Other answer", bold), None));
            let (text, cursor) = prompt.layout(room);
            caret = (cursor.0, cursor.1 + 1);
            rows.extend(text.into_iter().map(|row| (Line::raw(row), None)));
        } else {
            rows.extend(wrap(&q.header, room).into_iter().chain(wrap(&q.question, room)).map(|row| (Line::styled(row, bold), None)));
            rows.push((Line::styled(labels, muted), None));
            for (i, option) in q.options.iter().enumerate() {
                let selected = answer.is_some_and(|a| a.selected.contains(&i));
                let mark = match (q.multi, selected) {
                    (true, true) => "☑",
                    (true, false) => "☐",
                    (false, true) => "◉",
                    (false, false) => "○",
                };
                if i == state.cursor {
                    selected_row = rows.len();
                }
                let style = if i == state.cursor { accent } else { Style::default() };
                let pointer = if i == state.cursor { "❯" } else { " " };
                for (line, row) in wrap(&option.label, room - 4).into_iter().enumerate() {
                    let prefix = if line == 0 { format!("{pointer} {mark} ") } else { "    ".into() };
                    rows.push((Line::styled(prefix + &row, style), Some(Action::Toggle(i))));
                }
                rows.extend(wrap(&option.description, room - 4).into_iter().map(|row| (Line::styled(format!("    {row}"), muted), Some(Action::Toggle(i)))));
            }
            let at_other = state.cursor == q.options.len();
            if at_other {
                selected_row = rows.len();
            }
            rows.push((Line::styled(if at_other { "❯ Other…" } else { "  Other…" }, if at_other { accent } else { muted }), Some(Action::EditOther)));
            if let Some(a) = answer.filter(|a| !a.other.trim().is_empty()) {
                rows.extend(wrap(&a.other, room - 2).into_iter().map(|row| (Line::raw(format!("  {row}")), Some(Action::EditOther))));
            }
        }
        let compact = room < 14;
        let footer = if editing.is_some() {
            [Some(("Save", Action::SaveOther)), Some(("Back", Action::BackOther)), None, None]
        } else {
            let [prev, next, send, close] = if compact { ["Prev", "Next", "Send", "Close"] } else { ["← Prev", "Next →", "Send (s)", "Close (Esc)"] };
            [
                page.checked_sub(1).map(|at| (prev, Action::Go(at))),
                (page + 1 < card.questions.len()).then_some((next, Action::Go(page + 1))),
                Some((send, Action::Send)),
                Some((close, Action::Close)),
            ]
        };
        let (mut x, mut y) = (0, 0);
        let gap = if compact { 1 } else { 2 };
        let buttons = footer.map(|item| {
            item.map(|(label, action)| {
                let w = label.chars().count();
                if x + w > room {
                    x = 0;
                    y += 1;
                }
                let button = (x as u16, y as u16, w as u16, label, action);
                x += w + gap;
                button
            })
        });
        let button_rows = y + 1;
        let keys = if editing.is_some() {
            "Enter saves · Esc goes back"
        } else if self.questions.len() > 1 {
            "↑↓ move · Enter selects · PgDn scrolls · Tab changes card"
        } else {
            "↑↓ move · Enter selects · PgDn scrolls"
        };
        let mut footer_rows = wrap(keys, room);
        if let Some(error) = draft.and_then(|d| d.error.as_deref()) {
            footer_rows.extend(wrap(error, room));
        }
        let help_rows = footer_rows.len().min(area.height as usize - button_rows - 3);
        let extra = button_rows + help_rows;
        let height = (rows.len() + extra + 2).min(area.height as usize) as u16;
        let rect = Rect::new(area.x + (area.width - width) / 2, area.y + (area.height - height) / 2, width, height);
        self.layout.hits.borrow_mut().retain(|(hit, msg)| matches!(msg, tsp::Msg::StopAll) && !hit.intersects(rect));
        let title = format!(" @{} asks · {}/{} ", card.member, page + 1, card.questions.len());
        f.render_widget(Clear, rect);
        let block = Block::default().borders(Borders::ALL).title(hint(&title, width - 2));
        let inner = block.inner(rect);
        f.render_widget(block, rect);
        let body = inner.height as usize - extra;
        let max = rows.len().saturating_sub(body);
        let mut top = state.top.get().min(max);
        if editing.is_some() {
            top = caret.1.saturating_sub(body - 1).min(max);
        } else if state.follow.replace(false) {
            top = top.min(selected_row).max(selected_row.saturating_sub(body - 1));
        }
        state.top.set(top);
        for (y, (line, action)) in rows.into_iter().skip(top).take(body).enumerate() {
            let row = Rect::new(inner.x, inner.y + y as u16, inner.width, 1);
            f.render_widget(line, row);
            if let Some(action) = action {
                self.hit(row, tsp::Msg::Question(card.id, page, action));
            }
        }
        if editing.is_some() {
            f.set_cursor_position(Position::new(inner.x + caret.0 as u16, inner.y + (caret.1 - top) as u16));
        }
        let foot_y = inner.y + body as u16;
        for (x, y, w, label, action) in buttons.into_iter().flatten() {
            let r = Rect::new(inner.x + x, foot_y + y, w, 1);
            f.render_widget(Line::styled(label, accent), r);
            self.hit(r, tsp::Msg::Question(card.id, page, action));
        }
        let y = foot_y + button_rows as u16;
        for (i, line) in footer_rows.into_iter().take(help_rows).enumerate() {
            f.render_widget(Line::styled(line, muted), Rect::new(inner.x, y + i as u16, inner.width, 1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::hub::Ask;

    fn card(app: &mut App) -> (i64, std::sync::mpsc::Receiver<crate::runtime::hub::Posted>) {
        let questions = serde_json::from_str::<Vec<_>>(include_str!("question-example.json")).unwrap();
        open(app, questions)
    }

    fn open(app: &mut App, questions: Vec<crate::store::questions::Question>) -> (i64, std::sync::mpsc::Receiver<crate::runtime::hub::Posted>) {
        let (tx, rx) = std::sync::mpsc::channel();
        app.hub.set_listener(tx);
        let Ask::Sent(id) = app.hub.open_question("ann", &questions, || false).unwrap() else { panic!("question not sent") };
        app.posted(rx.try_recv().unwrap());
        (id, rx)
    }

    fn press(app: &mut App, code: KeyCode) {
        app.handle(Ev::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    }

    fn draw(app: &App, width: u16, height: u16) -> String {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    }

    #[test]
    fn clear_and_remove_close_a_question_without_waking_the_member() {
        for command in ["/clear @ann", "/kill @ann"] {
            let mut app = App::offline(&["ann"]);
            let (id, rx) = card(&mut app);
            app.submit(command);
            let closure = rx.try_iter().find(|p| p.kind == "ask").expect("the closure is saved");
            assert_eq!(closure.body, format!("The user closed question #{id} without an answer."));
            assert!(closure.mentions.is_empty());
            app.posted(closure);
            assert!(app.questions.is_empty());
            assert!(app.hub.read(|s| s.question_deliveries()).unwrap().is_empty());
        }
    }

    #[test]
    fn restart_recovers_the_unsent_answer_and_reports_uncertainty_once() {
        use crate::runtime::hub::{Hub, QuestionWake, saved_test_answer};
        use crate::store::{Session, init_schema};
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let dsn = format!("file://{}", dir.path().join("db").display());
        let db = stoolap::Database::open(&dsn).unwrap();
        init_schema(&db).unwrap();
        let hub = Arc::new(Hub::new(Session::new(db.clone()).unwrap()).unwrap());
        hub.write(|s| s.join("ann")).unwrap();
        let unsent = saved_test_answer(&hub, "ann");
        let uncertain = saved_test_answer(&hub, "ann");
        let wake = QuestionWake::new(&hub, "ann", vec![uncertain]);
        assert!(wake.begin().unwrap());
        hub.write(|s| s.set_seen("ann", uncertain)).unwrap();
        drop((hub, wake));
        db.close().unwrap();

        for first in [true, false] {
            let db = stoolap::Database::open(&dsn).unwrap();
            let mut app = App::offline(&["ann"]);
            app.hub = Arc::new(Hub::new(Session::new(db.clone()).unwrap()).unwrap());
            let (tx, rx) = std::sync::mpsc::channel();
            app.hub.set_listener(tx);
            let mut told = vec![("ann".into(), uncertain, format!("[collab] #{uncertain} @robin{}:\nold queued copy", agents::QUESTION_REPLY))];
            app.recover_question_answers(&mut told);
            assert_eq!(told.len(), 1);
            assert_eq!((&*told[0].0, told[0].1), ("ann", unsent));
            assert!(told[0].2.contains("The user answered question"));
            if first {
                let post = rx.try_recv().unwrap();
                assert!(post.mentions.is_empty());
                assert!(post.body.starts_with(&format!("Delivery of answer #{uncertain} to @ann is uncertain.")));
                assert!(post.body.ends_with("mention @ann with the answer."));
            }
            assert!(rx.try_recv().is_err());
            drop(app);
            db.close().unwrap();
        }
    }

    #[test]
    fn clear_and_remove_discard_held_answer_wakes() {
        use crate::runtime::hub::saved_test_answer;
        for (command, busy) in [("/clear @ann", false), ("/clear @ann", true), ("/kill @ann", false)] {
            let mut app = App::offline(&["ann"]);
            let id = saved_test_answer(&app.hub, "ann");
            app.held.push(("ann".into(), id, format!("[collab] #{id} @robin{}:\nanswer", agents::QUESTION_REPLY)));
            if busy {
                app.agents[0].status = Status::Working;
            }
            app.submit(command);
            if busy {
                assert!(app.agents[0].clear_due);
            }
            assert!(app.held.is_empty());
            assert!(app.hub.read(|s| s.question_deliveries()).unwrap().is_empty());
        }
    }

    #[test]
    fn narrow_question_footer_and_other_editor_accept_mouse_input() {
        let mut app = App::offline(&["ann"]);
        let fixture = || serde_json::from_str::<Vec<crate::store::questions::Question>>(include_str!("question-example.json")).unwrap();
        let mut questions = fixture();
        let mut third = fixture().remove(0);
        third.header = "Third".into();
        questions.push(third);
        let (id, rx) = open(&mut app, questions);
        let click = |app: &mut App, matches: fn(&Action) -> bool| {
            let position = app
                .layout
                .hits
                .borrow()
                .iter()
                .find_map(|(r, msg)| match msg {
                    tsp::Msg::Question(_, _, action) if matches(action) => Some((r.x, r.y)),
                    _ => None,
                })
                .expect("missing question button");
            app.handle(Ev::Click(position.0, position.1));
        };
        draw(&app, 26, 18);
        click(&mut app, |a| matches!(a, Action::Go(1)));
        for (w, h) in [(26, 18), (12, 6)] {
            let text = draw(&app, w, h);
            assert!(["Prev", "Next", "Send", "Close"].iter().all(|label| text.contains(label)), "{text}");
        }
        click(&mut app, |a| matches!(a, Action::Go(0)));
        draw(&app, 26, 18);
        click(&mut app, |a| matches!(a, Action::Go(1)));
        app.scroll_question(100);
        draw(&app, 26, 18);
        click(&mut app, |a| matches!(a, Action::EditOther));
        app.handle(Ev::Paste(" Keep this ".into()));
        draw(&app, 26, 18);
        click(&mut app, |a| matches!(a, Action::SaveOther));
        assert_eq!(app.question_drafts.drafts[&id].answers[1].other, " Keep this ");
        draw(&app, 26, 18);
        click(&mut app, |a| matches!(a, Action::EditOther));
        app.handle(Ev::Paste("discard".into()));
        draw(&app, 26, 18);
        click(&mut app, |a| matches!(a, Action::BackOther));
        assert_eq!(app.question_drafts.drafts[&id].answers[1].other, " Keep this ");
        draw(&app, 26, 18);
        click(&mut app, |a| matches!(a, Action::Send));
        assert!(rx.try_recv().is_err());
        draw(&app, 26, 18);
        click(&mut app, |a| matches!(a, Action::Close));
        assert_eq!(rx.try_recv().unwrap().body, format!("The user closed question #{id} without an answer."));
    }

    #[test]
    fn question_keys_send_single_multi_and_other_answers() {
        let mut app = App::offline(&["ann"]);
        let (id, rx) = card(&mut app);
        let page = draw(&app, 43, 18);
        assert!(page.contains("Storage") && page.contains("analysis.") && page.contains("Other…"), "{page}");
        assert!(!page.contains("Allow"), "{page}");
        press(&mut app, KeyCode::Char('s'));
        assert!(draw(&app, 65, 22).contains("Answer each question"));
        assert!(rx.try_recv().is_err());
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Right);
        let page = draw(&app, 43, 18);
        assert!(page.contains("Checks") && page.contains("Choose one or more"), "{page}");
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Enter);
        app.handle(Ev::Paste(" Audit :D\nKeep the raw report ".into()));
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Left);
        assert!(draw(&app, 65, 22).contains("◉ Text files"));
        press(&mut app, KeyCode::Right);
        press(&mut app, KeyCode::Char('s'));
        let answer = rx.try_recv().unwrap();
        assert_eq!(answer.mentions, ["ann"]);
        assert_eq!(
            answer.body,
            format!("The user answered question #{id}.\nStorage:\n- Text files\nChecks:\n- Format\n- Tests\n- Other:\n Audit :D\nKeep the raw report ")
        );
        assert!(app.questions.is_empty());
        assert!(app.input.is_empty());
        app.question_action(id, 0, Action::Send);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn long_question_scrolls_and_terminal_clicks_do_not_touch_the_composer() {
        let mut app = App::offline(&["ann"]);
        let (id, rx) = card(&mut app);
        app.questions[0].questions[0].question = "a long question ".repeat(32) + "Last part.";
        let first = draw(&app, 38, 16);
        assert!(first.contains("Storage") && !first.contains("Last part."), "{first}");
        for _ in 0..6 {
            press(&mut app, KeyCode::PageDown);
            draw(&app, 38, 16);
        }
        let last = draw(&app, 38, 16);
        assert!(last.contains("Last part.") && last.contains("Database"), "{last}");
        let links = app.layout.hits.borrow();
        let (select, _) = links.iter().find(|(_, m)| matches!(m, tsp::Msg::Question(_, 0, Action::Toggle(1)))).unwrap();
        let (x, y) = (select.x, select.y);
        drop(links);
        app.handle(Ev::Click(x, y));
        assert_eq!(app.question_drafts.drafts[&id].answers[0].selected, [1]);
        press(&mut app, KeyCode::Esc);
        let post = rx.try_recv().unwrap();
        assert_eq!(post.body, format!("The user closed question #{id} without an answer."));
        assert!(app.input.is_empty() && app.questions.is_empty());
    }
}
