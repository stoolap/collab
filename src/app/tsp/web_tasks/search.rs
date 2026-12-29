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
use crate::app::history::inbox::search::{DEBOUNCE, Job, Query, Snippet, excerpt};
use crate::app::prompt::Prompt;
use crate::runtime::hub::Hub;

const LIMIT: usize = 50;
pub(super) const FIELD: &str = "layer.board.tasks.task-search";

#[derive(Default)]
pub(super) struct Search {
    pub(super) edit: Prompt,
    pub(super) rows: Vec<Value>,
    pub(super) keys: bool,
    pub(super) first: bool,
    revision: u64,
    job: Option<Job>,
    state: Option<&'static str>,
}

pub(crate) type Answer = Result<Option<Vec<Hit>>, String>;

pub(crate) struct Hit {
    task: PanelTask,
    field: &'static str,
    snippet: Option<Snippet>,
}

fn find(hub: &Hub, text: &str, cancelled: &dyn Fn() -> bool) -> stoolap::Result<Option<Vec<Hit>>> {
    let stop = || cancelled() || hub.is_stopping();
    if stop() {
        return Ok(None);
    }
    let query = Query::new(text);
    let mut found = Vec::new();
    if let Some(id) = query.number {
        let Some(task) = hub.read_until(stop, |s| s.panel_task_by_id(id)) else { return Ok(None) };
        if let Some(task) = task? {
            found.push(Hit { task, field: "id", snippet: None });
        }
    }
    let mut through = i64::MAX;
    while found.len() < LIMIT && !stop() {
        let Some(page) = hub.read_until(stop, |s| {
            let mut matched = Vec::new();
            let oldest = s.task_search_page(through, |id, fields| {
                if stop() {
                    return false;
                }
                if query.number != Some(id)
                    && let Some((field, snippet)) =
                        ["title", "owner", "Author", "Accept", "Note", "Handoff"].into_iter().zip(fields).find_map(|(field, text)| {
                            let (text, range) = query.visible_match(text)?;
                            let snippet = if matches!(field, "title" | "owner") { Snippet { text, matched: range } } else { excerpt(&text, range) };
                            Some((field, snippet))
                        })
                {
                    matched.push((id, field, snippet));
                }
                found.len() + matched.len() < LIMIT
            })?;
            for (id, field, snippet) in matched {
                if stop() {
                    break;
                }
                if let Some(task) = s.panel_task_by_id(id)? {
                    found.push(Hit { task, field, snippet: Some(snippet) });
                }
            }
            Ok::<_, stoolap::Error>(oldest)
        }) else {
            return Ok(None);
        };
        let Some(next) = page?.and_then(|id| id.checked_sub(1)) else { break };
        through = next;
    }
    Ok((!stop()).then_some(found))
}

impl Search {
    pub(super) fn field(&self) -> Node<Msg> {
        let query = self.edit.text();
        let mut input = ui::input()
            .key("task-search")
            .role("collab.view.tasks.search")
            .icon("search")
            .variant(ui::InputVariant::Field)
            .text(query.to_owned())
            .cursor(query[..self.edit.cursor()].encode_utf16().count())
            .placeholder("Search tasks")
            .prop("aria", "Search tasks")
            .clear(true)
            .on_action("clear", Msg::WebTask(Action::SearchClear))
            .on_focus(Msg::WebTask(Action::SearchFocus))
            .on_edit(|e| Msg::WebTask(Action::SearchEdit(e.from, e.to, e.text.clone(), e.cursor)));
        if self.edit.all() {
            input = input.anchor(0usize);
        }
        input.into()
    }

    pub(super) fn props(&self) -> Option<&'static str> {
        self.state
    }

    fn reset(&mut self) {
        *self = Self { revision: self.revision, ..Self::default() };
    }
}

impl App {
    pub(in crate::app) fn cancel_closed_task_search(&mut self) {
        if !matches!(self.panel, Some((Panel::Tasks, _))) {
            let search = &mut self.surface.web_tasks.get_mut().search;
            if search.keys || !search.edit.is_empty() {
                search.reset();
            }
        }
    }

