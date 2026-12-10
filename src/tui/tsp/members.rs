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

//! The members in tern: the tray, a member's card and closer look, and
//! the model, effort, members and rewind pickers.

use super::*;

impl App {
    /// The members as tern's tray: a card each, in the group's order so
    /// none moves when another starts or ends a turn, then a card for each
    /// shell one runs in the background; quiet (its dots) while none works,
    /// asks or runs a shell.
    pub(super) fn tray(&self, board: &str) -> Node<Msg> {
        let members: Vec<&Agent> = self.agents.iter().filter(|a| !a.removed).collect();
        let quiet = self.quiet();
        let value = |a: &tern_sdk::wire::Action| a.value.as_ref().and_then(|v| v.as_str()).unwrap_or_default().to_owned();
        let jobs: Vec<(&Agent, &Job)> = members.iter().flat_map(|&a| a.jobs.iter().map(move |j| (a, j))).collect();
        let run = |a: &Agent, j: &Job| self.watched.get(&job_ref(a, j)).and_then(|r| r.as_deref());
        let peek = self.peek.as_deref().and_then(|n| match members.iter().find(|a| a.name == n) {
            Some(a) => Some(self.peek_at(a, board)),
            None => jobs.iter().find(|(a, j)| job_ref(a, j) == n).map(|&(a, j)| job_peek(a, j, run(a, j))),
        });
        let mut tray = ui::col()
            .key("tray")
            .role("omp.tray")
            .hidden(members.is_empty())
            .prop("quiet", quiet)
            .children(members.into_iter().map(|a| tray_card(a, self.hub.role(&a.name), board)))
            .children(jobs.into_iter().map(|(a, j)| job_card(a, j, run(a, j))))
            .children(self.subs().map(|(id, e)| sub_card(&self.agents[e.agent.unwrap_or_default()], id, e)));
        if let Some(peek) = peek {
            tray = tray.prop("peek", self.peek.clone()).child(peek);
        }
        tray.on_action_with("tray.peek", move |a| Msg::Peek(value(a)))
            .on_action_with("tray.open", move |a| Msg::Open(value(a)))
            .on_action_with("tray.stop", move |a| Msg::Stop(value(a)))
            .on_action_with("agent.steer", move |a| Msg::Steer(value(a)))
            .on_action_with("fleet.tape", move |a| Msg::Tape(value(a) == "on"))
            .into()
    }

    /// A tray card's Stop: a member's ends its turn; a background shell's
    /// or subagent's (name/id) asks its member's Claude Code to stop it by
    /// its task id, a shell's card going with the list that then comes, a
    /// subagent's with its report.
    pub(super) fn stop(&mut self, r: String) {
        let Some((name, id)) = r.split_once('/') else { return self.interrupt(&[r]) };
        let Some(i) = crate::runtime::agents::find(&self.agents, name) else { return };
        let job = self.agents[i].jobs.iter().find(|j| j.id == id).map(|j| (j.id.clone(), j.what.clone()));
        let sub = || {
            let e = &self.entries[*self.tools.get(id)?];
            Some((e.bg.clone().filter(|t| !t.is_empty())?, tool_line(&e.text).target.to_owned()))
        };
        let Some((task, what)) = job.or_else(sub) else { return };
        match self.agents[i].stop_job(&task) {
            Ok(()) => self.info(format!("stopping @{name}'s {what}")),
            Err(err) => self.error(format!("could not stop @{name}'s {what}: {err}")),
        }
    }

    /// Whether the tray is folded to its dots: no member works, asks or
    /// runs a shell or a subagent in the background.
    pub(super) fn quiet(&self) -> bool {
        !self.agents.iter().any(|a| !a.removed && (matches!(a.status, Status::Working | Status::Asking) || !a.jobs.is_empty())) && self.subs().next().is_none()
    }

    /// The subagents members sent to the background that still run, each
    /// with its Agent call's id, oldest first; none of a removed member.
    pub(in crate::tui) fn subs(&self) -> impl Iterator<Item = (&String, &super::super::Entry)> {
        let mut subs: Vec<_> = self
            .tools
            .iter()
            .map(|(id, &ix)| (id, &self.entries[ix]))
            .filter(|(_, e)| e.bg.is_some() && e.agent.is_some_and(|i| !self.agents[i].removed))
            .collect();
        subs.sort_by_key(|(_, e)| e.since);
        subs.into_iter()
    }

