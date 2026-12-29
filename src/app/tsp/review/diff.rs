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

//! The Diff panel: a task's or a commit's change, a file at a time, with the
//! notes on its lines.

use super::*;

impl App {
    /// Task `id`'s change for the Diff panel, a file at a time: read from
    /// git once, as it opens.
    pub(in crate::app) fn open_diff(&mut self, id: i64) {
        let Some(TaskReview { commit, .. }) = self.reviews.iter().find(|review| review.id == id) else { return };
        let out = crate::runtime::server::git(&self.paths.root, &["diff", &format!("HEAD...{commit}")]).unwrap_or_default();
        // notes on an earlier done of it: its lines are others now
        self.notes.retain(|x| x.task != id || x.commit == *commit);
        if !matches!(self.panel, Some((Panel::Diff, _))) || self.diff.as_ref().is_none_or(|d| d.0 != Some(id)) {
            self.abandon_review_return();
        }
        self.diff = Some((Some(id), format!("task {id}"), split_diff(&out), 0));
        self.remember_review_panel(Some(Panel::Diff));
        self.panel = Some((Panel::Diff, 0));
    }

    /// The Diff panel: the files at the left with their +/− lines, the
    /// picked one's diff at the right, Approve and Send back under them.
    pub(in crate::app::tsp) fn diff_panel(&self) -> Option<Node<Msg>> {
        let (id, head, files, pick) = self.diff.as_ref()?;
        let paths: Vec<_> = files.iter().map(|(path, ..)| path.clone()).collect();
        let task = *id;
        let web_task = task.filter(|_| self.surface.browser);
        let notes = self.notes.iter().filter(|note| Some(note.task) == task);
        let caption = head.clone();
        let items = files.iter().enumerate().map(|(n, (path, _, lines))| {
            let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
            let item = ui::item(name.to_owned()).key(n).detail(dir.to_owned()).value(lines.clone());
            if web_task.is_some() && notes.clone().any(|note| note.path == *path) { item.prop("icon", "pen") } else { item }
        });
        let list = ui::list().key("files").selected(format!("layer.diff.body.split.files.{pick}")).children(items).on_select(move |s| {
            s.rsplit('.')
                .next()
                .and_then(|n| n.parse::<usize>().ok())
                .and_then(|n| paths.get(n))
                .map_or(Msg::Ignore, |path| Msg::DiffPath(task, caption.clone(), path.clone()))
        });
        let mut note_line = None;
        let shown: Node<Msg> = match (files.get(*pick), task) {
            // a task in review's lines, as omp's code review: a click on
            // one writes a note on it, shown under it
            (Some((path, patch, _)), Some(task)) => {
                let target = std::sync::Arc::new(DiffTarget { task, path: path.clone(), patch: patch.clone() });
                let mut items: Vec<Node<Msg>> = Vec::new();
                let file_notes = notes.clone().filter(|x| x.path == *path);
                for (n, (mark, num, text)) in patch_rows(patch).into_iter().enumerate() {
                    let Some(num) = num else {
                        items.push(ui::item(vec![Span::new(text).style("mono")]).key(format!("r{n}")).disabled(true).prop("tone", "info").into());
                        continue;
                    };
                    let tone = match mark {
                        '+' => "toolDiffAdded mono",
                        '-' => "toolDiffRemoved mono",
                        _ => "toolDiffContext mono",
                    };
                    let label = vec![Span::new(format!("{mark} ")).style(tone), Span::new(text).style("mono")];
                    if self.noting.as_ref().is_some_and(|(row, _)| *row == n) {
                        note_line = Some(num);
                    }
                    // its own click: the list's select reaches collab only with the next key
                    items.push(
                        ui::item(label)
                            .key(format!("l{n}"))
                            .value(vec![Span::new(num.to_string()).style("muted mono")])
                            .on_click(Msg::DiffLine(target.clone(), n))
                            .into(),
                    );
                    for note in file_notes.clone().filter(|x| x.row == n) {
                        items.push(
                            ui::item(note.text.clone()).key(format!("n{n}.{}", items.len())).disabled(true).prop("icon", "pen").prop("tone", "warning").into(),
                        );
                    }
                }
                let mut lines = ui::list().key("lines").role(screen_role!(self.surface.browser, "review.diff")).prop("grow", 1).children(items);
                if let Some((row, _)) = self.noting {
                    lines = lines.selected(format!("layer.diff.body.split.lines.l{row}"));
                }
                lines.into()
            }
            (Some((path, patch, _)), None) => {
                ui::scroll().key("patch").prop("grow", true).child(ui::diff().key("d").text(patch.clone()).path(path.clone())).into()
            }
            (None, _) => {
                let empty = ui::empty(crate::app::empty::DIFF).key("none");
                if web_task.is_some() { empty.prop("icon", "diff").into() } else { empty.into() }
            }
        };
        // As in Branch: in a narrow window the files go over the diff, not beside it.
        let dir = if self.surface.cols != 0 && self.surface.cols < 110 { ui::SplitDir::Col } else { ui::SplitDir::Row };
        let split = ui::split().key("split").dir(dir).sizes(vec![0.28, 0.72]).prop("grow", 1).child(list).child(shown);
        let mut body = ui::col().key("body").prop("grow", 1).gap(ui::Gap::Md).child(split);
        // the note on the line picked, Enter adds it
        if let (Some((row, _)), Some((path, patch, _))) = (&self.noting, files.get(*pick)) {
            let num = if task.is_some() { note_line } else { patch_rows(patch).get(*row).and_then(|r| r.1) };
            let at = num.map_or(String::new(), |n| format!("{path}:{n}"));
            let mut field = ui::editor()
                .key("note")
                .text(self.input.text().to_owned())
                .cursor(self.input.text()[..self.input.cursor()].encode_utf16().count())
                .placeholder(format!("A note on {at}: Enter adds it, Esc drops it"))
                .variant(ui::InputVariant::Field)
                .max_lines(4u32)
                .sendable(true)
                .on_send(|t| Msg::Send(t.to_owned()))
                .on_focus(Msg::FocusField(NOTE))
                .on_edit(|e| Msg::Edit(e.from, e.to, e.text.clone(), e.cursor, e.len))
                .on_undo(Msg::Undo(self.draft_field()));
            if web_task.is_some() {
                field = field.placeholder(format!("A note on {at}")).prop("reviewTarget", at);
            }
            body = body.child(field);
        }
        // a task in review's verdict; a commit has none. Its notes go with
        // the note the composer then asks for
        let review = web_task.and_then(|id| self.task_review(id));
        let acts = task.map(|id| {
            let noted = notes.count();
            let with = match noted {
                0 => String::new(),
                1 => " · 1 note".to_owned(),
                n => format!(" · {n} notes"),
            };
            let approve = ui::button(format!("Approve{with}")).key("ok").on_click(Msg::Review(id, "ok".into()));
            let back = ui::button(format!("Send back{with}")).key("back").on_click(Msg::Review(id, "back".into()));
            let step = if self.noting.is_some() { NOTE_STEP } else { LINE_STEP };
            review_foot((!files.is_empty()).then_some(step)).child(back).child(approve.variant(ui::ButtonVariant::Primary))
        });
        let mut panel = ui::overlay()
            .key("diff")
            .head(format!("{head} · {} file{}", files.len(), if files.len() == 1 { "" } else { "s" }))
            .size(ui::OverlaySize::Full)
            .modal(true)
            .prop("actions", serde_json::json!({"outside": "close"}))
            .on_action("close", Msg::ClosePanel)
            .child(body)
            .end(close_x(self.noting.is_none()));
        if let Some(acts) = acts {
            panel = panel.foot(acts);
        }
        if let Some(id) = web_task {
            panel = panel.role("collab.view.review.task").prop("reviewTitle", format!("Task {id}"));
            if let Some(review) = review {
                panel = panel
                    .prop("actor", self.member_mark(&review.owner))
                    .prop("reviewSubject", review.title.clone())
                    .prop("reviewState", review.web_state(&self.opts.human))
                    .prop("meta", if files.is_empty() { "0 files +0 −0" } else { &review.summary });
                if let Some(reviewer) = &review.reviewer {
                    panel = panel.prop("reviewer", reviewer.clone());
                }
            }
        }
        Some(panel.into())
    }
}