    pub(in crate::app) fn stop_task_search(&mut self) {
        let search = &mut self.surface.web_tasks.get_mut().search;
        if search.job.take().is_some() {
            search.state = Some("stopped");
        }
    }

    pub(super) fn start_task_search(&mut self) {
        let search = &mut self.surface.web_tasks.get_mut().search;
        if let Some((cut, _)) = search.edit.text().char_indices().nth(256) {
            search.edit.set(search.edit.text()[..cut].to_owned());
        }
        search.revision = search.revision.wrapping_add(1);
        let revision = search.revision;
        search.rows.clear();
        search.job = None;
        let query = search.edit.text().trim().to_owned();
        search.state = (!query.is_empty()).then_some("pending");
        if query.is_empty() {
            return;
        }
        let Some(tx) = self.tx.clone() else {
            let answer = find(&self.hub, &query, &|| false).map_err(|error| error.to_string());
            return self.apply_task_search(answer);
        };
        match Job::start("task search", self.hub.clone(), DEBOUNCE, move |hub, stop| {
            let answer = find(hub, &query, stop).map_err(|error| error.to_string());
            if !stop() {
                let _ = tx.send(Ev::TaskSearch(revision, answer));
            }
        }) {
            Ok(job) => search.job = Some(job),
            Err(error) => self.apply_task_search(Err(error.to_string())),
        }
    }

    pub(in crate::app) fn task_search_ready(&mut self, revision: u64, answer: Answer) {
        let search = &mut self.surface.web_tasks.get_mut().search;
        if matches!(self.panel, Some((Panel::Tasks, _))) && search.revision == revision && search.job.take().is_some() {
            self.apply_task_search(answer);
        }
    }

    fn apply_task_search(&mut self, answer: Answer) {
        let (state, rows) = match answer {
            Ok(Some(hits)) => {
                let waits = self.hub.try_read_board(|_, waits| waits.clone()).unwrap_or_default();
                let rows = hits
                    .into_iter()
                    .map(|hit| {
                        let mut row = self.web_task_row(&hit.task, None, &[], &waits);
                        let (before, marked, after) = hit.snippet.as_ref().map_or_else(
                            || ("".to_owned(), format!("#{}", hit.task.id), "".to_owned()),
                            |s| (s.text[..s.matched.start].to_owned(), s.text[s.matched.clone()].to_owned(), s.text[s.matched.end..].to_owned()),
                        );
                        row["match"] = json!({"field":hit.field,"before":before,"marked":marked,"after":after});
                        row
                    })
                    .collect();
                ("ready", rows)
            }
            Ok(None) => ("stopped", Vec::new()),
            Err(error) => {
                crate::log!("collab: Tasks search: {error}");
                ("failed", Vec::new())
            }
        };
        let search = &mut self.surface.web_tasks.get_mut().search;
        search.state = Some(state);
        search.rows = rows;
    }