    /// The closer look at a member's card, inside the tray: its name, what
    /// it holds, its turn's time and its buttons, then the task it holds
    /// and its last tool calls, the running one timed live.
    fn peek_at(&self, a: &Agent, board: &str) -> Node<Msg> {
        let (status, _) = tray_status(a);
        let me = format!("@{}", a.name);
        let mut meta = vec![activity(a)];
        meta.extend(super::super::context_span(a.context, a.window).map(|(share, _)| format!("context {share}")));
        let mut meta = meta.join(" · ");
        with_cache_state(a, |cache| {
            if let Some((text, _)) = cache {
                meta.push_str(text);
            }
        });
        let mut head = ui::row()
            .key("head")
            .role("omp.tray.peek.head")
            .child(ui::text("").key("dot").role("omp.tray.dot").prop("status", status))
            .child(ui::text(me.clone()).key("name").role("omp.tray.name").prop("wrap", "none"))
            .child(
                ui::text(meta.replace('\n', " "))
                    .key("meta")
                    .role("omp.tray.peek.meta")
                    .prop("wrap", "none")
                    .prop("truncate", "end")
                    .prop("grow", 1)
                    .prop("shrink", 1),
            );
        if let Some(t) = a.doing_for().filter(|_| status == "running" || a.doing_since.is_some()) {
            head = head.child(ui::node("elapsed").key("time").role("omp.tray.time").prop("age", t.elapsed().as_millis() as u64));
        }
        head = head.child(ui::button("Open").key("open").keys(["enter"]).on_click(Msg::Open(a.name.clone())));
        if status == "running" {
            // a word into its turn: "!@name " in the composer cuts in
            head = head.child(ui::button("Steer").key("steer").on_click(Msg::Steer(a.name.clone())));
            head = head.child(ui::button("Stop turn").key("stop").on_click(Msg::Stop(a.name.clone())));
        }
        head = head.child(ui::button("×").key("close").on_click(Msg::Peek(String::new())));
        let mut peek = ui::col().key("peek").role("omp.tray.peek").prop("ref", a.name.clone()).child(head);
        let owned = board.lines().filter_map(board_item).find(|(_, state, _)| state.split([' ', ',']).next() == Some(me.as_str()));
        if let Some((id, _, title)) = owned {
            peek = peek.child(
                ui::text(format!("task {id} · {}", part_of(title).1)).key("task").role("omp.tray.peek.task").prop("wrap", "none").prop("truncate", "end"),
            );
        }
        // its last calls, newest first: the one at work shows unscrolled
        let i = crate::runtime::agents::find(&self.agents, &a.name);
        let all: Vec<usize> = (0..self.entries.len()).rev().filter(|&n| self.entries[n].agent == i && matches!(self.entries[n].kind, Kind::Tool(_))).collect();
        // what it has cost so far, as an inspector would say it (poll 11):
        // its tokens of its window, its spend, its calls in the stream, its
        // branch against the main checkout
        let mut facts = Vec::new();
        if a.window > 0 {
            facts.push(super::super::context_words(a));
        }
        if a.cost() > 0.0 {
            facts.push(format!("${:.2}", a.cost()));
        }
        facts.extend(super::super::requests(a));
        facts.extend(self.openai_limits(a));
        if !all.is_empty() {
            facts.push(format!("{} tool call{}", all.len(), if all.len() == 1 { "" } else { "s" }));
        }
        if let Some(&(ahead, behind)) = self.branches.get(&a.name) {
            facts.push(format!("collab/{} {}", a.name, super::super::ahead_behind(ahead, behind)));
        }
        if !facts.is_empty() {
            // dim as a span: tern draws no text's tone here
            let facts = ui::span(facts.join(" · ")).style(ui::Token::Dim);
            peek = peek.child(ui::text(facts).key("facts").prop("wrap", "none").prop("truncate", "end"));
        }
        let calls: Vec<usize> = all.into_iter().take(PEEK_CALLS).collect();
        if !calls.is_empty() {
            let rows = calls.into_iter().map(|n| {
                let e = &self.entries[n];
                let Kind::Tool(state) = e.kind else { unreachable!() };
                let line = tool_line(&e.text);
                let time = ui::node("elapsed").key("time").role("omp.tray.time");
                let (state, time) = match (state, e.took) {
                    (ToolState::Running, _) => ("run", time.prop("age", e.since.elapsed().as_millis() as u64)),
                    (ToolState::Failed, took) => ("err", time.prop("stopped", took.unwrap_or_default().as_millis() as u64)),
                    (_, took) => ("ok", time.prop("stopped", took.unwrap_or_default().as_millis() as u64)),
                };
                ui::row()
                    .key(n)
                    .role("omp.tray.ev")
                    .prop("state", state)
                    .child(ui::text(line.name.to_owned()).key("tool").role("omp.tray.ev.tool").prop("wrap", "none"))
                    .child(
                        ui::text(line.target.replace('\n', " "))
                            .key("text")
                            .role("omp.tray.ev.text")
                            .prop("wrap", "none")
                            .prop("truncate", "end")
                            .prop("grow", 1),
                    )
                    .child(time)
            });
            peek = peek.child(ui::col().key("tail").role("omp.tray.tail").children(rows));
        }
        peek.into()
    }

