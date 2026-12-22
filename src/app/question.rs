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

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Action {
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
pub(crate) struct State {
    active: i64,
    pub(crate) drafts: HashMap<i64, Draft>,
    pub(crate) cursor: usize,
    pub(crate) top: Cell<usize>,
    pub(crate) follow: Cell<bool>,
    pub(crate) edit: Option<(i64, usize, Prompt)>,
    /// Enter on this card's question acts at this time or later: a held
    /// Enter, or one typed ahead of a new card, chooses nothing.
    enter: Cell<Option<(i64, usize, Instant)>>,
}

/// An Enter this soon after the last one, or after a card or question
/// shows, does nothing on a one-answer question.
const ENTER_GUARD: Duration = Duration::from_millis(300);

#[derive(Default)]
pub(crate) struct Draft {
    pub(crate) page: usize,
    pub(crate) answers: Vec<Answer>,
    pub(crate) error: Option<String>,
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

    /// A card or question that shows for the first time starts the wait.
    pub(crate) fn shown(&self, id: i64, page: usize, now: Instant) {
        if self.enter.get().is_none_or(|(who, at, _)| (who, at) != (id, page)) {
            self.enter.set(Some((id, page, now + ENTER_GUARD)));
        }
    }

    /// Whether an Enter on `id`'s `page` at `now` may act. Each Enter
    /// starts the wait again, whatever it did.
    fn enter_ready(&self, id: i64, page: usize, now: Instant) -> bool {
        let ready = self.enter.get().is_some_and(|(who, at, after)| (who, at) == (id, page) && now >= after);
        self.enter.set(Some((id, page, now + ENTER_GUARD)));
        ready
    }
}

fn answered(answer: &Answer) -> bool {
    !answer.selected.is_empty() || !answer.other.trim().is_empty()
}

impl App {
    pub(crate) fn terminal_question(&self) -> Option<&PendingQuestion> {
        if self.questions.is_empty()
            || self.tern
            || self.panel.is_some()
            || self.detail.is_some()
            || self.sign_in.is_some()
            || self.askpass_shown()
            || self.searching.is_some()
            || self.tape
            || !self.input.is_empty()
            || !self.asks.is_empty()
        {
            return None;
        }
        self.questions.iter().find(|c| c.id == self.question_drafts.active).or_else(|| self.questions.first())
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

    pub(crate) fn scroll_question(&self, by: isize) {
        let state = &self.question_drafts;
        state.follow.set(false);
        state.top.set(state.top.get().saturating_add_signed(by));
    }

    pub(super) fn question_edit_key(&mut self, key: KeyEvent) -> bool {
        let Some((id, page, prompt)) = &mut self.question_drafts.edit else { return false };
        if prompt.edit_key(key) {
            return true;
        }
        let (id, page) = (*id, *page);
        match key.code {
            KeyCode::Esc => self.question_action(id, page, Action::BackOther),
            KeyCode::Enter if key.modifiers.is_empty() => self.question_action(id, page, Action::SaveOther),
            KeyCode::Enter => prompt.insert_str("\n"),
            KeyCode::Up => _ = prompt.up(),
            KeyCode::Down => _ = prompt.down(),
            _ => return false,
        }
        true
    }

    pub(super) fn question_key(&mut self, key: KeyEvent, now: Instant) -> bool {
        let Some(card) = self.terminal_question() else { return false };
        if self.question_drafts.edit.is_some() {
            return self.question_edit_key(key);
        }
        let id = card.id;
        let page = self.question_drafts.drafts.get(&id).map_or(0, |d| d.page);
        let q = &card.questions[page];
        let last = q.options.len();
        if !key.modifiers.is_empty() {
            return false;
        }
        let action = match key.code {
            KeyCode::Up | KeyCode::Down => {
                let state = &mut self.question_drafts;
                state.cursor = if key.code == KeyCode::Up { (state.cursor + last) % (last + 1) } else { (state.cursor + 1) % (last + 1) };
                state.follow.set(true);
                // a move between two Enters shows they are meant
                state.enter.set(Some((id, page, now)));
                return true;
            }
            KeyCode::Enter if !q.multi && !self.question_drafts.enter_ready(id, page, now) => return true,
            KeyCode::Enter if !q.multi && self.question_drafts.cursor < last && self.chosen(id, page, self.question_drafts.cursor) => {
                match self.unanswered(id, page) {
                    Some(next) => Action::Go(next),
                    None => Action::Send,
                }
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

    fn draft_answers(&self, id: i64) -> &[Answer] {
        self.question_drafts.drafts.get(&id).map_or(&[], |d| d.answers.as_slice())
    }

    fn chosen(&self, id: i64, page: usize, option: usize) -> bool {
        self.draft_answers(id).get(page).is_some_and(|a| a.selected.contains(&option))
    }

    /// The first question after `page`, from the start again, with no
    /// answer yet.
    fn unanswered(&self, id: i64, page: usize) -> Option<usize> {
        let n = self.questions.iter().find(|c| c.id == id)?.questions.len();
        let answers = self.draft_answers(id);
        (1..n).map(|i| (page + i) % n).find(|&at| !answers.get(at).is_some_and(answered))
    }

    /// The keys line: what Enter does on the row the cursor is on.
    pub(crate) fn question_keys(&self, card: &PendingQuestion, page: usize) -> String {
        let q = &card.questions[page];
        let cursor = self.question_drafts.cursor;
        let enter = if cursor == q.options.len() {
            "Enter writes an answer · s sends"
        } else if q.multi {
            "Enter chooses or takes back · s sends"
        } else if !self.chosen(card.id, page, cursor) {
            "Enter chooses · s sends"
        } else if self.unanswered(card.id, page).is_some() {
            "Enter opens the next question · s sends"
        } else {
            "Enter sends"
        };
        let mut keys = format!("↑↓ move · {enter}");
        if card.questions.len() > 1 {
            keys.push_str(" · ←→ changes question");
        }
        keys.push_str(" · PgDn scrolls");
        if self.questions.len() > 1 {
            keys.push_str(" · Tab changes card");
        }
        keys
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::hub::Ask;

    use crate::tui::TerminalApp as App;
    use crate::tui::render::wrap;

    fn card(app: &mut App) -> (i64, std::sync::mpsc::Receiver<crate::runtime::hub::Posted>) {
        let questions = serde_json::from_str::<Vec<_>>(include_str!("question-example.json")).unwrap();
        open(app, questions)
    }

    fn open(app: &mut App, questions: Vec<crate::store::questions::Question>) -> (i64, std::sync::mpsc::Receiver<crate::runtime::hub::Posted>) {
        open_by(app, "ann", questions)
    }

    fn open_by(
        app: &mut App,
        member: &str,
        questions: Vec<crate::store::questions::Question>,
    ) -> (i64, std::sync::mpsc::Receiver<crate::runtime::hub::Posted>) {
        let (tx, rx) = std::sync::mpsc::channel();
        app.hub.set_listener(tx);
        let Ask::Sent(id) = app.hub.open_question(member, &questions, || false).unwrap() else { panic!("question not sent") };
        app.posted(rx.try_recv().unwrap());
        (id, rx)
    }

    /// A press after a frame, a second after the press before: past
    /// every Enter guard.
    fn press(app: &mut App, code: KeyCode) {
        draw(app, 80, 24);
        use std::sync::atomic::AtomicU64;
        static SECONDS: AtomicU64 = AtomicU64::new(1);
        let later = Duration::from_secs(SECONDS.fetch_add(1, Ordering::Relaxed));
        press_at(app, code, Instant::now() + later);
    }

    fn press_at(app: &mut App, code: KeyCode, at: Instant) {
        app.key_at(KeyEvent::new(code, KeyModifiers::NONE), at);
    }

    /// One-answer questions, each a copy of the example's first.
    fn single(headers: &[&str]) -> Vec<crate::store::questions::Question> {
        let first = || serde_json::from_str::<Vec<crate::store::questions::Question>>(include_str!("question-example.json")).unwrap().remove(0);
        headers.iter().map(|h| crate::store::questions::Question { header: (*h).into(), ..first() }).collect()
    }

    fn keys_line(app: &App) -> String {
        let card = app.terminal_question().unwrap();
        let page = app.question_drafts.drafts.get(&card.id).map_or(0, |d| d.page);
        app.question_keys(card, page)
    }

    #[test]
    fn enter_on_the_chosen_answer_sends_a_one_question_card() {
        let mut app = App::offline(&["ann"]);
        let (id, rx) = open(&mut app, single(&["Storage"]));
        draw(&app, 80, 24);
        assert_eq!(keys_line(&app), "↑↓ move · Enter chooses · s sends · PgDn scrolls");
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.question_drafts.drafts[&id].answers[0].selected, [1]);
        assert_eq!(keys_line(&app), "↑↓ move · Enter sends · PgDn scrolls");
        assert!(rx.try_recv().is_err());
        // Enter on the chosen row never takes it back: it sends
        press(&mut app, KeyCode::Enter);
        assert_eq!(rx.try_recv().unwrap().body, format!("The user answered question #{id}.\nStorage:\n- Database"));
        assert!(app.questions.is_empty());
    }

    #[test]
    fn enter_on_the_chosen_answer_opens_the_next_question_without_one() {
        let mut app = App::offline(&["ann"]);
        let (id, rx) = open(&mut app, single(&["First", "Second", "Third"]));
        draw(&app, 80, 24);
        assert_eq!(keys_line(&app), "↑↓ move · Enter chooses · s sends · ←→ changes question · PgDn scrolls");
        // answer the second first; Enter on the first then skips it
        press(&mut app, KeyCode::Right);
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Left);
        press(&mut app, KeyCode::Enter);
        assert_eq!(keys_line(&app), "↑↓ move · Enter opens the next question · s sends · ←→ changes question · PgDn scrolls");
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.question_drafts.drafts[&id].page, 2);
        press(&mut app, KeyCode::Enter);
        assert!(rx.try_recv().is_err());
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            rx.try_recv().unwrap().body,
            format!("The user answered question #{id}.\nFirst:\n- Text files\nSecond:\n- Text files\nThird:\n- Text files")
        );
    }

    #[test]
    fn several_answers_go_on_choosing_and_taking_back() {
        let mut app = App::offline(&["ann"]);
        let (id, rx) = card(&mut app);
        press(&mut app, KeyCode::Right);
        assert_eq!(keys_line(&app), "↑↓ move · Enter chooses or takes back · s sends · ←→ changes question · PgDn scrolls");
        for _ in 0..3 {
            press(&mut app, KeyCode::Enter);
        }
        assert_eq!(app.question_drafts.drafts[&id].answers[1].selected, [0]);
        press(&mut app, KeyCode::Enter);
        assert!(app.question_drafts.drafts[&id].answers[1].selected.is_empty());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn an_answer_written_in_other_counts_as_an_answer_and_stays() {
        let mut app = App::offline(&["ann"]);
        let (id, rx) = open(&mut app, single(&["First", "Second"]));
        draw(&app, 80, 24);
        press(&mut app, KeyCode::Up);
        assert_eq!(keys_line(&app), "↑↓ move · Enter writes an answer · s sends · ←→ changes question · PgDn scrolls");
        press(&mut app, KeyCode::Enter);
        app.handle(Ev::Paste("Both".into()));
        press(&mut app, KeyCode::Enter);
        // Enter on Other opens the text again, and keeps it
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.question_drafts.edit.as_ref().unwrap().2.text(), "Both");
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Right);
        press(&mut app, KeyCode::Enter);
        // the first has its answer in Other, so the next Enter sends
        assert_eq!(keys_line(&app), "↑↓ move · Enter sends · ←→ changes question · PgDn scrolls");
        press(&mut app, KeyCode::Enter);
        assert_eq!(rx.try_recv().unwrap().body, format!("The user answered question #{id}.\nFirst:\n- Other:\nBoth\nSecond:\n- Text files"));
    }

    #[test]
    fn a_send_that_fails_keeps_the_choices() {
        let mut app = App::offline(&["ann"]);
        let (id, rx) = open(&mut app, single(&["First", "Second"]));
        draw(&app, 80, 24);
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Char('s'));
        assert!(rx.try_recv().is_err());
        assert!(draw(&app, 80, 24).contains("Answer each question"));
        assert_eq!(app.question_drafts.drafts[&id].answers[0].selected, [1]);
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.question_drafts.drafts[&id].page, 1);
    }

    #[test]
    fn a_held_enter_never_chooses_and_sends_in_one_go() {
        let mut app = App::offline(&["ann", "bob"]);
        let (first, _) = open(&mut app, single(&["First", "Second"]));
        let (_, rx) = open_by(&mut app, "bob", single(&["Next card"]));
        draw(&app, 80, 24);
        // the screen's clock: no frame is drawn below, so a question that
        // shows starts its wait at the first Enter on it
        let t = Instant::now() + Duration::from_secs(1);
        let ms = |n| t + Duration::from_millis(n);
        // a held key sends a press every 30 ms: it chooses once, then
        // each press waits for the one before it
        press_at(&mut app, KeyCode::Enter, t);
        for n in (30..=900).step_by(30) {
            press_at(&mut app, KeyCode::Enter, ms(n));
        }
        assert_eq!(app.question_drafts.drafts[&first].page, 0);
        assert_eq!(app.question_drafts.drafts[&first].answers[0].selected, [0]);
        // a move between two Enters lets the second act at once
        press_at(&mut app, KeyCode::Down, ms(1000));
        press_at(&mut app, KeyCode::Enter, ms(1010));
        assert_eq!(app.question_drafts.drafts[&first].answers[0].selected, [1]);
        // the next question shows: an Enter held over it does nothing
        press_at(&mut app, KeyCode::Enter, ms(1400));
        assert_eq!(app.question_drafts.drafts[&first].page, 1);
        press_at(&mut app, KeyCode::Enter, ms(1430));
        assert!(app.question_drafts.drafts[&first].answers[1].selected.is_empty());
        press_at(&mut app, KeyCode::Enter, ms(1800));
        press_at(&mut app, KeyCode::Enter, ms(2200));
        assert!(rx.try_recv().unwrap().body.starts_with(&format!("The user answered question #{first}.")));
        // the next card takes no Enter held over from the last
        press_at(&mut app, KeyCode::Enter, ms(2230));
        assert!(app.question_drafts.drafts.values().all(|d| d.answers.iter().all(|a| a.selected.is_empty())));
    }

    #[test]
    fn the_keys_line_shows_whole_in_80_by_24_and_60_columns() {
        let mut app = App::offline(&["ann", "bob"]);
        open(&mut app, single(&["First", "Second"]));
        open_by(&mut app, "bob", single(&["Next card"]));
        let keys = keys_line(&app);
        assert_eq!(keys, "↑↓ move · Enter chooses · s sends · ←→ changes question · PgDn scrolls · Tab changes card");
        for (w, h) in [(80, 24), (60, 24)] {
            let text = draw(&app, w, h);
            let rows = wrap(&keys, usize::from(w.min(78)) - 2);
            assert!(rows.len() <= 2 && rows.iter().all(|row| text.contains(row.as_str())), "{rows:?}\n{text}");
        }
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
            let mut told = vec![("ann".into(), uncertain, format!("[collab] #{uncertain} @robin{}:\nold queued copy", wake::QUESTION_REPLY))];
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
            app.held.push(("ann".into(), id, format!("[collab] #{id} @robin{}:\nanswer", wake::QUESTION_REPLY)));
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
        press(&mut app, KeyCode::Char('$'));
        assert_eq!(app.question_drafts.edit.as_ref().unwrap().2.text(), "$");
        press(&mut app, KeyCode::Backspace);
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
            press_at(&mut app, KeyCode::PageDown, Instant::now());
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
