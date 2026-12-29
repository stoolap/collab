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

//! The Plan panel: a plan's rows with their notes, the person's verdict on
//! it, and the buttons under a plan in the stream.

use super::*;
use crate::app::tsp::web_screen::{StartDialog, StartScreen};

impl App {
    /// Review on plan post `i`: the Plan panel, with the notes written on
    /// it before; another plan's go.
    pub(in crate::app) fn open_plan(&mut self, i: usize) {
        if self.review.cancel_plan != Some(self.entries[i].post) {
            self.review.cancel_plan = None;
        }
        if !matches!(self.panel, Some((Panel::Plan, _))) || self.plan.as_ref().is_none_or(|p| p.0 != i) {
            self.abandon_review_return();
        }
        if self.plan.as_ref().is_none_or(|p| p.0 != i) {
            self.plan = Some((i, Vec::new()));
        }
        self.remember_review_panel(Some(Panel::Plan));
        self.panel = Some((Panel::Plan, 0));
    }

    /// Under a plan, or the notice that it waits: Approve at once while
    /// the person has not answered it, Review to note its rows.
    pub(in crate::app::tsp) fn with_plan_buttons(&self, message: ui::Message<Msg>, p: usize) -> ui::Message<Msg> {
        let review = ui::button("Review").key("review").size(ui::ButtonSize::Sm).on_click(Msg::Plan(p));
        let row = buttons_row("plan");
        if let Some(reason) = self.closed_plan(self.entries[p].post) {
            return message.child(row.child(ui::text(reason)));
        }
        if self.plan_waiting(p) {
            let e = &self.entries[p];
            if self.surface.browser {
                return message.prop("approvalPending", true).child(
                    ui::row().key("plan").role("collab.view.plan.approval").child(ui::text("Needs your approval").key("status")).child(
                        ui::row()
                            .key("actions")
                            .child(review.variant(ui::ButtonVariant::Quiet))
                            .child(ui::button("Send back").key("back").on_click(Msg::PlanBack(e.serial)))
                            .child(
                                ui::button("Approve")
                                    .key("approve")
                                    .variant(ui::ButtonVariant::Primary)
                                    .keys(vec!["enter"])
                                    .on_click(Msg::PlanApprove(e.serial)),
                            ),
                    ),
                );
            }
            // tern's own approval card, as a member's permission ask has
            // (tern docs elements/work): Send back opens the plan with its
            // field for why
            let ask = ui::node("tool")
                .key(format!("approve{}", e.serial))
                .prop("name", "plan")
                .prop("title", format!("@{}'s plan #{}", e.who, e.post))
                .prop("status", "ask")
                .prop("confirm", "card")
                .prop("ask", serde_json::json!({ "allow": "Approve", "deny": "Send back", "always": false }))
                .on_action("allow", Msg::PlanApprove(e.serial))
                .on_action("deny", Msg::PlanBack(e.serial));
            return message.child(ui::col().key("plan").child(ask).child(row.child(review)));
        }
        message.child(row.child(review))
    }

    /// The plan to review from this post or its approval notice.
    pub(crate) fn plan_review_at(&self, p: usize) -> Option<usize> {
        let e = &self.entries[p];
        if !crate::app::is_plan(e) {
            return self.approval_plan(e);
        }
        if self.review.closed_plans.contains_key(&e.post) || self.review.cancellable_plans.contains(&e.post) {
            return Some(p);
        }
        if self.plan_waiting(p) || (e.kind == Kind::Post { to_me: true } && self.review.formal_plans.contains_key(&e.post)) {
            return Some(p);
        }
        let mut named = false;
        // as the hub addresses: a name in a quote or code is an example
        crate::runtime::hub::for_each_addressed(&e.text, |m| named |= m == self.opts.human);
        (named || self.answers_mine(&e.who, &e.text)).then_some(p)
    }