    /// A tray card's click: that member's sheet, or none when it already
    /// shows.
    pub(super) fn open(&mut self, name: &str) {
        // a background card's ref is its member's name, '/', its id: a
        // subagent's that took steps opens its steps
        let (name, id) = name.split_once('/').unwrap_or((name, ""));
        if !id.is_empty() && self.entries.iter().any(|e| e.under == id) {
            let open = self.panel.map(|(p, _)| p) == Some(Panel::Steps) && self.steps == id;
            self.steps = id.to_owned();
            self.panel = (!open).then_some((Panel::Steps, 0));
            return;
        }
        if let Some(i) = crate::runtime::agents::find(&self.agents, name) {
            self.panel = (self.panel.map(|(p, _)| p) != Some(Panel::Member(i))).then_some((Panel::Member(i), 0));
        }
    }

    /// A member as tern's `agent` row: its state, the task it holds, the
    /// tool it runs, its context, spend and turn time; its other tasks
    /// under it.
    pub(super) fn agent_row(&self, a: &Agent, board: &str) -> Node<Msg> {
        let status = match a.status {
            Status::Working => "running",
            Status::Asking | Status::NotStarted => "pending",
            Status::Idle => "idle",
            Status::Exited => "aborted",
        };
        let me = format!("@{}", a.name);
        let tasks = held(board, &me);
        // the task it holds; else its state, when no badge or tool line says it
        let task = match (tasks.first(), a.status) {
            (Some(t), _) => t.clone(),
            (None, Status::Working | Status::Asking) => String::new(),
            (None, _) => activity(a),
        };
        let mut badges = Vec::new();
        if self.waits_for_sign_in(&a.name) {
            badges.push(serde_json::json!({ "text": "waits for the user", "tone": "error" }));
        }
        if a.status == Status::Asking {
            badges.push(serde_json::json!({ "text": "asks you", "tone": "warning" }));
        }
        if a.looping() {
            badges.push(serde_json::json!({ "text": "loop", "tone": "warning" }));
        }
        let mut stats = serde_json::Map::new();
        if a.window > 0 {
            stats.insert("context".into(), (a.context as f64 / a.window as f64).into());
        } else if a.context > 0 {
            stats.insert("tokens".into(), a.context.into());
        }
        if a.cost() > 0.0 {
            stats.insert("cost".into(), a.cost().into());
        }
        if let Some(t) = a.doing_for() {
            stats.insert("age".into(), (t.elapsed().as_millis() as u64).into());
        }
        let mut row =
            ui::node("agent").key(a.name.clone()).prop("name", me).prop("status", status).prop("task", task).prop("badges", badges).prop("stats", stats);
        // its role as tern's agent type, dim after its name
        if let Some(r) = self.hub.role(&a.name) {
            row = row.prop("agent", r.name());
        }
        // what it runs now: "Bash cargo test" is the tool and its intent
        if a.status == Status::Working
            && let Some(doing) = &a.doing
        {
            let (tool, intent) = doing.split_once(' ').unwrap_or((doing, ""));
            row = row.prop("tool", serde_json::json!({ "name": tool.to_lowercase(), "intent": intent }));
        }
        // under it, as the ratatui panel's facts: its tokens of its window
        // and its branch, even with the main checkout too; a line, not the
        // row's badge and meter label, which tern cuts or does not draw
        let mut facts = Vec::new();
        if a.window > 0 {
            facts.push(super::super::context_words(a));
        }
        facts.extend(super::super::requests(a));
        facts.extend(self.openai_limits(a));
        if let Some(&(ahead, behind)) = self.branches.get(&a.name) {
            facts.push(format!("collab/{} {}", a.name, super::super::ahead_behind(ahead, behind)));
        }
        if !facts.is_empty() {
            // dim as a span: tern draws no text's tone here
            row = row.child(ui::text(ui::span(facts.join(" · ")).style(ui::Token::Dim)).key("facts"));
        }
        for (n, t) in tasks.iter().enumerate().skip(1) {
            row = row.child(ui::text(ui::span(t.clone()).style(ui::Token::Dim)).key(format!("t{n}")));
        }
        row
    }

