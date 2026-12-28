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
use crate::app::history::{CommandUse, USES_TOPIC};

fn command_use_card(report: CommandUse, key: u64, web: bool) -> Node<Msg> {
    let width = report.count_width();
    let mut card = ui::card()
        .key("card")
        .head("Command use")
        .child(ui::text(ui::span("Kept on this machine only").style(ui::Token::Dim)).key("scope"))
        .child(ui::text(ui::span("Used").style(ui::Token::Strong)).key("used"));
    if report.used.is_empty() {
        card = card.child(ui::text(ui::span("No command used yet").style(ui::Token::Dim)).key("empty"));
    }
    for (i, (name, n)) in report.ranked().iter().enumerate() {
        let row = ui::row()
            .key(format!("rank.{i}"))
            .gap(ui::Gap::Md)
            .child(ui::text(ui::span(name.to_owned()).style(ui::Token::Code)).key("name"))
            .child(ui::meter().key("bar").style(ui::MeterStyle::Bar).size(ui::Size::Sm).value(report.share(*n)))
            .child(ui::text(format!("{n:>width$}")).key("count").prop("shrink", 0));
        card = card.child(if web { row.role("collab.view.uses.rank") } else { row });
    }
    if report.used.len() > CommandUse::RANKED {
        card = card.child(
            ui::row()
                .key("more")
                .gap(ui::Gap::Sm)
                .wrap(true)
                .children(report.used.into_iter().skip(CommandUse::RANKED).enumerate().map(|(i, (name, n))| ui::badge(format!("{name} {n}")).key(i))),
        );
    }
    let card = card
        .child(ui::text(ui::span(format!("Never used ({})", report.never.len())).style(ui::Token::Strong)).key("never"))
        .child(ui::row().key("never-names").gap(ui::Gap::Sm).wrap(true).children(report.never.into_iter().enumerate().map(|(i, name)| ui::badge(name).key(i))));
    let wrapper = ui::col().key(key).child(card);
    if web { wrapper.role("collab.view.uses").into() } else { wrapper.into() }
}

/// A message with Tern's native copy button.
pub(super) fn with_copy(m: ui::Message<Msg>) -> ui::Message<Msg> {
    m.prop("actions", serde_json::json!([{"act": "copy"}]))
}

/// A review card in the browser shows four lines of its note, with or
/// without a shot: the shot and the actions stay under the folded note.
/// The page shows no control when the note fits. Tern keeps its own fold.
fn web_review_fold(card: ui::Card<Msg>) -> ui::Card<Msg> {
    card.prop("collapsible", true).prop("collapsed", true).prop("preview", serde_json::json!({ "lines": 4 }))
}

/// A pane of fewer than 56 columns (448 px at Tern's default 8 px cell) is a
/// phone's. Columns do not scale with pixel density, unlike the cell width
/// in Tern's capabilities.
pub(super) fn phone(cols: u32) -> bool {
    cols < 56
}

/// Give a table the available line width, without widening ordinary replies.
/// Tern's bubble keeps ~78% of the row: where the row is `narrow` (a phone)
/// every member post takes the whole line.
pub(super) fn member_variant<'a>(e: &super::super::Entry, narrow: bool, body: impl FnOnce() -> &'a str) -> ui::MessageVariant {
    if narrow {
        return ui::MessageVariant::Auto;
    }
    let table = e.wide_table.get_or_init(|| super::super::md::has_pipe_table(body()));
    if *table { ui::MessageVariant::Auto } else { ui::MessageVariant::Bubble }
}

/// Tern reads the Markdown step titles in a thought, not its section head,
/// when thoughts are expanded inline. Label each titled part in a mixed run.
fn thought_text(text: &str, who: &str) -> String {
    let mut labeled = String::with_capacity(text.len() + who.len() + 5);
    let mut fence = None;
    let mut start = true;
    let mut titled = false;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let marker = ["```", "~~~"].into_iter().find(|mark| trimmed.starts_with(mark));
        if fence.is_none() && start && trimmed.starts_with("**") && trimmed.trim_end().ends_with("**") {
            labeled.push_str(&format!("**@{who} · {}", &trimmed[2..]));
            titled = true;
        } else {
            if fence.is_none() && start && !titled && !trimmed.is_empty() {
                if marker.is_some() || trimmed.starts_with(['#', '>', '-', '*', '+', '|', '[', '!']) {
                    labeled.push_str(&format!("**@{who}**\n\n"));
                    titled = true;
                } else {
                    labeled.push_str(&format!("@{who} · "));
                }
            }
            labeled.push_str(line);
        }
        start = trimmed.is_empty();
        if let Some(mark) = marker {
            if fence == Some(mark) {
                fence = None;
            } else if fence.is_none() {
                fence = Some(mark);
            }
        }
    }
    labeled
}

#[derive(serde::Serialize)]
struct MemberMark<'a> {
    text: &'a str,
    seed: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    variant: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    palette: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    icon: Option<&'static str>,
}

/// What stands for a member of another project: only a member of this group
/// has a face and a color of its own.
const FOREIGN_ICON: &str = "folder";