    pub(in crate::app) fn task_search_key(&mut self, key: KeyEvent) -> Option<Effect> {
        if !self.surface.browser || !matches!(self.panel, Some((Panel::Tasks, _))) || self.surface.task_detail.is_some() {
            return None;
        }
        let search = &mut self.surface.web_tasks.get_mut().search;
        if key.code == KeyCode::Esc && !search.edit.is_empty() {
            return Some(self.on_msg(Msg::WebTask(Action::SearchClear)));
        }
        if !search.keys {
            return None;
        }
        if key.modifiers.is_empty() {
            match key.code {
                KeyCode::Enter => {
                    let id = search.rows.first().and_then(|row| row["id"].as_i64());
                    return Some(id.map_or_else(Effect::default, |id| self.on_msg(Msg::WebTask(Action::Detail(id)))));
                }
                KeyCode::Down | KeyCode::Up => {
                    if key.code == KeyCode::Down && !search.rows.is_empty() {
                        search.keys = false;
                        search.first = true;
                    }
                    return Some(Effect::default());
                }
                _ => {}
            }
        }
        let old = search.edit.text().to_owned();
        if search.edit.edit_key(key) {
            if old != search.edit.text() {
                self.start_task_search();
            }
            return Some(Effect::default());
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn sample() -> App {
        let mut app = App::offline(&["kite", "moss"]);
        app.opts.human = "kite".into();
        app.opts.name = Some("Paper Kite".into());
        app.surface.browser = true;
        app.panel = Some((Panel::Tasks, 0));
        app.hub.write(|s| {
            s.add_task(1, "İNCİ checklist", "kite", None, None).unwrap();
            s.add_task(42, "Write the report", "kite", Some(1), Some("Use a paper seal")).unwrap();
            s.claim(42, "moss", &mut String::new()).unwrap();
            s.done(42, "moss", Some("The archive is ready."), None, &mut String::new()).unwrap();
            s.add_task(43, "Use the draft from #42", "kite", None, None).unwrap();
            s.drop_task(43, "kite", "Replaced", &mut String::new()).unwrap();
            s.add_task(44, "Test the draft", "kite", None, None).unwrap();
            s.claim(44, "moss", &mut String::new()).unwrap();
            s.hand_off(44, "moss", "Use the blue fixture", &mut String::new()).unwrap();
            s.add_task(45, "Token sk-ant-SecretTest123456789012345678901234567890", "kite", None, None).unwrap();
        });
        app
    }

    #[test]
    fn web_tasks_search_finds_visible_fields_and_puts_the_id_first() {
        let app = sample();
        let find = |text| find(&app.hub, text, &|| false).unwrap().unwrap();
        for query in ["42", "#42"] {
            let hits = find(query);
            assert_eq!(hits.iter().map(|hit| (hit.task.id, &*hit.task.status)).collect::<Vec<_>>(), [(42, "done"), (43, "dropped")]);
            assert_eq!(hits[0].task.parent, Some(1));
            assert_eq!(hits[0].field, "id");
        }
        for (query, id, field, marked) in [
            ("inci", 1, "title", "İNCİ"),
            ("paper seal", 42, "Accept", "paper seal"),
            ("ARCHİVE", 42, "Note", "archive"),
            ("moss", 42, "owner", "moss"),
            ("kİte", 45, "Author", "kite"),
            ("blue fixture", 44, "Handoff", "blue fixture"),
        ] {
            let mut hits = find(query).into_iter();
            let hit = hits.next().unwrap();
            assert_eq!((hit.task.id, hit.field), (id, field));
            let snippet = hit.snippet.unwrap();
            assert_eq!(&snippet.text[snippet.matched], marked);
        }
        for query in ["report write", "ıncı", "SecretTest1234", "secret", "2"] {
            assert!(find(query).is_empty(), "{query}");
        }
    }

    #[test]
    fn web_tasks_search_cancels_before_and_between_pages() {
        let app = sample();
        app.hub.write(|s| {
            for id in 50..=400 {
                s.add_task(id, "Fold the map", "kite", None, None).unwrap();
            }
        });
        assert!(find(&app.hub, "map", &|| true).unwrap().is_none());
        let checks = Cell::new(0);
        assert!(
            find(&app.hub, "blue fixture", &|| {
                checks.set(checks.get() + 1);
                checks.get() >= 160
            })
            .unwrap()
            .is_none()
        );
        let hits = find(&app.hub, "fold the map", &|| false).unwrap().unwrap();
        assert_eq!(hits.len(), LIMIT);
        assert_eq!((hits[0].task.id, hits[LIMIT - 1].task.id), (400, 351));
    }

    #[test]
    fn web_tasks_search_keeps_the_query_on_back_without_changing_tern_nodes() {
        let mut app = sample();
        let now = Instant::now();
        let tern = |app: &mut App| {
            app.surface.browser = false;
            app.view_for_tern(None, now).regions()[1].map(Node::to_json).unwrap()
        };
        let before = tern(&mut app);
        app.surface.browser = true;
        app.on_msg(Msg::WebTask(Action::SearchEdit(0, 0, "#42".into(), 3)));
        let props = |app: &App| app.web_tasks_panel("").to_json()["c"][0]["p"].clone();
        let list = props(&app);
        assert_eq!(list["searchState"], "ready");
        assert_eq!(list["searchRows"][0]["match"]["marked"], "#42");
        assert!(list.get("rows").is_none());
        app.tern_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(props(&app)["searchFirst"], true);
        app.on_msg(Msg::WebTask(Action::SearchFocus));
        app.tern_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(props(&app)["detail"]["row"]["id"], 42);
        app.on_msg(Msg::WebTask(Action::Back));
        assert_eq!(props(&app), list);
        assert_eq!(before, tern(&mut app));
        app.surface.browser = true;
        app.tern_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(props(&app).get("searchState").is_none());
        assert!(app.panel.is_some());
    }

    #[test]
    fn web_tasks_search_rejects_late_results_after_clear_stop_and_close() {
        let mut app = sample();
        let (tx, rx) = mpsc::channel();
        app.tx = Some(tx);
        let edit = |text: &str, to| Msg::WebTask(Action::SearchEdit(0, to, text.into(), text.len()));
        app.on_msg(edit("draft", 0));
        let old = app.surface.web_tasks.get_mut().search.revision;
        app.on_msg(edit("paper seal", 5));
        app.task_search_ready(old, Err("late answer".into()));
        let current = app.surface.web_tasks.get_mut().search.revision;
        let answer = loop {
            if let Ev::TaskSearch(revision, answer) = rx.recv_timeout(Duration::from_secs(3)).unwrap()
                && revision == current
            {
                break answer;
            }
        };
        app.task_search_ready(current, answer);
        assert_eq!(app.surface.web_tasks.get_mut().search.rows[0]["id"], 42);

        app.on_msg(edit("moss", 10));
        let revision = app.surface.web_tasks.get_mut().search.revision;
        app.on_msg(Msg::StopAll);
        app.task_search_ready(revision, Err("late answer".into()));
        let search = &app.surface.web_tasks.get_mut().search;
        assert_eq!(search.props(), Some("stopped"));
        assert_eq!(search.edit.text(), "moss");

        app.on_msg(edit("draft", 4));
        let revision = app.surface.web_tasks.get_mut().search.revision;
        app.task_search_ready(revision, Err("store error".into()));
        assert_eq!(app.surface.web_tasks.get_mut().search.props(), Some("failed"));
        app.on_msg(edit("kite", 5));
        let revision = app.surface.web_tasks.get_mut().search.revision;
        app.on_msg(Msg::ClosePanel);
        app.task_search_ready(revision, Err("late answer".into()));
        assert!(app.surface.web_tasks.get_mut().search.edit.is_empty());
        assert!(app.surface.web_tasks.get_mut().search.job.is_none());
    }

    #[test]
    #[ignore = "measure with a locked core"]
    fn web_tasks_search_latency() {
        let app = sample();
        app.hub.write(|s| {
            for id in 46..=4_040 {
                s.add_task(id, "Fold the map", "kite", None, Some("Use the standard report.")).unwrap();
            }
        });
        for query in ["#42", "paper seal"] {
            let mut samples = [0.0; 7];
            for sample in &mut samples {
                let start = Instant::now();
                let hits = find(&app.hub, query, &|| false).unwrap().unwrap();
                *sample = start.elapsed().as_secs_f64() * 1_000.0;
                assert_eq!(hits[0].task.id, 42);
            }
            samples.sort_by(f64::total_cmp);
            println!("4,000 tasks, {query:?}: {:.2} ms ({:.2}–{:.2})", samples[3], samples[0], samples[6]);
        }
    }
}