    /// A member's run of tool calls, the latest at `i`: one line that
    /// folds open into a line per call.
    pub(super) fn run_trace(&self, i: usize) -> Node<Msg> {
        let e = &self.entries[i];
        // the run's calls are the member's latest tool calls before this one
        let mut calls: Vec<usize> =
            (0..i).rev().filter(|&j| self.entries[j].agent == e.agent && matches!(self.entries[j].kind, Kind::Tool(_))).take(e.run).collect();
        calls.reverse();
        calls.push(i);
        let lines: Vec<serde_json::Value> = calls
            .iter()
            .map(|&j| {
                let c = &self.entries[j];
                let l = tool_line(&c.text);
                let Kind::Tool(state) = c.kind else { unreachable!() };
                let mut line = serde_json::json!({ "id": j.to_string(), "title": l.name, "target": l.target, "status": tool_status(state) });
                if state == ToolState::Running {
                    line["age"] = (c.since.elapsed().as_millis() as u64).into();
                } else if let Some(t) = c.took {
                    line["took"] = (t.as_millis() as u64).into();
                }
                // a test or CI run's counts say more than its exit code
                if let Some(run) = &c.tests {
                    line["detail"] = run.summary().into();
                } else if !c.diffs.is_empty() {
                    line["detail"] = super::super::gitdiff::summary(&c.diffs).into();
                } else if let Some(jobs) = &c.ci {
                    line["detail"] = crate::tui::ci::summary(jobs).into();
                } else if let Some(d) = &c.diags {
                    line["detail"] = crate::tui::diags::summary(d).into();
                } else if let Some(m) = &c.matches {
                    line["detail"] = m.summary().into();
                } else if !l.why.is_empty() {
                    line["detail"] = l.why.into();
                }
                line
            })
            .collect();
        let Kind::Tool(state) = e.kind else { unreachable!() };
        let last = tool_line(&e.text);
        let mut t = ui::trace()
            .key(i)
            .prop("variant", "summary")
            .prop("status", tool_status(state))
            .prop("summary", format!("@{} · {} tool calls · {} {}", e.who, calls.len(), last.name, cut(last.target, 60)).trim_end())
            .prop("lines", lines)
            .on_toggle(move |c| Msg::Unfold(i, !c));
        // a line opens to its call's output; an old run's, once it is opened,
        // under any of its calls' keys: a run that grew has a later one
        let opened = calls.iter().any(|j| self.opened.contains(j));
        for &j in calls.iter().filter(|&&j| opened || self.carries(j)) {
            let out = output(&self.entries[j].detail);
            let out = (!out.is_empty()).then(|| output_node(&self.entries[j], out, "out".into()));
            // a command of several lines above its output, whole
            t = match (command_node(&self.entries[j]), out) {
                (Some(cmd), out) => t.child(ui::col().key(j.to_string()).child(cmd).children(out)),
                (None, Some(out)) => t.child(out.key(j.to_string())),
                (None, None) => t,
            };
        }
        if state == ToolState::Running {
            t = t.prop("age", e.since.elapsed().as_millis() as u64);
        }
        t.into()
    }

