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

//! The stream's entries in tern: a post, a tool card, a notice's card or
//! its line on the rail.

use super::*;

/// A message with Tern's native copy button.
pub(super) fn with_copy(m: ui::Message<Msg>) -> ui::Message<Msg> {
    m.prop("actions", serde_json::json!([{"act": "copy"}]))
}

impl App {
    /// A tool call's card carries its output: it is among the last
    /// WITH_OUTPUT entries, or the person opened it.
    pub(super) fn carries(&self, i: usize) -> bool {
        i + WITH_OUTPUT >= self.entries.len() || self.opened.contains(&i)
    }

    /// Whether a notice of collab's stays a card: one that went wrong (a
    /// review sent back, a merge refused), a done waiting for the person's
    /// review or with a png. The rest are lines on a rail.
    pub(in crate::tui) fn boxed(&self, e: &super::super::Entry) -> bool {
        loud(e) == Some(ui::Token::Warning) || shot_of(e).is_some() || self.review_of(e).is_some()
    }

    /// A run of collab's notices as omp's steps: a line each on a hairline
    /// rail, its head and the task's title, cut to the line; one opens to
    /// its note. A dot of the notice's color: done for what went through,
    /// pending for what waits on someone until a later notice answers it,
    /// none for joins and claims.
    pub(super) fn rail(&self, run: &[usize]) -> Node<Msg> {
        let mut t = ui::trace().key(run[0]).prop("variant", "rail").prop("chatPart", "notice");
        // joins and leaves next to each other are one line, "@a, @b left;
        // @a, @b joined": a restart is not six steps
        let mut crowd: Vec<(&str, Vec<&str>)> = Vec::new();
        let mut crowd_at = 0;
        let said = |crowd: &[(&str, Vec<&str>)]| crowd.iter().map(|(verb, who)| format!("{} {verb}", who.join(", "))).collect::<Vec<_>>().join("; ");
        for &i in run {
            let e = &self.entries[i];
            if let Some((who, verb)) = presence(e) {
                if crowd.is_empty() {
                    crowd_at = i;
                }
                match crowd.last_mut() {
                    Some((v, names)) if *v == verb => names.push(who),
                    _ => crowd.push((verb, vec![who])),
                }
                continue;
            }
            if !crowd.is_empty() {
                t = t.line(ui::TraceLine::new(crowd_at.to_string(), said(&crowd)));
                crowd.clear();
            }
            // the head and the task's title; a quiet one (a task added or
            // claimed) as it is, "(part of 72)" no title
            let (head, title, _) = notice_parts(&e.text);
            let note = if loud(e).is_none() { String::new() } else { notice_note(&e.text) };
            // a done's text has no title: the task's own
            let title = done_task(e).and_then(|id| self.titles.get(&id)).map_or(title, String::as_str);
            let (text, rest) = match (loud(e), title.is_empty()) {
                (None, _) => {
                    let (first, rest) = e.text.split_once('\n').unwrap_or((&e.text, ""));
                    (first.to_owned(), rest)
                }
                (Some(_), false) => (format!("{head} · {title}"), note.as_str()),
                (Some(_), true) => match note.split_once('\n').unwrap_or((&note, "")) {
                    ("", rest) => (head.to_owned(), rest),
                    (first, rest) => (format!("{head} · {first}"), rest),
                },
            };
            let mut line = ui::TraceLine::new(i.to_string(), text);
            match loud(e) {
                Some(ui::Token::Success) => line = line.status("done"),
                // only while no later notice answered it
                Some(_) if !self.settled.contains(&e.post) => line = line.status("pending"),
                Some(_) => {}
                None => {}
            }
            t = t.line(line);
            // a done's "(the note); @x reviews it" without the parentheses
            let rest = rest.trim();
            let rest = match closing(rest) {
                Some(c) if e.topic == "done" && rest.starts_with('(') => format!("{}{}", &rest[1..c], &rest[c + 1..]),
                _ => rest.to_owned(),
            };
            if !rest.is_empty() {
                t = t.child(ui::md(rest).key(i.to_string()));
            }
        }
        if !crowd.is_empty() {
            t = t.line(ui::TraceLine::new(crowd_at.to_string(), said(&crowd)));
        }
        t.into()
    }

