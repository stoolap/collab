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
    Action, App,
    tsp::{Msg, buttons_row, choice_card, choice_rows},
};
use tern_sdk::{Node, ui};

pub(in crate::tui) const OTHER: &str = "dock.question.body.other";

impl App {
    pub(in crate::tui) fn tern_question_editing(&self) -> bool {
        self.question_drafts.edit.as_ref().is_some_and(|(id, _, _)| self.active_question().is_some_and(|card| card.id == *id))
            && self.asks.is_empty()
            && self.panel.is_none()
            && self.sign_in.is_none()
            && !self.tape
            && !self.close_screen.confirming
    }

    pub(in crate::tui) fn question_card(&self) -> Option<Node<Msg>> {
        let card = self.active_question()?;
        let id = card.id;
        let state = &self.question_drafts;
        let draft = state.drafts.get(&id);
        let page = draft.map_or(0, |d| d.page);
        let count = card.questions.len();
        let question = &card.questions[page];
        let answer = draft.and_then(|d| d.answers.get(page));
        let msg = |action| Msg::Question(id, page, action);
        let card = choice_card("question", format!("@{} asks · {} / {count}", card.member, page + 1));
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
                    .child(buttons_row(&format!("foot-{id}")).child(ui::button("Cancel edit").key("cancel").on_click(msg(Action::BackOther))).child(primary(
                        "save",
                        "Save answer",
                        msg(Action::SaveOther),
                    )))
                    .into(),
            );
        }
        let multi = question.multi;
        let item = ui::Question::new("answer", question.question.as_str())
            .description(if multi { "Select all that apply." } else { "Select one answer." })
            .multi(multi);
        let item = question
            .options
            .iter()
            .enumerate()
            .fold(item, |item, (n, option)| item.choice(ui::QuestionChoice::new(n.to_string(), option.label.as_str()).detail(option.description.as_str())));
        let mut rows = choice_rows(format!("options-{id}-{page}")).question(item).on_change(move |event| {
            let index = |value: &serde_json::Value| value.as_str().and_then(|s| s.parse().ok());
            let action = event
                .value
                .as_array()
                .filter(|_| multi)
                .and_then(|values| values.iter().map(index).collect::<Option<Vec<_>>>())
                .map_or_else(|| Action::Toggle(index(&event.value).unwrap_or(usize::MAX)), Action::ChooseMany);
            Msg::Question(id, page, action)
        });
        if let Some(a) = answer.filter(|a| !a.selected.is_empty()) {
            let picks = if multi {
                ui::QuestionAnswer::from(a.selected.iter().map(usize::to_string).collect::<Vec<_>>())
            } else {
                ui::QuestionAnswer::from(a.selected[0].to_string())
            };
            rows = rows.answers([("answer".into(), picks)]);
        }
        let mut tools = buttons_row(&format!("custom-actions-{id}")).child(ui::button("Other").key("edit").on_click(msg(Action::EditOther)));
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
        let mut foot = buttons_row(&format!("foot-{id}")).child(ui::button("Dismiss").key("dismiss").on_click(msg(Action::Close)));
        if page > 0 {
            foot = foot.child(ui::button("Back").key("back").on_click(msg(Action::Go(page - 1))));
        }
        foot = if page + 1 < count {
            foot.child(primary("next", "Next", msg(Action::Go(page + 1))))
        } else {
            foot.child(primary("send", "Send answers", msg(Action::Send)))
        };
        Some(card.child(body).child(foot).into())
    }
}

fn primary(key: &str, label: &str, msg: Msg) -> ui::Button<Msg> {
    ui::button(label).key(key).variant(ui::ButtonVariant::Primary).on_click(msg)
}