    /// The /rewind panel, as omp's rewind selector: member `i`'s messages,
    /// newest first, each its time and first line; the picked one whole in
    /// the preview. Enter, or a click on a row, goes back to before it.
    /// A picker's row for model `m`: an alias by the version it runs on,
    /// "anthropic/claude-opus-5-5", as a member on it said,
    /// else as its program last did.
    fn listed(&self, m: &str) -> String {
        let kind = crate::harness::Kind::of(Some(m));
        let f = kind.features();
        if m == "default" || !f.bare_aliases {
            return super::super::shown(m);
        }
        let Some(&(_, known)) = f.versions.iter().find(|(alias, _)| *alias == m) else { return super::super::shown(m) };
        // a member's own, run by the same program and of the same family
        // ("claude-opus-"): another company's model is not it
        let family = known.find(m).and_then(|at| known.get(..at + m.len() + 1));
        let seen = self
            .agents
            .iter()
            .filter(|a| a.harness == kind)
            .filter_map(|a| a.init.as_ref())
            .map(|x| x.model.as_str())
            .find(|v| family.is_some_and(|f| v.starts_with(f)));
        format!("{}{}", f.prefix, seen.unwrap_or(known))
    }

    /// The /model picker: the models member `i` can switch to, the one it
    /// is on picked and marked.
    pub(super) fn model_picker(&self, i: usize) -> Node<Msg> {
        use ui::PickerItem;
        let a = &self.agents[i];
        let on = a.model.as_deref().unwrap_or("default");
        let items: Vec<PickerItem> = self
            .picker_models()
            .map(|(m, name)| {
                if m == super::super::model_picker::EXTERNAL_STATUS {
                    return PickerItem { disabled: Some(true.into()), ..PickerItem::new(&m, name) };
                }
                if super::super::sign_in_choice(&m).is_some() {
                    return PickerItem::new(&m, name);
                }
                let mut item = PickerItem::new(&m, self.listed(&m));
                let mut detail = match m.as_str() {
                    "default" => self.opts.model.as_ref().map_or("Claude Code's own".to_owned(), |d| format!("collab's: {d}")),
                    _ => name,
                };
                if m == on {
                    detail = if detail.is_empty() { "now".into() } else { format!("{detail} · now") };
                }
                if !detail.is_empty() {
                    item.detail = Some(detail.into());
                }
                item.icon = Some(if m == on { "check" } else { "cpu" }.into());
                if m != "default" {
                    let provider = crate::harness::Kind::of(Some(&m)).features().icon;
                    item.mark = Some(serde_json::json!({ "text": m, "icon": provider }));
                }
                item
            })
            .collect();
        ui::picker()
            .key("model")
            .size(ui::PickerSize::Md)
            .title(format!("Model · @{}", a.name))
            .subtitle(self.model_picker_hint(i))
            .icon("cpu")
            .noun("models")
            .items(items)
            .selected(on.to_owned())
            .on_activate(|id| Msg::Model(id.to_owned()))
            .on_action("close", Msg::ClosePanel)
            .into()
    }