    /// A member's thoughts in a row as omp's: a line each on a rail, in
    /// italics, cut to the line, the first after who thought it; its
    /// mark, always shown, says one opens to the whole of it.
    pub(super) fn thoughts(&self, run: &[usize]) -> Node<Msg> {
        let mut t = ui::trace().key(run[0]).prop("variant", "rail").role("collab.thoughts");
        for (n, &i) in run.iter().enumerate() {
            let text = self.entries[i].text.trim();
            let first = thought_head(text);
            let line = if n == 0 { format!("@{} · {first}", self.entries[i].who) } else { first.to_owned() };
            t = t.line(ui::TraceLine::new(i.to_string(), line));
            t = t.child(ui::md(text.to_owned()).key(i.to_string()));
        }
        t.into()
    }

    /// A done notice's card with a line chart of each measurement its task
    /// has more than one of, first to last, its "q6 12.5 → 7.25 ms (3)"
    /// under it: what the change did, before the review.
    fn with_metrics(&self, e: &super::super::Entry, mut card: ui::Card<Msg>) -> ui::Card<Msg> {
        let Some(task) = done_task(e) else { return card };
        let charts = self.hub.measured(|all| {
            let measured = crate::store::measured_of(all, task).iter().filter(|m| m.values.len() > 1);
            measured
                .map(|m| {
                    let points: Vec<_> = m.values.iter().map(|&value| ui::Point { value, ..ui::Point::default() }).collect();
                    // small: a line in the card, not the card's bulk
                    let mut chart = ui::chart(ui::ChartKind::Line).size(ui::Size::Sm).series(points).summary(measure(m)).last(true);
                    if !m.unit.is_empty() {
                        chart = chart.unit(m.unit.clone());
                    }
                    chart.key(format!("metric.{}", m.name))
                })
                .collect::<Vec<_>>()
        });
        for chart in charts.into_iter().flatten() {
            card = card.child(chart);
        }
        card
    }