impl App {
    pub(in crate::app) fn member_avatar(&self, name: &str) -> ui::Avatar<Msg> {
        if crate::names::is_foreign(name) {
            return ui::avatar(name).icon(FOREIGN_ICON).size(ui::AvatarSize::Sm);
        }
        let avatar = ui::avatar(name).seed(name).size(ui::AvatarSize::Sm);
        if !self.surface.browser {
            return avatar;
        }
        let avatar = avatar.prop("variant", "pixel");
        match self.member_palette.get(name) {
            Some(&slot) => avatar.prop("palette", slot),
            None => avatar,
        }
    }

    pub(super) fn member_mark(&self, name: &str) -> serde_json::Value {
        serde_json::json!(self.member_mark_fields(name))
    }

    fn member_mark_fields<'a>(&self, name: &'a str) -> MemberMark<'a> {
        MemberMark {
            text: name,
            seed: name,
            variant: self.surface.browser.then_some("pixel"),
            palette: if self.surface.browser { self.member_palette.get(name).copied() } else { None },
            icon: crate::names::is_foreign(name).then_some(FOREIGN_ICON),
        }
    }

    /// Recent member calls carry their output. A personal command's history
    /// sends it only when opened: the result dock already has the latest output.
    pub(super) fn carries(&self, i: usize) -> bool {
        (i + WITH_OUTPUT >= self.entries.len() && !self.is_personal_shell(&self.entries[i])) || self.opened.contains(&i)
    }

    pub(super) fn browser_tool_waits_for_permission(&self, i: usize) -> bool {
        let e = &self.entries[i];
        self.surface.browser
            && e.kind == Kind::Tool(ToolState::Running)
            && !self.ask_calls.is_empty()
            && self.asks.iter().any(|&index| {
                let ask = &self.entries[index];
                ask.agent == e.agent
                    && ask.ask.as_ref().and_then(|request| self.ask_calls.get(&request.request_id)).and_then(|call| self.tools.get(call)) == Some(&i)
            })
    }

    /// Whether a notice of collab's stays a card: one that went wrong (a
    /// review sent back, a merge refused), a done waiting for the person's
    /// review or with a png. The rest are lines on a rail.
    pub(crate) fn boxed(&self, e: &super::super::Entry) -> bool {
        e.topic == crate::mcp::CHANGE_NOTICE || self.notice_tone(e) == Some(ui::Token::Warning) || shot_of(e).is_some() || self.review_of(e).is_some()
    }

    fn notice_tone(&self, e: &super::super::Entry) -> Option<ui::Token> {
        if self.surface.browser { web_notice_tone(e) } else { loud(e) }
    }

    /// A loud notice's step title, its head and the task's title, and the
    /// note it opens to: "@bob · approved task 92 by @ann · Lexer".
    fn loud_step(&self, e: &super::super::Entry) -> (String, String) {
        let (head, title, _) = notice_parts(&e.text);
        let note = notice_note(&e.text);
        // a done's text has no title: the task's own
        let title = done_task(e).and_then(|id| self.titles.get(&id)).map_or(title, String::as_str);
        let (text, rest) = match title.is_empty() {
            false => (format!("{head} · {title}"), note.as_str()),
            true => match note.split_once('\n').unwrap_or((&note, "")) {
                ("", rest) => (head.to_owned(), rest),
                (first, rest) => (format!("{head} · {first}"), rest),
            },
        };
        // a done's "(the note); @x reviews it" without the parentheses
        let rest = rest.trim();
        let rest = match closing(rest) {
            Some(c) if e.topic == "done" && rest.starts_with('(') => format!("{}{}", &rest[1..c], &rest[c + 1..]),
            _ => rest.to_owned(),
        };
        (text, rest)
    }

    /// A run of collab's notices that are not cards as work steps in Tern's
    /// own tool step style, as collab's tool calls are: "@ann · claimed
    /// task 7: Lexer", cut to the line. A quiet one (a task added or
    /// claimed, a join or leave) opens to its whole text; a loud one (a
    /// done, a review, a merge) to its note, its icon green for what went
    /// through and in the waiting color for what waits on someone until a
    /// later notice answers it. Joins and leaves next to each other are one
    /// step, "@a, @b left; @a, @b joined": a restart is not six steps.
    pub(super) fn notice_steps(&self, run: &[usize]) -> Vec<Node<Msg>> {
        // "@ann added task 7: Lexer" as "@ann · added task 7: Lexer"
        let named = |first: &str| match first.split_once(' ') {
            Some((who, did)) if who.starts_with('@') => format!("{who} · {did}"),
            _ => first.to_owned(),
        };
        let step = |i: usize, title: String, body: &str, actor: Option<&str>| -> Node<Msg> {
            let mut t = ui::node("tool").key(self.entries[i].serial).prop("name", "collab").prop("title", title).prop("status", "done");
            if self.surface.browser {
                t = t.prop("chatPart", "notice");
            }
            if let Some(who) = actor {
                t = t.prop("actor", self.member_mark_fields(who));
            }
            if body.is_empty() { t } else { t.prop("collapsible", true).prop("collapsed", true).child(ui::md(body.to_owned()).key("t")) }
        };
        let named_step = |i, title: &str, body: &str, actor: Option<&str>| {
            if let Some(who) = actor.filter(|_| self.surface.browser) {
                let title = title.strip_prefix('@').and_then(|s| s.split_once(' ')).filter(|(name, _)| *name == who).map_or(title, |(_, rest)| rest);
                return step(i, title.to_owned(), body, Some(who));
            }
            step(i, named(title), body, None)
        };
        let mut steps = Vec::new();
        let mut crowd: Vec<(&str, Vec<&str>)> = Vec::new();
        let mut crowd_at = 0;
        let said = |crowd: &[(&str, Vec<&str>)]| crowd.iter().map(|(verb, who)| format!("{} {verb}", who.join(", "))).collect::<Vec<_>>().join("; ");
        let presence_step = |i, crowd: &[(&str, Vec<&str>)]| {
            if let [(verb, people)] = crowd
                && let [who] = people.as_slice()
                && let Some(actor) = who.strip_prefix('@').filter(|_| self.surface.browser)
            {
                return step(i, (*verb).to_owned(), "", Some(actor));
            }
            step(i, said(crowd), "", None)
        };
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
                steps.push(presence_step(crowd_at, &crowd));
                crowd.clear();
            }
            let Some(tone) = self.notice_tone(e) else {
                // the whole text always, as a thought's: only Tern knows
                // where its proportional line cuts
                steps.push(named_step(i, e.text.lines().next().unwrap_or_default(), &e.text, e.about.actor.as_deref()));
                continue;
            };
            let (title, note) = self.loud_step(e);
            let state = match tone {
                ui::Token::Success => Some("collab.step.ok"),
                // only while no later notice answered it
                _ if !self.settled.contains(&e.post) => Some("collab.step.waits"),
                _ => None,
            };
            let mut s = named_step(i, &title, &note, e.about.actor.as_deref());
            if !note.is_empty()
                && let Some(receipt) = self.receipt_view(e)
            {
                s = s.child(receipt);
            }
            if self.surface.browser && tone == ui::Token::Success {
                match e.topic.as_str() {
                    "review" => s = s.prop("reviewState", "approved"),
                    "merge" => s = s.prop("reviewState", "merged"),
                    _ => {}
                }
            }
            steps.push(match state {
                Some(role) => s.role(role),
                None => s,
            });
        }
        if !crowd.is_empty() {
            steps.push(presence_step(crowd_at, &crowd));
        }
        steps
    }

    /// A reply with only a thought is an ordinary step in Tern's work fold.
    fn thought(&self, e: &super::super::Entry, named: bool, active: bool) -> Node<Msg> {
        let pacing = self.surface.pace && (active || self.surface.replies.contains(e.serial));
        let text = e.text.trim();
        let live = self.surface.browser && active;
        let title = if pacing || live {
            "Thinking"
        } else if self.surface.browser {
            "Thought"
        } else {
            thought_head(text)
        };
        let body = ui::md(if named && !self.surface.browser { thought_text(text, &e.who) } else { text.to_owned() }).key("body");
        let mut thought = ui::section()
            .key("thought")
            // Use Tern's native brain icon and thought typography.
            .role(screen_role!(self.surface.browser, "thinking"))
            .prop("chatPart", "thought")
            .head(if named && !self.surface.browser { format!("@{} · {title}", e.who) } else { title.to_owned() })
            .prop("collapsible", true)
            .prop("collapsed", true)
            .child(if pacing { body.stream(true) } else { body });
        if self.surface.browser {
            thought = thought.prop("actor", self.member_mark_fields(&e.who));
        }
        if live {
            thought = thought.prop("live", true);
        }
        if let Some(took) = e.took {
            thought = thought.prop("took", took.as_millis() as u64);
        }
        ui::col().key(e.serial).prop("chatPart", "reply").prop("at", work_at(e.since)).child(thought).into()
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

    /// A done notice's receipt: a short line for each thing that ran, did
    /// not run or was given, its result in its color.
    fn receipt_view(&self, e: &super::super::Entry) -> Option<ui::Col<Msg>> {
        let rows = self.receipt_of(e)?;
        let lines = rows.iter().enumerate().map(|(i, row)| -> Node<Msg> {
            let spans = vec![ui::span(row.head.as_str()).style(receipt_tone(row)), ui::span(format!("  {}", row.what)).style(ui::Token::Dim)];
            // the reason and the place stand last: a narrow card must keep them
            ui::text(spans).key(i).prop("wrap", "word").into()
        });
        Some(ui::col().key("receipt").children(lines))
    }

    fn notice_card(&self, e: &super::super::Entry, tone: ui::Token) -> Node<Msg> {
        let shot = shot_of(e).and_then(|p| Some((p, self.surface.shots.get(p)?.as_ref()?)));
        let with_receipt = |card: ui::Card<Msg>| match self.receipt_view(e) {
            Some(receipt) => card.child(receipt),
            None => card,
        };
        if self.surface.browser {
            let (head, title, _) = notice_parts(&e.text);
            let (named, verb) = head.split_once(' ').filter(|(name, _)| name.starts_with('@')).map_or((None, head), |(name, verb)| (Some(&name[1..]), verb));
            if e.topic == "done"
                && let Some(id) = done_task(e)
            {
                let review = self.review_of(e);
                let title = review.filter(|r| !r.title.is_empty()).map(|r| &r.title).or_else(|| self.titles.get(&id)).map_or("", String::as_str);
                let sha = e
                    .about
                    .sha
                    .as_deref()
                    .or_else(|| verb.split_once(" at ")?.1.split_whitespace().next())
                    .map_or("", |s| s.get(..s.len().min(7)).unwrap_or(s));
                let summary = review.map_or("", |review| review.summary.as_str());
                let label = verb.split_once(" as PR ").map_or_else(|| format!("finished task {id}"), |(_, pr)| format!("finished task {id} as PR {pr}"));
                let mut card = web_review_fold(notice_card(&label, title, &handover_note(&e.text, e.about.whom.as_deref()), tone, shot, summary, sha))
                    .role("collab.view.review.handover");
                if let Some(actor) = e.about.actor.as_deref().or(named) {
                    card = card.prop("actor", self.member_mark_fields(actor));
                }
                card = self.with_metrics(e, with_receipt(card));
                if let Some(review) = review {
                    let state = review.web_state(&self.opts.human);
                    card = card.prop("reviewState", state);
                    if state == "review"
                        && let Some(name) = &review.reviewer
                    {
                        card = card.prop("reviewer", name.clone());
                    }
                    if self.in_root(e) {
                        card = card.child(ui::text(super::IN_ROOT).key("in-root").role("collab.setup.note"));
                    }
                    card = card.end(self.handover_buttons(id, state == "yours"));
                }
                return card.key(e.serial).into();
            }
            if e.topic == "review" && tone == ui::Token::Warning {
                let (verb, title) = verb.split_once(" by ").map_or((verb, std::borrow::Cow::Borrowed(title)), |(verb, owner)| {
                    let title = if title.is_empty() { format!("by {owner}") } else { format!("by {owner} · {title}") };
                    (verb, title.into())
                });
                let mut card = web_review_fold(notice_card(verb, &title, &notice_note(&e.text), tone, shot, "", ""))
                    .role("collab.view.review.sent-back")
                    .prop("reviewState", "back");
                if let Some(actor) = e.about.actor.as_deref().or(named) {
                    card = card.prop("actor", self.member_mark_fields(actor));
                }
                return card.key(e.serial).into();
            }
        }
        self.with_review(e, self.with_metrics(e, with_receipt(loud_card(e, tone, shot)))).key(e.serial).into()
    }

    /// Entry `i` as a node: a message, a tool card or a notice line.
    pub(super) fn node(&self, i: usize, continued: bool, latest: bool) -> Node<Msg> {
        self.transcript_node(i, continued, latest, false)
    }

    /// Entry `i` is a reply the surface still writes out word by word.
    fn pacing(&self, i: usize) -> bool {
        let e = &self.entries[i];
        e.kind == Kind::Text && self.surface.pace && (self.live.contains(&Some(i)) || self.surface.replies.contains(e.serial))
    }

    /// A closing note names its member without continuing another message.
    pub(super) fn closing_note(&self, i: usize) -> bool {
        let e = &self.entries[i];
        e.kind == Kind::Text && e.fold && !self.pacing(i)
    }

    fn web_reply_quote(&self, id: i64) -> std::borrow::Cow<'_, str> {
        let line = self.entries.iter().rfind(|e| e.post == id && id > 0).map(|e| crate::runtime::hub::own_words(e.first_line()).trim());
        match line.filter(|line| !line.is_empty()) {
            Some(line) => line.char_indices().nth(120).map_or_else(|| line.into(), |(at, _)| format!("{}…", &line[..at]).into()),
            None => format!("#{id}").into(),
        }
    }

    pub(in crate::app) fn transcript_node(&self, i: usize, continued: bool, latest: bool, named: bool) -> Node<Msg> {
        let e = &self.entries[i];
        let pacing = self.pacing(i);
        // each member's own colors, from its name: the same on every message
        let head = |m: ui::Message<Msg>, part: &str| {
            let m = m
                .key(e.serial)
                .prop("author", format!("@{}", e.who))
                .prop("time", self.surface.clock(&e.at))
                .prop("chatPart", part)
                .prop("continued", continued);
            // Copy on hover; on the latest reply always
            let m = with_copy(m);
            let m = if latest { m.prop("reveal", "always") } else { m };
            // the person's own messages need no face
            if continued || e.kind == Kind::Mine { m } else { m.avatar(self.member_avatar(&e.who)) }
        };
        let reply = |variant| head(ui::message(), "reply").prop("side", "start").variant(variant);
        let narrow = self.surface.cols != 0 && phone(self.surface.cols);
        let recap_row = |title: &str, icon: &str| {
            ui::row()
                .key(e.serial)
                .role(screen_role!(self.surface.browser, "recap"))
                .prop("title", title)
                .gap(ui::Gap::Sm)
                .prop("align", "start")
                .child(ui::icon(icon).key("icon"))
        };
        match e.kind {
            // its references set off as code, as they stood out in the composer
            Kind::Mine => head(ui::message(), "prompt").prop("side", "end").child(ui::md(super::super::refs::marked(&e.text)).key("t")).into(),
            Kind::Thinking => self.thought(e, named, e.agent.is_some_and(|a| self.thoughts[a].row == Some(i))),
            Kind::Post { to_me } => {
                // the post's kind goes by the time, quiet: "21:25 · finding"
                let (kind, body) = e.post_kind();
                let mut m = reply(member_variant(e, narrow, || text::unheaded(body)));
                let addressed_web = to_me && self.surface.browser;
                let mut visible = body;
                if addressed_web {
                    m = m.prop("forMe", true);
                    if let Some((id, quote, reply_body)) = text::reply_parts(body).filter(|_| !crate::names::is_foreign(&e.who)) {
                        visible = reply_body;
                        let quote = quote.map(std::borrow::Cow::Borrowed).unwrap_or_else(|| self.web_reply_quote(id));
                        m = m.prop("replyHead", &body[..body.len() - visible.len()]).prop("replyQuote", quote.as_ref());
                    }
                }
                let mut text = ui::md(visible.to_owned()).key("t");
                if to_me {
                    if !addressed_web {
                        text = text.role(FOR_ME);
                    }
                    if self.unread.contains(&i) {
                        m = m.prop("status", "for you");
                    }
                }
                m = m.child(text);
                if !kind.is_empty() {
                    m = m.prop("time", format!("{} · {kind}", self.surface.clock(&e.at)));
                    if let Some(j) = self.plan_review_at(i) {
                        m = self.with_plan_buttons(m, j);
                    }
                }
                m.into()
            }
            Kind::Text if e.fold && !pacing => {
                if super::super::md::inline_fits(&e.text, super::super::CLOSING_NOTE_WIDTH) {
                    recap_row("Closing note", "note").prop("chatPart", "notice").child(ui::md(format!("@{} · {}", e.who, e.text)).key("t")).into()
                } else if self.surface.browser {
                    reply(member_variant(e, narrow, || &e.text))
                        .role("collab.view.closing-note")
                        .prop("time", format!("{} · closing note", self.surface.clock(&e.at)))
                        .child(ui::md(e.text.clone()).key("t"))
                        .into()
                } else {
                    // the member and the time in the card's head, as the
                    // short note's line names them: no message head over it
                    let card = ui::card()
                        .key("fold")
                        .head(ui::span(format!("@{}", e.who)).style(ui::Token::Strong))
                        .meta(format!("Closing note · {}", self.surface.clock(&e.at)))
                        .prop("collapsible", true)
                        .prop("collapsed", true)
                        .prop("preview", serde_json::json!({ "lines": 2 }))
                        .child(ui::md(e.text.clone()).key("t"));
                    let m = with_copy(ui::message().key(e.serial).prop("chatPart", "reply").prop("side", "start").child(card));
                    if latest { m.prop("reveal", "always") } else { m }.into()
                }
            }
            Kind::Text => {
                let body = ui::md(e.text.clone()).key("t");
                let variant = if pacing && !narrow { ui::MessageVariant::Bubble } else { member_variant(e, narrow, || &e.text) };
                reply(variant).child(if pacing { body.stream(true) } else { body }).into()
            }
            Kind::Tool(state) => {
                let browser = self.surface.browser;
                let status = if self.browser_tool_waits_for_permission(i) { "ask" } else { tool_status(state) };
                let mut line = tool_line(&e.text);
                let style = e.tool_style.unwrap_or_else(|| ToolStyle::from_heading(line.name, &e.text));
                // Older native stream rows kept the proposed diff even on refusal.
                let old_refusal = (e.patch.is_none()
                    && state == ToolState::Failed
                    && matches!(line.name, "Write" | "Edit" | "MultiEdit")
                    && line.why.starts_with("apply_patch refused:")
                    && e.agent.is_some_and(|a| matches!(self.agents[a].harness, crate::harness::Kind::OpenAi | crate::harness::Kind::Others)))
                .then(|| crate::runtime::member::RecordedPatch { uncertain: line.why.contains("; these could not be put back:"), ..Default::default() });
                let patch = e.patch.as_ref().or(old_refusal.as_ref()).filter(|_| state != ToolState::Running);
                let size = patch.map(|p| match p.counts() {
                    (0, 0) => String::new(),
                    (0, removed) => format!("−{removed}"),
                    (added, 0) => format!("+{added}"),
                    (added, removed) => format!("+{added} −{removed}"),
                });
                line.size = size.as_deref().unwrap_or(line.size);
                // a failure's last lines show in its body: its head does not
                // say the error again
                let out = if self.carries(i) { output(&e.detail) } else { "" };
                let out = if patch.is_some() && state == ToolState::Failed && out.is_empty() { line.why } else { out };
                let denied = state == ToolState::Failed && (line.why == "Denied" || out == "Denied");
                let tail = state == ToolState::Failed && e.diff.is_empty() && !out.is_empty();
                let run = if self.filter == Filter::All { 0 } else { e.run };
                let serial = e.serial;
                let path = line.target;
                let writes = line.name == "Write";
                let owner = (!browser).then_some(e.who.as_str());
                let mut head = tool_card_parts(owner, line, style, status, run, !tail && patch.is_none(), named).key(serial);
                if browser {
                    head = head.prop("actor", self.member_mark_fields(&e.who));
                    if denied {
                        head = head.prop("approved", "denied");
                    }
                }
                let mut t = timed(head, e.remote_start.unwrap_or(e.since), e.took, state).on_toggle(move |c| Msg::Entry(serial, EntryAction::Unfold(!c)));
                // a call the model still writes: "42 lines · Preparing"
                if let Some(lines) = e.preparing.filter(|_| state == ToolState::Running) {
                    t = t.prop("meta", owner.filter(|_| !named).map(|who| format!("@{who}")).into_iter().chain(prepared(lines)).collect::<Vec<_>>());
                }
                if let Some(code) = e.live_code.as_ref().filter(|c| !c.text.is_empty()) {
                    let lang = std::path::Path::new(path).extension().and_then(|s| s.to_str()).unwrap_or_default();
                    let t = t.prop("collapsible", true).prop("collapsed", true).prop("preview", serde_json::json!({ "tail": super::super::CODE_TAIL }));
                    // an edit's signed lines as the finished card's diff, on
                    // their red and green grounds; with no start yet, tern
                    // numbers each side from 1
                    if code.diff.is_some() {
                        let hunk = ui::Hunk { lines: code.text.lines().map(str::to_owned).collect(), ..Default::default() };
                        return t.child(ui::diff().hunks(vec![hunk]).path(path.to_owned()).key("live-diff"));
                    }
                    // A Write's lines are a new file's: code, so each event
                    // appends only its new text; in the success tone the web
                    // draws them as added lines, as the finished card's diff.
                    let code = ui::code(code.text.clone()).lang(lang.to_owned()).numbers(true).key("live-code");
                    return t.child(if writes { code.tone(ui::Tone::Success) } else { code });
                }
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
                        t = t.prop("meta", owner.map(|who| format!("@{who}")).into_iter().chain([kind.clone()]).collect::<Vec<_>>());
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
                if let Some(patch) = patch {
                    t = t.prop("collapsible", true).prop("collapsed", true);
                    // Confirmed changes from a failed rollback are still recorded.
                    // Give them a completed child, not a successful call status.
                    let mut changes = ui::node(if state == ToolState::Failed { "tool" } else { "col" }).key("patch");
                    if state == ToolState::Failed {
                        changes = changes.prop("status", "done").prop("title", "Confirmed changes");
                    }
                    for (index, file) in patch.files.iter().enumerate() {
                        let label = file.from.as_ref().map_or_else(|| file.path.clone(), |from| format!("{from} → {}", file.path));
                        changes = changes.child(
                            ui::col()
                                .key(index.to_string())
                                .child(ui::text(label).key("path"))
                                .child(ui::diff().text(file.diff_text().to_owned()).path(file.path.clone()).key("diff")),
                        );
                    }
                    if !patch.files.is_empty() {
                        t = t.child(changes);
                    }
                } else if !e.diff.is_empty() {
                    // numbered lines in the file's colors
                    // the head names the line the change starts at: "lib.rs:5"
                    if let Some((Mark::At, at)) = e.diff.first()
                        && let Some(n) = at.strip_prefix("@@ line ")
                    {
                        t = t.prop("target", format!("{path}:{n}"));
                    }
                    // its head is one line, as while it was written: the
                    // person opens the change
                    t = t.child(ui::diff().hunks(diff_hunks(&e.diff)).path(path.to_owned()).key("diff")).prop("collapsible", true).prop("collapsed", true);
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
                if (e.diff.is_empty() || patch.is_some_and(|p| state == ToolState::Failed || p.uncertain)) && !out.is_empty() {
                    t = t.child(output_node(e, out, "out".into()));
                    // a failed test, CI run or build shows what failed, any
                    // other failure its last lines
                    if state == ToolState::Failed && (e.tests.is_some() || e.ci.is_some() || e.diags.is_some()) {
                        t = t.prop("collapsed", false);
                    } else if state == ToolState::Failed {
                        t = t.prop("preview", serde_json::json!({ "tail": 3 }));
                    }
                }
                // Keep the uncertainty visible in the tail, not over the tool's name.
                if patch.is_some_and(|p| p.uncertain) {
                    t = t.child(ui::text("Some file changes could not be verified.").key("patch-warning")).prop("preview", serde_json::json!({ "tail": 3 }));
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
                let mut card = approval_card((!self.surface.browser).then_some(e.who.as_str()), &e.text, e.tool_style, status).key(e.serial);
                if self.surface.browser {
                    card = card.prop("actor", self.member_mark_fields(&e.who));
                }
                if let Some(body) = e.detail.strip_prefix(&format!("{}\n\n", e.text)) {
                    card = card.child(ui::md(body.to_owned()).key("body"));
                }
                card
            }
            Kind::Notice => match self.notice_tone(e) {
                Some(tone) => self.notice_card(e, tone),
                None => {
                    let note = ui::text(ui::span(e.text.clone()).style(ui::Token::Dim)).key(e.serial).prop("chatPart", "notice");
                    if e.topic == crate::mcp::CHANGE_NOTICE { note.prop("wrap", "word").into() } else { note.into() }
                }
            },
            // a member's context compacted, or collab started again after the
            // posts from before: a labeled rule across the stream, where what
            // came before ends
            Kind::Info if e.topic == "compacted" || e.topic == "restarted" => {
                let time = self.surface.clock(&e.at);
                let dim_time = || ui::span(format!(" · {time}")).style(ui::Token::Dim);
                if let Some(summary) = &e.compaction {
                    let serial = e.serial;
                    let mut section = ui::section()
                        .key(serial)
                        .head([ui::span(e.text.clone()), dim_time()])
                        .prop("chatPart", "notice")
                        .collapsible(true)
                        .collapsed(!summary.open)
                        .on_toggle(move |closed| Msg::Entry(serial, EntryAction::Unfold(!closed)));
                    if summary.open {
                        section = if summary.plain {
                            section.child(ui::text(summary.text.to_string()).key("summary").prop("wrap", "word"))
                        } else {
                            section.child(ui::md(summary.text.to_string()).key("summary").prop("run", false))
                        };
                        if summary.truncated {
                            section = section.child(ui::text(ui::span("Summary truncated").style(ui::Token::Dim)).key("truncated"));
                        }
                    }
                    return section.into();
                }
                if (1..56).contains(&self.surface.cols) {
                    return ui::text([ui::span(e.text.clone()).style(ui::Token::Dim), dim_time()])
                        .key(e.serial)
                        .prop("chatPart", "notice")
                        .prop("wrap", "word")
                        .into();
                }
                ui::rule().key(e.serial).label(e.text.clone()).time(time).prop("chatPart", "notice").into()
            }
            // a turn's receipt, as omp's for a finished agent: its name and
            // verb, the numbers, the files it changed; Show opens its closer look
            Kind::Info if e.topic.starts_with("receipt") => {
                let (verb, status) = match e.topic.strip_prefix("receipt ") {
                    Some("stopped") => ("stopped", "stopped"),
                    Some("failed") => ("failed", "failed"),
                    _ => (crate::app::TURN_ENDED, "done"),
                };
                let (numbers, changed) = e.detail.split_once('\n').unwrap_or((&e.detail, ""));
                let head = ui::row()
                    .key("head")
                    .role(screen_role!(self.surface.browser, "fleet.receipt.head"))
                    .child(ui::text(format!("@{}", e.who)).key("name").role(screen_role!(self.surface.browser, "fleet.receipt.name")))
                    .child(ui::text(verb).key("verb").role(screen_role!(self.surface.browser, "fleet.receipt.verb")))
                    .child(ui::text(numbers.to_owned()).key("meta").role(screen_role!(self.surface.browser, "fleet.receipt.meta")));
                let show = if self.surface.browser { Msg::MemberBarPeek { name: e.who.clone(), show: true } } else { Msg::Peek(e.who.clone()) };
                let mut receipt = ui::col()
                    .key("receipt")
                    .role(screen_role!(self.surface.browser, "fleet.receipt"))
                    .prop("ref", e.who.clone())
                    .prop("status", status)
                    .child(head)
                    .child(ui::text(changed.to_owned()).key("line").role(screen_role!(self.surface.browser, "fleet.receipt.line")))
                    .child(
                        ui::row()
                            .key("acts")
                            .role(screen_role!(self.surface.browser, "fleet.receipt.acts"))
                            .child(ui::button("Show").key("show").on_click(show)),
                    );
                if self.surface.browser {
                    receipt = receipt.prop("actor", self.member_mark_fields(&e.who));
                }
                // Tern folds a top-level omp receipt into the previous
                // work, even without chatPart. Keep the full receipt out.
                ui::col().key(e.serial).child(receipt).into()
            }
            // omp's idle recap row: its history icon and the recap, dim and italic
            Kind::Info if matches!(e.topic.as_str(), "recap" | "command-recap") => {
                let row = recap_row("Recap while you were away", "history")
                    .child(ui::text(ui::span(e.text.clone()).style(ui::Token::Dim).style(ui::Token::Em)).key("text").prop("wrap", "word"));
                if e.topic == "command-recap" { ui::col().key(e.serial).child(row.key("recap")).into() } else { row.prop("chatPart", "notice").into() }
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
                    .key(e.serial)
                    .role(screen_role!(self.surface.browser, "notice.info"))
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
                let rest = self.surface.web_clock_suffix(format!(" · {rest}"));
                let line = vec![ui::span(head.to_owned()).style(ui::Token::Strong), ui::span(rest).style(ui::Token::Dim)];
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
                    .key(e.serial)
                    .role("collab.warning")
                    .prop("tone", if status == "rejected" { "error" } else { "warning" })
                    .gap(ui::Gap::Sm)
                    .prop("align", "start")
                    .child(ui::icon("gauge").key("icon"))
                    .child(body)
                    .into()
            }
            // a member's turn that failed on its own: why, in red, the
            // provider's status as a badge, Retry, which tells it to go on,
            // and Copy error; once retried, Retry is gone
            Kind::Info if e.is_retry_notice() => {
                let who = ui::span(e.failure_head()).style(ui::Token::Error);
                // the badge stands between whose turn failed and why, and
                // parts them itself
                let why = if e.code.is_some() { e.detail.clone() } else { format!(" · {}", e.detail) };
                let mut head = vec![ui::span(why).style(ui::Token::Dim)];
                // when collab tries again on its own
                if let Some((_, at)) = e.text.split_once("; collab retries at ").filter(|_| e.topic == "failed") {
                    head.push(ui::span(self.surface.web_clock_suffix(format!(" · retries at {at}"))).style(ui::Token::Accent));
                }
                let mut line = ui::row().gap(ui::Gap::Sm).prop("align", "start").child(ui::icon("x-circle").key("icon"));
                let mut why = None;
                if let Some(code) = e.code {
                    line = line
                        .child(ui::text(who).key("who").prop("wrap", "none").prop("shrink", 0))
                        .child(ui::badge(code.to_string()).key("code").tone(ui::Tone::Error).prop("shrink", 0));
                    let text = ui::text(head).key("head").prop("grow", 1);
                    // a phone gives why the whole width under the badge
                    if narrow {
                        why = Some(text);
                    } else {
                        line = line.child(text);
                    }
                } else {
                    head.insert(0, who);
                    line = line.child(ui::text(head).key("head").prop("grow", 1));
                    // the wide row wraps: a long why would go under the icon
                    if !narrow {
                        line = ui::row().gap(ui::Gap::Sm).prop("align", "start").child(line.key("line").prop("grow", 1));
                    }
                }
                let retry = || ui::button("Retry").key("retry").on_click(Msg::Entry(e.serial, EntryAction::Retry));
                let mut acts: Vec<Node<Msg>> = match e.topic.as_str() {
                    "failed" if let Some(provider) = Provider::in_error(&e.detail) => {
                        vec![ui::button(provider.button()).key("sign-in").on_click(Msg::SignIn(provider)).into(), retry().into()]
                    }
                    "failed" | "btw failed" | "report failed" => vec![retry().into()],
                    _ => vec![ui::text(ui::span("retried").style(ui::Token::Dim)).key("retried").prop("wrap", "none").prop("shrink", 0).into()],
                };
                acts.push(ui::button("Copy error").key("copy-error").on_click(Msg::Entry(e.serial, EntryAction::CopyError)).into());
                // a phone has no room beside why: the buttons take a line of their own
                if narrow {
                    let acts = ui::row().key("acts").gap(ui::Gap::Sm).prop("wrap", true).children(acts);
                    let col = ui::col().key(e.serial).role("collab.warning").prop("tone", "error").gap(ui::Gap::Xs).child(line.key("line"));
                    match why {
                        Some(why) => col.child(why).child(acts).into(),
                        None => col.child(acts).into(),
                    }
                } else {
                    // A member panel can be narrow even when the pane is wide.
                    line.prop("wrap", true).children(acts).key(e.serial).role("collab.warning").prop("tone", "error").into()
                }
            }
            // A member's warning is collab's reply in amber.
            Kind::Info if e.topic == "warned" => {
                head(ui::message(), "reply").prop("side", "start").child(ui::text(ui::span(e.text.clone()).style(ui::Token::Warning)).key("t")).into()
            }
            // Keep the dim line, but do not let Tern fold it into a step.
            Kind::Info if e.topic == "member notice" => {
                ui::col().key(e.serial).prop("chatPart", "reply").child(ui::text(ui::span(e.text.clone()).style(ui::Token::Dim)).key("t")).into()
            }
            Kind::Info if e.topic == "spawn models" => ui::col()
                .key(e.serial)
                .child(ui::text(e.text.clone()).key("usage"))
                .children(e.detail.split(' ').filter_map(Provider::named).map(|p| ui::button(p.button()).key(p.id()).on_click(Msg::SignIn(p))))
                .into(),
            Kind::Info if e.topic == USES_TOPIC => match CommandUse::from_entry(e) {
                Some(report) => command_use_card(report, e.serial, self.surface.browser),
                None => ui::text(ui::span(e.text.clone()).style(ui::Token::Dim)).key(e.serial).into(),
            },
            // the color is the span's: tern draws no text's tone in the stream;
            // collab's word dim as its quiet notices, its errors red
            Kind::Info => {
                let text = ui::text(ui::span(e.text.clone()).style(ui::Token::Dim)).key(e.serial);
                if e.topic == "command-reply" { text.into() } else { text.prop("chatPart", "notice").into() }
            }
            Kind::Error => ui::text(ui::span(e.text.clone()).style(ui::Token::Error)).key(e.serial).into(),
        }
    }
}