    /// The Members window, as omp's model selector:
    /// the members in the rail at the left, each by its avatar and a dot
    /// of its state; the picked one's models as rows, the one it runs on
    /// checked; in the preview its effort, its glyph and name over the
    /// levels by name, default then low to max, its own lit,
    /// over its row (state, task, context, spend). A click switches at once.
    pub(super) fn members_picker(&self) -> Node<Msg> {
        use ui::{PickerItem, Scope};
        let members: Vec<(usize, &Agent)> = self.agents.iter().enumerate().filter(|(_, a)| !a.removed).collect();
        let picked = members.iter().find(|(_, a)| Some(&a.name) == self.crew.as_ref()).or(members.first()).copied();
        let scopes: Vec<Scope> = members
            .iter()
            .map(|(_, a)| {
                let dot = match a.status {
                    Status::Working => ui::Tone::Success,
                    Status::Asking => ui::Tone::Warning,
                    Status::Exited if a.crashed => ui::Tone::Error,
                    Status::Idle | Status::NotStarted | Status::Exited => ui::Tone::Muted,
                };
                Scope {
                    id: a.name.clone(),
                    label: format!("@{}", a.name),
                    mark: Some(serde_json::json!({ "text": a.name })),
                    dot: Some(dot),
                    ..Default::default()
                }
            })
            .collect();
        let mut picker = ui::picker()
            .key("members")
            .size(ui::PickerSize::Lg)
            .title("Members")
            .icon("users")
            .noun("models")
            .scopes(scopes)
            .on_action_with("scope", |a| Msg::Crew(a.value.as_ref().and_then(|v| v.as_str()).unwrap_or_default().to_owned()))
            .on_action("close", Msg::ClosePanel);
        let Some((i, a)) = picked else {
            return picker.empty("no members").into();
        };
        let model = a.model.as_deref().unwrap_or("default");
        let effort = a.effort.as_deref().unwrap_or("default");
        let items: Vec<PickerItem> = self
            .picker_models()
            .map(|(m, name)| {
                if m == super::super::model_picker::EXTERNAL_STATUS {
                    return PickerItem { disabled: Some(true.into()), ..PickerItem::new(&m, name) };
                }
                if super::super::sign_in_choice(&m).is_some() {
                    return PickerItem::new(&m, name);
                }
                let mut item = PickerItem::new(&m, self.listed(&m));
                if m == "default" {
                    item.detail = Some(self.opts.model.as_ref().map_or("Claude Code's own".to_owned(), |d| format!("collab's: {d}")).into());
                    item.icon = Some("settings".into());
                } else {
                    item.detail = (!name.is_empty()).then(|| name.into());
                    let provider = crate::harness::Kind::of(Some(&m)).features().icon;
                    item.mark = Some(serde_json::json!({ "text": m, "icon": provider }));
                }
                item
            })
            .collect();
        // the levels by name in a row of buttons, the member's lit, under
        // its glyph and name (the slider's 0-5 said nothing)
        let named = super::super::members_effort_label(a.harness, effort, "default, Claude Code's own");
        let mut head = ui::row().key("effort-head").gap(ui::Gap::Sm);
        if effort != "default" {
            head = head.child(ui::effort(effort));
        }
        let head = head.child(ui::text(vec![ui::span("Effort · ").style(ui::Token::Muted), ui::span(named).style(ui::Token::Strong)]));
        // default first, then low .. max, as small joined buttons so the six
        // fit the preview; each in its level's color, gray
        // blue purple magenta pink orange, the member's pressed and filled
        // with it (collab.css)
        let efforts = super::super::efforts_for(a.harness);
        let tabs = std::iter::once(&"default").chain(&efforts[..efforts.len() - 1]).fold(
            ui::buttons().key("effort").variant(ui::ButtonsVariant::Joined).size(ui::ButtonSize::Sm).label("Effort"),
            |b, &e| {
                let button = ui::button(e).key(e).role(format!("collab.effort.{e}")).variant(ui::ButtonVariant::Quiet).size(ui::ButtonSize::Sm);
                b.child(button.on(e == effort).on_click(Msg::SetEffort(i, e.to_owned())))
            },
        );
        // its role as its effort, none first: collab picks as before
        let role = self.hub.role(&a.name);
        let roles = super::super::ROLES.into_iter().fold(
            ui::buttons().key("role").variant(ui::ButtonsVariant::Joined).size(ui::ButtonSize::Sm).label("Role"),
            |b, r| {
                let label = r.map_or("none", crate::runtime::hub::Role::name);
                b.child(ui::button(label).key(label).variant(ui::ButtonVariant::Quiet).size(ui::ButtonSize::Sm).on(r == role).on_click(Msg::SetRole(i, r)))
            },
        );
        let role_head = ui::text(vec![
            ui::span("Role · ").style(ui::Token::Muted),
            ui::span(role.map_or("none", crate::runtime::hub::Role::name)).style(ui::Token::Strong),
        ]);
        // two groups, apart as the member row is from them
        let pick = ui::col()
            .key("effort-pick")
            .gap(ui::Gap::Lg)
            .child(ui::col().key("effort-group").child(head).child(tabs))
            .child(ui::col().key("role-group").child(role_head).child(roles));
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let route = if a.harness != crate::harness::Kind::OpenAi {
            ""
        } else if self.uses_api(a) {
            " · API"
        } else {
            " · plan"
        };
        picker = picker
            .scope(a.name.clone())
            .subtitle(format!("@{} runs on {} at {effort} effort{route}; a click switches it", a.name, self.model_of(i)))
            .items(items)
            .current(vec![model.to_owned()])
            .selected(model.to_owned())
            .on_select(move |m| Msg::SetModel(i, m.to_owned()))
            .child(ui::col().key("member").gap(ui::Gap::Sm).child(pick).child(self.agent_row(a, &board)));
        picker.into()
    }

