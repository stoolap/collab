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
    tsp::{Msg, buttons_row, choice_card},
};
use tern_sdk::{Node, ui};

pub(in crate::tui) const OTHER: &str = "dock.question.body.other";
const CUSTOM: &str = "other:";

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
        let card = choice_card("question", format!("@{} asks", pending.member));
        let mut body = ui::col().key("body").role("collab.choice.body").child(ui::text(question.header.as_str()).key("header").role("collab.question.heading"));
        if let Some((_, _, prompt)) = state.edit.as_ref().filter(|(who, at, _)| (*who, *at) == (id, page)) {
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
                .on_edit(move |e| Msg::Question(id, page, Action::EditText { from: e.from, to: e.to, text: e.text.clone(), cursor: e.cursor, len: e.len }));
            if prompt.all() && !prompt.text().is_empty() {
                editor = editor.anchor(0usize);
            }
            return Some(
                card.child(body.child(ui::text(question.question.as_str()).key("prompt")).child(editor))
                    .child(buttons_row("foot").child(ui::button("Cancel edit").key("cancel").on_click(msg(Action::BackOther))).child(primary(
                        "save",
                        "Save answer",
                        msg(Action::SaveOther),
                    )))
                    .into(),
            );
        }
        let multi = question.multi;
        let items = pending.questions.iter().enumerate().map(|(at, q)| {
            let mut item = ui::Question::new(at.to_string(), q.question.as_str())
                .description(if q.multi { "Select all that apply." } else { "Select one answer." })
                .multi(q.multi)
                .required(true);
            for (n, option) in q.options.iter().enumerate() {
                item = item.choice(ui::QuestionChoice::new(n.to_string(), option.label.as_str()).detail(option.description.as_str()));
            }
            item
        });
        let mut rows = ui::questions()
            .key(format!("options{page}"))
            .variant(ui::QuestionsVariant::Steps)
            .step(page as u32)
            .items(items.collect::<Vec<_>>())
            .submit("Send answers")
            .on_change(move |event| {
                let index = |value: &serde_json::Value| value.as_str().and_then(|s| s.parse().ok());
                let action = event
                    .value
                    .as_array()
                    .filter(|_| multi)
                    .and_then(|values| {
                        values.iter().filter(|value| !value.as_str().is_some_and(|s| s.starts_with(CUSTOM))).map(index).collect::<Option<Vec<_>>>()
                    })
                    .map_or_else(|| Action::Toggle(index(&event.value).unwrap_or(usize::MAX)), Action::ChooseMany);
                Msg::Question(id, page, action)
            });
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
        let mut tools = buttons_row("custom-actions").child(ui::button("Other").key("edit").on_click(msg(Action::EditOther)));
        // Tern does not emit a change when the selected radio is clicked again.
        if let Some(&n) = answer.filter(|_| !multi).and_then(|a| a.selected.first()) {
            tools = tools.child(ui::button("Clear choice").key("clear").variant(ui::ButtonVariant::Quiet).on_click(msg(Action::Toggle(n))));
        }
        body = body.child(rows).child(tools);
        if let Some(answer) = answer.filter(|a| !a.other.is_empty()) {
            body = body.child(ui::text(answer.other.as_str()).key("custom"));
        }
        if let Some(error) = draft.and_then(|d| d.error.as_deref()) {
            body = body.child(ui::text(error).key("error").role("collab.question.error"));
        }
        let foot = buttons_row("foot").child(ui::button("Dismiss").key("dismiss").on_click(msg(Action::Close)));
        Some(card.child(body).child(foot).into())
    }
}

// Tern counts a non-choice value as an answer. Use this value only to
// enable its controls; Collab submits the original draft, not Tern's map.
fn tern_answer(answer: &Answer, multi: bool) -> Option<ui::QuestionAnswer> {
    let custom = (!answer.other.trim().is_empty()).then(|| format!("{CUSTOM}{}", answer.other));
    let mut values = answer.selected.iter().map(usize::to_string).chain(custom);
    let first = values.next()?;
    Some(if multi { std::iter::once(first).chain(values).collect::<Vec<_>>().into() } else { first.into() })
}

fn primary(key: &str, label: &str, msg: Msg) -> ui::Button<Msg> {
    ui::button(label).key(key).variant(ui::ButtonVariant::Primary).on_click(msg)
}