    /// Entry `i` as a node: a message, a tool card or a notice line.
    pub(super) fn node(&self, i: usize, continued: bool, latest: bool) -> Node<Msg> {
        let e = &self.entries[i];
        // each member's own colors, from its name: the same on every message
        let head = |m: ui::Message<Msg>, part: &str| {
            let m = m.key(i).prop("author", format!("@{}", e.who)).prop("time", e.at.clone()).prop("chatPart", part).prop("continued", continued);
            // Copy on hover; on the latest reply always
            let m = with_copy(m);
            let m = if latest { m.prop("reveal", "always") } else { m };
            // the person's own messages need no face
            if continued || e.kind == Kind::Mine { m } else { m.avatar(ui::avatar(e.who.clone()).seed(e.who.clone()).size(ui::AvatarSize::Sm)) }
        };
        // a member's words to the group and the person in a bubble, as the
        // person's own are
        let bubble = || head(ui::message(), "reply").prop("side", "start").variant(ui::MessageVariant::Bubble);
        let message = || -> Node<Msg> { bubble().child(ui::md(e.text.clone()).key("t")).into() };
        match e.kind {
            // its references set off as code, as they stood out in the composer
            Kind::Mine => head(ui::message(), "prompt").prop("side", "end").child(ui::md(super::super::refs::marked(&e.text)).key("t")).into(),
            Kind::Thinking => self.thoughts(&[i]),
            Kind::Post { to_me } => {
                // the post's kind goes by the time, quiet: "21:25 · finding"
                let m: Node<Msg> = match e.text.strip_prefix('[').and_then(|t| t.split_once("] ")) {
                    Some((kind, body)) => {
                        let m = bubble().prop("time", format!("{} · {kind}", e.at)).child(ui::md(body.to_owned()).key("t"));
                        // a plan, line by line to note and answer; from the
                        // notice that it waits for the person too
                        let plan = if kind == "plan" && e.post > 0 && self.plan_for_person(i) { Some(i) } else { self.approval_plan(e) };
                        if let Some(j) = plan { m.child(self.plan_buttons(j)).into() } else { m.into() }
                    }
                    None => message(),
                };
                // a bar down a post to the person, as the ratatui screen has (collab's sheet)
                let m = if to_me { m.prop("role", FOR_ME) } else { m };
                if to_me && self.unread.contains(&i) { m.prop("status", "for you") } else { m }
            }
            // closing words that repeat the member's post: one line, opened by a click
            // a short head that never wraps against the frame; the words
            // themselves in the padded body, their first lines showing
            Kind::Text if e.fold => head(ui::message(), "reply")
                .prop("side", "start")
                .child(
                    ui::card()
                        .key("fold")
                        .head("after its post")
                        .prop("collapsible", true)
                        .prop("collapsed", true)
                        .prop("preview", serde_json::json!({ "lines": 2 }))
                        .child(ui::md(e.text.clone()).key("t")),
                )
                .into(),
            Kind::Text => message(),
            Kind::Tool(_) if e.run > 0 && self.filter == Filter::All => self.run_trace(i),
            Kind::Tool(state) => {
                let status = tool_status(state);
                // a failure's last lines show in its body: its head does not
                // say the error again
                let out = if self.carries(i) { output(&e.detail) } else { "" };
                let tail = state == ToolState::Failed && e.diff.is_empty() && !out.is_empty();
                let mut t = timed(tool_card(&e.who, &e.text, status, e.run, !tail).key(i), e.since, e.took).on_toggle(move |c| Msg::Unfold(i, !c));
                // a search's head says what it found: "5 matches in 4 files"
                if let Some(m) = &e.matches {
                    t = t.prop("note", m.summary());
                }
                // a member's plan, open as a checklist: its items, not its output
                if let Some((note, list)) = todo_view(e) {
                    return t.prop("note", note).child(list);
                }
                // a subagent's head: its type, what it does while it runs,
                // the first line of its report once done
                if let Some((kind, doing)) = &e.sub {
                    if !kind.is_empty() {
                        t = t.prop("meta", [format!("@{}", e.who), kind.clone()]);
                    }
                    let note = match state {
                        ToolState::Running => doing.as_str(),
                        _ => output(&e.detail).lines().find(|l| !l.trim().is_empty()).unwrap_or_default(),
                    };
                    if !note.is_empty() {
                        t = t.prop("note", note);
                    }
                    // what it did, call by call, in its sheet
                    // (none for one kept from before a restart: its steps were not)
                    let steps = if e.call.is_empty() { 0 } else { self.entries.iter().filter(|s| s.under == e.call).count() };
                    if steps > 0 {
                        // first in its body, over the report (tern sends no
                        // action for a hover button of a tool's head)
                        let label = if steps == 1 { "1 step".to_owned() } else { format!("{steps} steps") };
                        t = t.child(ui::button(label).key("steps").size(ui::ButtonSize::Sm).on_click(Msg::Open(format!("{}/{}", e.who, e.call))));
                    }
                }
                if !e.diff.is_empty() {
                    // numbered lines in the file's colors
                    let path = tool_line(&e.text).target;
                    // the head names the line the change starts at: "lib.rs:5"
                    if let Some((Mark::At, at)) = e.diff.first()
                        && let Some(n) = at.strip_prefix("@@ line ")
                    {
                        t = t.prop("target", format!("{path}:{n}"));
                    }
                    t = t.child(ui::diff().hunks(diff_hunks(&e.diff)).path(path.to_owned()).key("diff"));
                    // a long one shows its start, and "N more lines" opens it
                    if e.diff.len() > EDIT_LINES + 2 {
                        t = t.prop("collapsible", true).prop("collapsed", true).prop("preview", serde_json::json!({ "lines": EDIT_LINES }));
                    }
                } else {
                    // folded even with nothing in it yet: tern cuts a folded
                    // head's command to one line, so its icon, who and time
                    // stay on that line
                    t = t.prop("collapsible", true).prop("collapsed", true);
                }
                // only a card that carries its output: every frame reads it
                if self.carries(i)
                    && let Some(cmd) = command_node(e)
                {
                    t = t.child(cmd);
                }
                if e.diff.is_empty() && !out.is_empty() {
                    t = t.child(output_node(e, out, "out".into()));
                    // a failed test, CI run or build shows what failed, any
                    // other failure its last lines
                    if state == ToolState::Failed && (e.tests.is_some() || e.ci.is_some() || e.diags.is_some()) {
                        t = t.prop("collapsed", false);
                    } else if state == ToolState::Failed {
                        t = t.prop("preview", serde_json::json!({ "tail": 3 }));
                    }
                }
                t
            }
            Kind::Ask(state) => {
                let status = match state {
                    AskState::Pending => "ask",
                    AskState::Allowed => "done",
                    AskState::Denied => "error",
                    AskState::Withdrawn => "cancelled",
                };
                let mut card = tool_card(&e.who, &e.text, status, 0, true).key(i);
                if let Some(body) = e.detail.strip_prefix(&format!("{}\n\n", e.text)) {
                    card = card.child(ui::md(body.to_owned()).key("body"));
                }
                card
            }
            Kind::Notice => match loud(e) {
                Some(tone) => {
                    let shot = shot_of(e).and_then(|p| Some((p, self.surface.shots.get(p)?.as_ref()?)));
                    self.with_review(e, self.with_metrics(e, loud_card(e, tone, shot))).key(i).into()
                }
                None => ui::text(ui::span(e.text.clone()).style(ui::Token::Dim)).key(i).prop("chatPart", "notice").into(),
            },
            // a member's context compacted, or collab started again after the
            // posts from before: a labeled rule across the stream, where what
            // came before ends
            Kind::Info if e.topic == "compacted" || e.topic == "restarted" => {
                ui::rule().key(i).label(e.text.clone()).time(e.at.clone()).prop("chatPart", "notice").into()
            }
            // a turn's receipt, as omp's for a finished agent: its name and
            // verb, the numbers, the files it changed; Show opens its closer look
            Kind::Info if e.topic.starts_with("receipt") => {
                let (verb, status) = match e.topic.strip_prefix("receipt ") {
                    Some("stopped") => ("stopped", "stopped"),
                    Some("failed") => ("failed", "failed"),
                    _ => ("finished", "done"),
                };
                let (numbers, changed) = e.detail.split_once('\n').unwrap_or((&e.detail, ""));
                let head = ui::row()
                    .key("head")
                    .role("omp.fleet.receipt.head")
                    .child(ui::text(format!("@{}", e.who)).key("name").role("omp.fleet.receipt.name"))
                    .child(ui::text(verb).key("verb").role("omp.fleet.receipt.verb"))
                    .child(ui::text(numbers.to_owned()).key("meta").role("omp.fleet.receipt.meta"));
                ui::col()
                    .key(i)
                    .role("omp.fleet.receipt")
                    .prop("ref", e.who.clone())
                    .prop("status", status)
                    .prop("chatPart", "notice")
                    .child(head)
                    .child(ui::text(changed.to_owned()).key("line").role("omp.fleet.receipt.line"))
                    .child(ui::row().key("acts").role("omp.fleet.receipt.acts").child(ui::button("Show").key("show").on_click(Msg::Peek(e.who.clone()))))
                    .into()
            }
            // collab's own release, as omp's notice of its own: an icon, the
            // head in bold, then the rest; a new release's notes under it
            Kind::Info if e.topic == "update" || e.topic == "news" => {
                let (head, rest) = e.text.split_once(" · ").unwrap_or((&e.text, ""));
                let mut line = vec![ui::span(head.to_owned()).style(ui::Token::Strong)];
                if !rest.is_empty() {
                    line.push(ui::span(format!(" · {rest}")));
                }
                let mut body = ui::col().key("body").prop("grow", 1).child(ui::text(line).key("head"));
                if !e.detail.is_empty() {
                    body = body.child(ui::md(e.detail.clone()).key("notes"));
                }
                let icon = if e.topic == "update" { "download" } else { "sparkle" };
                ui::row()
                    .key(i)
                    .role("omp.notice.info")
                    .prop("tone", "info")
                    .gap(ui::Gap::Sm)
                    .prop("align", "start")
                    .prop("chatPart", "notice")
                    .child(ui::icon(icon).key("icon"))
                    .child(body)
                    .into()
            }
            // the account's usage limit past its warning: a gauge, the head
            // in bold, when it resets, and a bar of its share; red once
            // reached
            Kind::Info if e.topic == "limit" => {
                let (head, rest) = e.text.split_once(" · ").unwrap_or((&e.text, ""));
                let (used, status) = e.detail.split_once(' ').unwrap_or((&e.detail, ""));
                let used: f64 = used.parse().unwrap_or(0.0);
                let line = vec![ui::span(head.to_owned()).style(ui::Token::Strong), ui::span(format!(" · {rest}")).style(ui::Token::Dim)];
                let bar = ui::meter()
                    .key("bar")
                    .value(used)
                    .thresholds(ui::Thresholds { warn: Some(0.75), bad: Some(0.9) })
                    .style(ui::MeterStyle::Bar)
                    .size(ui::Size::Sm)
                    .label(format!("{:.0}%", used * 100.0))
                    .prop("max", serde_json::json!({"w": "48ch"}));
                let body = ui::col().key("body").prop("grow", 1).gap(ui::Gap::Sm).child(ui::text(line).key("head")).child(bar);
                ui::row()
                    .key(i)
                    .role("omp.notice.info")
                    .prop("tone", if status == "rejected" { "error" } else { "warning" })
                    .gap(ui::Gap::Sm)
                    .prop("align", "start")
                    .prop("chatPart", "notice")
                    .child(ui::icon("gauge").key("icon"))
                    .child(body)
                    .into()
            }
            // a member's turn that failed on its own: why, in red, and Retry,
            // which tells it to go on; once retried, the button is gone
            Kind::Info if matches!(e.topic.as_str(), "failed" | "retried" | "btw failed" | "btw retried" | "report failed") => {
                // a side question's Retry asks it again aside
                let said = if e.topic.starts_with("btw") { "side answer" } else { "turn" };
                let mut head =
                    vec![ui::span(format!("@{}'s {said} failed", e.who)).style(ui::Token::Error), ui::span(format!(" · {}", e.detail)).style(ui::Token::Dim)];
                // when collab tries again on its own
                if let Some((_, at)) = e.text.split_once("; collab retries at ").filter(|_| e.topic == "failed") {
                    head.push(ui::span(format!(" · retries at {at}")).style(ui::Token::Accent));
                }
                let mut row = ui::row()
                    .key(i)
                    .role("omp.notice.info")
                    .prop("tone", "error")
                    .gap(ui::Gap::Sm)
                    .prop("align", "start")
                    .prop("chatPart", "notice")
                    .child(ui::icon("x-circle").key("icon"))
                    .child(ui::text(head).key("head").prop("grow", 1));
                row = match e.topic.as_str() {
                    "failed" if let Some(provider) = crate::harness::sign_in::Provider::in_error(&e.detail) => row
                        .child(ui::button(provider.button()).key("sign-in").on_click(Msg::SignIn(provider)))
                        .child(ui::button("Retry").key("retry").on_click(Msg::Retry(i))),
                    "failed" | "btw failed" | "report failed" => row.child(ui::button("Retry").key("retry").on_click(Msg::Retry(i))),
                    _ => row.child(ui::text(ui::span("retried").style(ui::Token::Dim)).key("retried")),
                };
                row.into()
            }
            Kind::Info if e.topic == "spawn models" => ui::col()
                .key(i)
                .child(ui::text(e.text.clone()).key("usage"))
                .children(
                    e.detail
                        .split(' ')
                        .filter_map(crate::harness::sign_in::Provider::named)
                        .map(|p| ui::button(p.button()).key(p.id()).on_click(Msg::SignIn(p))),
                )
                .into(),
            // the color is the span's: tern draws no text's tone in the stream;
            // collab's word dim as its quiet notices, its errors red
            Kind::Info => ui::text(ui::span(e.text.clone()).style(ui::Token::Dim)).key(i).prop("chatPart", "notice").into(),
            Kind::Error => ui::text(ui::span(e.text.clone()).style(ui::Token::Error)).key(i).prop("chatPart", "notice").into(),
        }
    }
}
