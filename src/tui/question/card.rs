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

use super::{
    Action, Answer, App,
    tsp::{Msg, choice_card, choice_footer},
};
use tern_sdk::{Node, ui};

pub(in crate::tui) const OTHER: &str = "dock.question.body.other";
const CUSTOM: &str = "other";

impl App {
    pub(in crate::tui) fn tern_question_editing(&self) -> bool {
        self.question_drafts.edit.is_some()
            && self.asks.is_empty()
            && self.panel.is_none()
            && self.sign_in.is_none()
            && !self.tape
            && !self.close_screen.confirming
    }

    pub(in crate::tui) fn question_card(&self) -> Option<Node<Msg>> {
        let pending = self.questions.first()?;
        let id = pending.id;
        let state = &self.question_drafts;
        let draft = state.drafts.get(&id);
        let page = draft.map_or(0, |d| d.page);
        let count = pending.questions.len();
        let question = &pending.questions[page];
        let answer = draft.and_then(|d| d.answers.get(page));
        let msg = |action| Msg::Question(id, page, action);
        let web = self.surface.browser;
        let card = if web {
            ui::col().key("question").role("collab.view.ask").child(self.member_avatar(&pending.member).key("avatar"))
        } else {
            choice_card("question", format!("@{} asks", pending.member))
        };
        let mut body = ui::col()
            .key("body")
            .role("collab.choice.body")
            .gap(ui::Gap::Sm)
            .child(ui::text(question.header.as_str()).key("header").role("collab.question.heading"));
        let other = if let Some((_, _, prompt)) = state.edit.as_ref().filter(|(who, at, _)| (*who, *at) == (id, page)) {
            let cursor = prompt.text()[..prompt.cursor()].encode_utf16().count();
            let mut editor = ui::editor()
                .key("other")
                .text(prompt.text().to_owned())
                .cursor(cursor)
                .placeholder("Write your own answer")
                .variant(ui::InputVariant::Field)
                .max_lines(4u32)
                .sendable(true)
                .on_send(move |text| Msg::Question(id, page, Action::Other(text.to_owned())))
                .on_focus(Msg::FocusField(OTHER))
                .on_edit(move |e| Msg::Question(id, page, Action::EditText { from: e.from, to: e.to, text: e.text.clone(), cursor: e.cursor, len: e.len }));
            if web {
                editor = editor.prop("ref", format!("question:{id}:{page}"));
            }
            if prompt.all() && !prompt.text().is_empty() {
                editor = editor.anchor(0usize);
            }
            let mut save = primary("save", "Save answer", msg(Action::SaveOther));
            if web {
                save = save.keys(["enter"]);
            }
            let foot = choice_footer().child(ui::button("Cancel edit").key("cancel").on_click(msg(Action::BackOther))).child(save);
            if !web {
                return Some(card.child(body.child(ui::text(question.question.as_str()).key("prompt")).child(editor)).child(foot).into());
            }
            Some((editor, foot))
        } else {
            None
        };
        let multi = question.multi;
        let other_saved = answer.is_some_and(|a| !a.other.trim().is_empty());
        let items = pending.questions.iter().enumerate().map(|(at, q)| {
            let mut item = ui::Question::new(at.to_string(), q.question.as_str())
                .description(if q.multi { "Select all that apply." } else { "Select one answer." })
                .multi(q.multi)
                .required(true);
            for (n, option) in q.options.iter().enumerate() {
                item = item.choice(ui::QuestionChoice::new(n.to_string(), option.label.as_str()).detail(option.description.as_str()));
            }
            let other = draft.and_then(|d| d.answers.get(at)).map_or("", |a| a.other.trim());
            item.choice(ui::QuestionChoice::new(CUSTOM, other_label(other)))
        });
        let mut rows = ui::questions()
            .key(format!("options{page}"))
            .variant(ui::QuestionsVariant::Steps)
            .step(page as u32)
            .items(items.collect::<Vec<_>>())
            .submit("Send answers")
            .on_change(move |event| Msg::Question(id, page, choice_action(&event.value, multi, other_saved)));
        if page > 0 {
            rows = rows.on_action("back", msg(Action::Go(page - 1)));
        }
        if page + 1 < count {
            rows = rows.on_action("next", msg(Action::Go(page + 1)));
        } else {
            rows = rows.on_action("submit", msg(Action::Send));
        }
        let answers = draft
            .into_iter()
            .flat_map(|d| d.answers.iter())
            .enumerate()
            .filter_map(|(at, a)| tern_answer(a, pending.questions[at].multi).map(|picks| (at.to_string(), picks)));
        rows = rows.answers(answers.collect::<std::collections::BTreeMap<_, _>>());
        body = body.child(rows);
        if let Some(error) = draft.and_then(|d| d.error.as_deref()) {
            body = body.child(ui::text(ui::span(error).style(ui::Token::Error)).key("error"));
        }
        if let Some((editor, foot)) = other {
            return Some(card.child(body.child(editor)).child(foot).into());
        }
        let mut foot = choice_footer();
        // Tern does not emit a change when the selected radio is clicked again.
        let clear = if other_saved {
            Some(Action::Other(String::new()))
        } else {
            answer.filter(|_| !multi).and_then(|a| a.selected.first()).copied().map(Action::Toggle)
        };
        if let Some(clear) = clear {
            foot = foot.child(ui::button("Clear choice").key("clear").variant(ui::ButtonVariant::Quiet).on_click(msg(clear)));
        }
        if other_saved && !multi {
            // The selected Other radio cannot be clicked again to edit it.
            foot = foot.child(ui::button("Edit other answer").key("edit").on_click(msg(Action::EditOther)));
        }
        let foot = foot.child(ui::button("Dismiss").key("dismiss").on_click(msg(Action::Close)));
        Some(card.child(body).child(foot).into())
    }
}

fn choice_action(value: &serde_json::Value, multi: bool, other_saved: bool) -> Action {
    let index = |value: &serde_json::Value| value.as_str().and_then(|s| s.parse().ok());
    let is_other = |value: &serde_json::Value| value.as_str() == Some(CUSTOM);
    if let Some(values) = value.as_array().filter(|_| multi) {
        // Tern flips a checkbox before it reports the change. Only a change
        // to Other opens the editor; ordinary picks keep the custom answer.
        if values.iter().any(is_other) != other_saved {
            return Action::EditOther;
        }
        if let Some(picks) = values.iter().filter(|value| !is_other(value)).map(index).collect() {
            return Action::ChooseMany(picks);
        }
    } else if !multi && is_other(value) {
        return Action::EditOther;
    }
    Action::Toggle(index(value).unwrap_or(usize::MAX))
}

fn other_label(other: &str) -> String {
    if other.is_empty() {
        return "Other…".into();
    }
    let mut chars = other.chars();
    let line: String = chars.by_ref().take(48).take_while(|&ch| ch != '\n').collect();
    let suffix = if line.len() < other.len() { "…" } else { "" };
    format!("Other: {line}{suffix}")
}

// Collab submits its original draft, not the Other choice marker.
fn tern_answer(answer: &Answer, multi: bool) -> Option<ui::QuestionAnswer> {
    let custom = (!answer.other.trim().is_empty()).then(|| CUSTOM.to_owned());
    let mut values = answer.selected.iter().map(usize::to_string).chain(custom);
    let first = values.next()?;
    Some(if multi { std::iter::once(first).chain(values).collect::<Vec<_>>().into() } else { first.into() })
}

fn primary(key: &str, label: &str, msg: Msg) -> ui::Button<Msg> {
    ui::button(label).key(key).variant(ui::ButtonVariant::Primary).on_click(msg)
}