    /// The /effort picker, as omp's thinking selector: the levels member
    /// `i` can think at, each with a bar of its depth (default none), the
    /// one it is at picked and marked.
    pub(super) fn effort_picker(&self, i: usize) -> Node<Msg> {
        use ui::{PickerColumn, PickerItem};
        let a = &self.agents[i];
        let on = a.effort.as_deref().unwrap_or("default");
        let efforts = super::super::efforts_for(a.harness);
        let levels = efforts.len() - 1;
        let items: Vec<PickerItem> = efforts
            .iter()
            .enumerate()
            .map(|(n, &e)| {
                let mut item = PickerItem::new(e, e);
                let mut detail = if e == "default" { super::super::members_effort_label(a.harness, e, "Claude Code's own").to_owned() } else { String::new() };
                if e == on {
                    detail = if detail.is_empty() { "now".into() } else { format!("{detail} · now") };
                }
                if !detail.is_empty() {
                    item.detail = Some(detail.into());
                }
                if e != "default" {
                    item.facts.insert("depth".into(), ((n + 1) as f64 / levels as f64).into());
                }
                item.icon = Some(if e == on { "check" } else { "brain" }.into());
                item
            })
            .collect();
        ui::picker()
            .key("effort")
            .size(ui::PickerSize::Md)
            .title(format!("Effort · @{}", a.name))
            .subtitle("How hard it thinks: more is slower and costs more; its prompt cache stays".to_owned())
            .icon("brain")
            .noun("levels")
            .items(items)
            .columns(vec![PickerColumn { id: "depth".into(), format: Some(ui::ColumnFormat::Bar), ..Default::default() }])
            .selected(on.to_owned())
            .on_activate(|id| Msg::Effort(id.to_owned()))
            .on_action("close", Msg::ClosePanel)
            .into()
    }

    pub(super) fn rewind_picker(&self, i: usize) -> Node<Msg> {
        use ui::PickerItem;
        let a = &self.agents[i];
        let items: Vec<PickerItem> = (0..a.turns.len())
            .rev()
            .map(|k| {
                let t = &a.turns[k];
                let mut item = PickerItem::new(k.to_string(), format!("{} · {}", t.at, super::super::first_line(&t.text)));
                item.icon = Some("history".into());
                item
            })
            .collect();
        let picked = self.rewind_pick.parse::<usize>().ok().filter(|&k| k < a.turns.len()).or(a.turns.len().checked_sub(1));
        let preview: Node<Msg> = match picked {
            Some(k) => ui::code(a.turns[k].text.clone()).key("text").into(),
            None => ui::empty("no message to go back to").key("none").into(),
        };
        let mut picker = ui::picker();
        // a click picks a row, opening one asks: going back cuts the
        // conversation
        if let Some((k, _)) = self.rewind_ask {
            picker = picker
                .confirm(ui::Confirm { text: self.rewind_question(i, k), act: Some("rewind".into()), label: Some("Rewind".into()) })
                .on_action("rewind", Msg::Rewind(k.to_string()))
                .on_action("cancel", Msg::RewindPick(k.to_string()));
        }
        picker
            .key("rewind")
            // collab.css keeps its rows off the head
            .role("collab.rewind")
            .size(ui::PickerSize::Lg)
            .preview(ui::PickerPreview::Side)
            .title(format!("Rewind @{}", a.name))
            .subtitle("Back to before a message; files stay as they are".to_owned())
            .icon("history")
            .noun("messages")
            .items(items)
            .selected(picked.map(|k| k.to_string()).unwrap_or_default())
            .on_select(|id| Msg::RewindPick(id.to_owned()))
            .on_activate(|id| Msg::RewindAsk(id.to_owned()))
            .on_action("close", Msg::ClosePanel)
            .child(preview)
            .into()
    }
}