    /// Plan entry `p` waits for the person's verdict, not a chat reply.
    pub(crate) fn plan_waiting(&self, p: usize) -> bool {
        self.entries.get(p).is_some_and(|e| crate::app::is_plan(e) && self.review.formal_plans.get(&e.post) == Some(&true))
    }

    /// The Plan panel's verdict: one post to the plan's author answering
    /// it, each noted row quoted with its note; Send back needs a note.
    pub(in crate::app) fn plan_verdict(&mut self, ok: bool) {
        if self.review.cancel_plan.is_some() || !self.plan.as_ref().is_some_and(|(p, _)| self.plan_waiting(*p)) {
            return;
        }
        // Send back first opens its field under the plan, with the note on
        // the whole plan written before; a line's note being written is kept
        let back = self.noting.as_ref().is_some_and(|n| n.0 == Self::PLAN_BACK);
        if !ok && !back {
            let Some((_, notes)) = &mut self.plan else { return };
            let before = notes.iter().position(|n| n.0 == Self::PLAN_BACK).map(|k| notes.remove(k).1);
            if self.noting.is_some() {
                self.add_note();
            }
            self.note_at(Self::PLAN_BACK);
            self.input.set(before.unwrap_or_default());
            return;
        }
        // an empty field sends nothing back without a line's note
        if !ok && self.input.text().trim().is_empty() && self.plan.as_ref().is_none_or(|p| p.1.is_empty()) {
            return;
        }
        self.reply_to_plan(Some(ok));
    }

    pub(in crate::app) fn send_plan_notes(&mut self) {
        if self.plan.as_ref().is_some_and(|(p, _)| !self.plan_waiting(*p)) {
            self.reply_to_plan(None);
        }
    }

    pub(in crate::app) fn plan_cancel_action(&mut self, post: i64, confirm: Option<bool>) {
        if !matches!(self.panel, Some((Panel::Plan, _))) || !self.plan.as_ref().is_some_and(|(i, _)| self.entries[*i].post == post) {
            return;
        }
        match confirm {
            None if self.noting.is_none() && self.review.cancellable_plans.contains(&post) => self.review.cancel_plan = Some(post),
            Some(ok) if self.review.cancel_plan == Some(post) => {
                self.review.cancel_plan = None;
                if ok {
                    self.cancel_plan(post);
                }
            }
            _ => {}
        }
    }

    fn reply_to_plan(&mut self, verdict: Option<bool>) {
        // a note written but not yet added goes with them
        if self.noting.is_some() {
            self.add_note();
        }
        let Some((i, mut notes)) = self.plan.take_if(|p| verdict == Some(true) || !p.1.is_empty()) else { return };
        // the note on the whole plan first, then the lines' in their order
        notes.sort_by_key(|n| n.0 != Self::PLAN_BACK);
        // one from plan mode approved already, whose author went on with
        // it: not approved again
        let post = self.entries[i].post;
        let formal = if verdict.is_some() {
            match self.hub.read(|s| s.parsed_plan(post)) {
                Ok(Some(crate::store::PlanState { author, step, .. })) => {
                    let closed = step.closed_message().or_else(|| {
                        (step == crate::store::PlanStep::Approved).then(|| format!("plan #{post} is approved already: @{author} left plan mode with it"))
                    });
                    if let Some(closed) = closed {
                        self.close_review_panel();
                        return self.info(closed);
                    }
                    true
                }
                Ok(None) => false,
                Err(e) => return self.error(format!("Could not read plan #{post}: {e}")),
            }
        } else {
            false
        };
        let e = &self.entries[i];
        let rows = plan_rows(&e.detail);
        let mut text = format!("@{} re://{}", e.who, e.post);
        if verdict == Some(true) {
            text.push_str(if notes.is_empty() { " approved." } else { " approved, with notes:" });
        }
        for (row, note) in &notes {
            let quoted: String = rows.get(*row).into_iter().flat_map(|r| r.lines()).map(|l| format!("> {l}\n")).collect();
            text.push_str(&format!("\n\n{quoted}{note}"));
        }
        // a plan from plan mode: approved, its author leaves plan mode
        if let Some(ok) = verdict
            && formal
            && !self.plan_followup(post, ok, &mut text)
        {
            self.close_review_panel();
            return;
        }
        self.close_review_panel();
        self.submit_text(&text, false);
    }

    /// The Plan panel: the plan's rows, a click on one writes a note on
    /// it, shown under it; Approve and Send back answer it.
    pub(in crate::app::tsp) fn plan_panel(&self) -> Option<Node<Msg>> {
        let (i, notes) = self.plan.as_ref()?;
        let e = &self.entries[*i];
        if self.review.cancel_plan == Some(e.post) {
            let heading = plan_rows(&e.detail).into_iter().next().and_then(|row| Some(format!(" · {}", row.strip_prefix("# ")?)));
            let keep = Msg::PlanCancel(e.post, Some(false));
            let parts = StartDialog {
                title: &format!("Cancel plan #{}?", e.post),
                context: Some(ui::text(format!("Plan of @{}{}", e.who, heading.unwrap_or_default())).key("of").into()),
                notice: None,
                content: vec![ui::text(format!("@{} will not start this work or submit a revised plan.", e.who)).key("lost").into()],
                main: Some(ui::button("Cancel plan").key("confirm").on_click(Msg::PlanCancel(e.post, Some(true)))),
                danger: true,
                secondary: Vec::new(),
                exit: keyed("Keep plan", KeyEvent::from(KeyCode::Esc)).key("back").on_click(keep.clone()),
                foot: None,
                wide: false,
            };
            return Some(StartScreen::overlay("cancel-plan", parts, keep, self.surface.browser));
        }
        let waiting = self.plan_waiting(*i);
        let web = self.surface.browser;
        let back = self.noting.as_ref().is_some_and(|n| n.0 == Self::PLAN_BACK);
        let mut items: Vec<Node<Msg>> = Vec::new();
        // the note on the whole plan, kept when a line was clicked meanwhile
        for (k, (_, note)) in notes.iter().filter(|x| x.0 == Self::PLAN_BACK).enumerate() {
            items.push(ui::item(note.clone()).key(format!("back{k}")).disabled(true).prop("icon", "pen").prop("tone", "warning").into());
        }
        for (n, row) in plan_rows(&e.detail).into_iter().enumerate() {
            let item = if web {
                ui::item(row).value((n + 1).to_string())
            } else {
                // a code block's lines, not its fences
                let label = if row.trim_start().starts_with("```") {
                    vec![Span::new(row.lines().filter(|l| !l.trim_start().starts_with("```")).collect::<Vec<_>>().join("\n")).style(ui::Token::Code)]
                } else {
                    md_spans(&row)
                };
                ui::item(label)
            };
            items.push(item.key(format!("l{n}")).on_click(Msg::PlanLine(n)).into());
            for (k, (_, note)) in notes.iter().filter(|x| x.0 == n).enumerate() {
                items.push(ui::item(note.clone()).key(format!("n{n}.{k}")).disabled(true).prop("icon", "pen").prop("tone", "warning").into());
            }
        }
        let mut lines = ui::list().key("lines").prop("grow", 1).children(items);
        if web {
            lines = lines.role("collab.view.review.plan.lines");
        }
        if let Some((row, _)) = self.noting
            && !back
        {
            lines = lines.selected(format!("layer.plan.body.lines.l{row}"));
        }
        let mut body = ui::col().key("body").prop("grow", 1).gap(ui::Gap::Md).child(lines);
        if let Some((row, _)) = self.noting {
            let post = e.post;
            let placeholder = match back {
                true => "Why it goes back: Enter sends it back, Esc cancels".to_owned(),
                false if web => format!("A note on line {}", row + 1),
                false => format!("A note on line {}: Enter adds it, Esc drops it", row + 1),
            };
            let mut field = ui::editor()
                .key(format!("note{post}"))
                .text(self.input.text().to_owned())
                .cursor(self.input.text()[..self.input.cursor()].encode_utf16().count())
                .placeholder(placeholder)
                .variant(ui::InputVariant::Field)
                .max_lines(4u32)
                .sendable(true)
                .on_send(move |t| if back { Msg::PlanSendBack(post, t.to_owned()) } else { Msg::Send(t.to_owned()) })
                .on_focus(Msg::FocusField(PLAN_NOTE))
                .on_edit(|e| Msg::Edit(e.from, e.to, e.text.clone(), e.cursor, e.len))
                .on_undo(Msg::Undo(self.draft_field()));
            if web {
                field = field.prop("reviewTarget", if back { "Whole plan".to_owned() } else { format!("Line {}", row + 1) });
            }
            body = body.child(field);
        }
        let with = match notes.len() {
            0 => String::new(),
            1 => " · 1 note".to_owned(),
            n => format!(" · {n} notes"),
        };
        // what to do now, in one line
        let step = match &self.noting {
            Some(_) if back => "Write why it goes back, then Send back · Esc cancels",
            Some(_) => NOTE_STEP,
            None => LINE_STEP,
        };
        // in the Send back field, sending needs its text or a line's note
        let empty = back && self.input.text().trim().is_empty() && notes.is_empty();
        let mut acts = review_foot(Some(step));
        if self.review.cancellable_plans.contains(&e.post) {
            acts = acts.child(
                ui::button("Cancel plan…")
                    .key(format!("cancel{}", e.post))
                    .variant(ui::ButtonVariant::Quiet)
                    .tone(Tone::Error)
                    .disabled(self.noting.is_some())
                    .on_click(Msg::PlanCancel(e.post, None)),
            );
        }
        acts = if waiting {
            let send = ui::button(format!("Send back{with}")).key(format!("back{}", e.post)).disabled(empty).on_click(Msg::PlanVerdict(e.post, false));
            let approve = ui::button(format!("Approve{with}")).key(format!("ok{}", e.post)).on_click(Msg::PlanVerdict(e.post, true));
            // Enter in its field sends it back. The two keep their places:
            // a second press on Send back must not find Approve there.
            if back {
                acts.child(send.keys(vec!["enter"]).variant(ui::ButtonVariant::Primary)).child(approve)
            } else {
                acts.child(send).child(approve.variant(ui::ButtonVariant::Primary))
            }
        } else {
            let send = ui::button(format!("Send notes{with}")).key("notes").disabled(notes.is_empty()).on_click(Msg::PlanNotes);
            acts.child(send.variant(ui::ButtonVariant::Primary))
        };
        if let Some(closed) = self.closed_plan(e.post) {
            body = body.child(ui::text(closed));
        }
        let mut panel = ui::overlay()
            .key("plan")
            .head(format!("Plan · @{} · #{}", e.who, e.post))
            .size(ui::OverlaySize::Full)
            .modal(true)
            .prop("actions", serde_json::json!({"outside": "close"}))
            .on_action("close", Msg::ClosePanel)
            .child(body)
            .foot(acts)
            .end(close_x(self.noting.is_none()));
        if web {
            use crate::store::PlanStep;
            panel = panel.role("collab.view.review.plan").prop("actor", self.member_mark(&e.who)).prop("reviewTitle", format!("Plan #{}", e.post));
            let state = match self.review.closed_plans.get(&e.post) {
                Some(PlanStep::Cancelled) => Some("cancelled"),
                Some(PlanStep::Replaced(_)) => Some("replaced"),
                _ if waiting => Some("yours"),
                _ => self.review.plan_verdicts.get(&e.post).map(|&ok| if ok { "approved" } else { "back" }),
            };
            if let Some(state) = state {
                panel = panel.prop("reviewState", state);
            }
        }
        Some(panel.into())
    }
}
