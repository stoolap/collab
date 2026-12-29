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

//! The Branch panel: the members' branches, the last commits and the pull
//! requests, the reads that fill them, and the picked one's preview.

use super::*;
use crate::app::{BranchLog, Commit};
use std::path::{Path, PathBuf};

impl App {
    /// gh read pull request `url`: its title and state, if it could.
    pub(in crate::app) fn pr_read(&mut self, url: String, read: Option<(String, String)>) {
        self.review.pr_reading.remove(&url);
        if let Some(read) = read {
            self.review.pr_seen.insert(url, read);
        }
    }

    /// The pull requests members opened, newest first.
    pub(crate) fn prs(&self) -> &[Pr] {
        &self.review.prs
    }

    /// Pull request number `n`, as its row id says it.
    pub(crate) fn pr(&self, n: &str) -> Option<&Pr> {
        self.review.prs.iter().find(|p| p[0] == n)
    }

    /// Pull request `url` of `who`: its title and its state in lower case,
    /// both empty until gh read them.
    pub(crate) fn pr_said(&self, url: &str, who: &str) -> (String, String) {
        self.review.pr_seen.get(url).map_or((String::new(), String::new()), |(t, s)| (pr_title(t, who), s.to_lowercase()))
    }

    /// How many of the Branch picker's `len` commits it lists.
    pub(crate) fn commits_shown(&self, len: usize) -> usize {
        if self.review.branch_all { len } else { len.min(COMMITS_SHOWN) }
    }

    pub(in crate::app::tsp) fn read_branch(
        root: &Path,
        head: &str,
        members: &[(String, PathBuf)],
        merges: &[(String, crate::store::About)],
        stop: &AtomicBool,
    ) -> Option<BranchLog> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let stopped = || stop.load(Ordering::Relaxed) || Instant::now() >= deadline;
        if stopped() {
            return None;
        }
        // Unlike a short-output Git read, status can exceed a pipe's buffer.
        let git = |dir: &Path, args: &[&str]| branch_preview::git(dir, args, false, &stopped).ok();
        let out = git(root, &["log", "-20", "--format=%H%x1f%h%x1f%an%x1f%ct%x1f%s"]).unwrap_or_default();
        let mut commits: Vec<Commit> = out
            .lines()
            .filter_map(|l| {
                let mut f = l.splitn(5, '\x1f').map(str::to_owned);
                Some(Commit { full: f.next()?, short: f.next()?, who: f.next()?, when: f.next()?, subject: f.next()? })
            })
            .collect();
        // whose each is: every git author is the person, but collab's merge
        // notices say whose branch brought which commits
        let mut left = commits.len();
        for (m, about) in merges {
            if left == 0 || stopped() {
                break;
            }
            // whose, from what it is about; from its text before collab kept that
            let Some((who, range)) = m
                .strip_prefix("merged ")
                .and_then(worktree::branch_member)
                .and_then(|r| r.split_once(" into "))
                .and_then(|(w, r)| Some((about.actor.as_deref().unwrap_or(w), r.split_once(" (")?.1.split_once(')')?.0)))
            else {
                continue;
            };
            let brought = git(root, &["rev-list", range]).unwrap_or_default();
            let mut listed = false;
            for h in brought.lines() {
                if let Some(commit) = commits.iter_mut().find(|commit| commit.full == h) {
                    listed = true;
                    if !commit.who.starts_with('@') {
                        commit.who = format!("@{who}");
                        left -= 1;
                    }
                }
            }
            // a merge older than every listed commit: the rest are older still,
            // even with a commit no merge brought among them
            if !listed && !brought.is_empty() {
                break;
            }
        }
        // what each member changed and did not commit yet
        let mut dirty = HashMap::new();
        for (name, dir) in members {
            if stopped() {
                return None;
            }
            if let Some(out) = git(dir, &["status", "--porcelain"]) {
                dirty.insert(name.clone(), out.lines().count());
            }
        }
        // the main checkout's own state in the head
        let status = git(root, &["status", "--porcelain=v2", "--branch"])?;
        (!stopped()).then(|| (commits, dirty, checkout_state(head, &status)))
    }

    /// A newer request replaces the queued one. Wait for the old Git
    /// processes to stop before starting the next read.
    pub(in crate::app) fn refresh_branch(&mut self) {
        if !matches!(self.panel, Some((Panel::Branch, _))) {
            return;
        }
        self.stop_branch_read();
        self.review.branch_next = true;
        self.start_branch_read();
    }

    fn start_branch_read(&mut self) {
        if self.review.branch_stop.is_some() || !std::mem::take(&mut self.review.branch_next) {
            return;
        }
        let mut merges = Vec::new();
        let _ = self.hub.write(|s| s.merges(40, &mut merges));
        let members: Vec<_> = self.agents.iter().filter(|a| !a.removed).map(|a| (a.name.clone(), a.dir.clone())).collect();
        let (root, head) = (self.paths.root.clone(), self.head.clone());
        let stop = Arc::new(AtomicBool::new(false));
        self.review.branch_stop = Some(stop.clone());
        let read = move || Self::read_branch(&root, &head, &members, &merges, &stop);
        let Some(tx) = self.tx.clone() else {
            // A static screen fixture does not have an event loop.
            return self.branch_read_ready(read());
        };
        if crate::platform::log::spawn(thread::Builder::new().name("branch status".into()), move || {
            let _ = tx.send(Ev::BranchRead(read()));
        })
        .is_err()
        {
            self.branch_read_ready(None);
        }
    }

    pub(in crate::app) fn branch_read_ready(&mut self, log: Option<BranchLog>) {
        let active = self.review.branch_stop.take();
        if matches!(self.panel, Some((Panel::Branch, _))) {
            if active.is_some_and(|stop| !stop.load(Ordering::Relaxed)) {
                self.log = log;
                if !self.review.branch_query.is_empty() {
                    self.sync_branch_search();
                }
            }
            self.start_branch_read();
        } else {
            self.stop_branch_read();
        }
    }

    pub(crate) fn stop_branch_read(&mut self) {
        self.review.branch_next = false;
        if let Some(stop) = &self.review.branch_stop {
            stop.store(true, Ordering::Relaxed);
        }
    }

    pub(crate) fn branch_reading(&self) -> bool {
        self.review.branch_next || self.review.branch_stop.as_ref().is_some_and(|stop| !stop.load(Ordering::Relaxed))
    }

    /// The branch seg's click: open the panel and start the read, or close it.
    pub(in crate::app) fn open_branch(&mut self) {
        if self.panel.is_some_and(|(p, _)| p == Panel::Branch) {
            self.panel = None;
            self.stop_branch_preview(false);
            self.stop_branch_read();
            return;
        }
        // whose each pull request is: on GitHub every one is the person's
        let mut said = Vec::new();
        let _ = self.hub.write(|s| s.prs(20, &mut said));
        // a pull request said twice is one row: its number is the row's id,
        // and tern draws rows of one id over each other
        let mut seen = std::collections::HashSet::new();
        self.review.prs = said
            .into_iter()
            .filter_map(|(body, at, about)| {
                let (who, rest) = body.strip_prefix('@')?.split_once(" opened PR #")?;
                let who = about.actor.as_deref().unwrap_or(who);
                let (n, url) = rest.split_once(": ")?;
                // unix seconds, said short as the commits' are
                let when = at.map_or(String::new(), |t| t.timestamp().to_string());
                Some([n.to_owned(), who.to_owned(), url.to_owned(), when])
            })
            .filter(|p| seen.insert(p[0].clone()))
            .collect();
        // each one's title and state from gh, in the background: one merged or
        // closed is not read again, nor one still being read; each shows as
        // soon as it is read; without gh the rows stay as they are
        let urls: Vec<String> = self
            .review
            .prs
            .iter()
            .map(|p| p[2].clone())
            .filter(|u| !self.review.pr_reading.contains(u) && self.review.pr_seen.get(u).is_none_or(|(_, s)| s == "OPEN"))
            .collect();
        if let Some(tx) = self.tx.clone().filter(|_| !urls.is_empty()) {
            self.review.pr_reading.extend(urls.iter().cloned());
            let root = self.paths.root.clone();
            let _ = self.event_workers.spawn("prs", move |stop| {
                for url in urls {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    let read = crate::harness::provider::external_output(
                        std::process::Command::new("gh")
                            .args(["pr", "view", &url, "--json", "title,state", "--jq", r#".state + "\t" + .title"#])
                            .current_dir(&root),
                        &stop,
                        crate::app::refs::READ_LIMIT,
                    )
                    .ok()
                    .and_then(|bytes| {
                        let out = String::from_utf8(bytes).ok()?;
                        let (state, title) = out.trim_end().split_once('\t')?;
                        Some((title.to_owned(), state.to_owned()))
                    });
                    let _ = tx.send(Ev::Pr(url, read));
                }
            });
        }
        self.panel = Some((Panel::Branch, 0));
        self.log = None;
        self.refresh_branch();
        // the first member's change in the preview, as the picker opens on it
        self.review.branch_all = false;
        self.review.branch_query.clear();
        self.diff = None;
        let first = self.agents.iter().find(|a| !a.removed).map(|a| format!("m:{}", a.name)).unwrap_or_default();
        self.pick_branch_row(&first);
    }

    /// The Branch panel, as tern's picker: the
    /// members' branches, the main checkout's last commits (the first few,
    /// "N more" for the rest) and the pull requests members opened, each a
    /// row of an avatar or icon, badges for its state and aligned columns
    /// for whose and when; the picked one's change, or a pull request's
    /// summary, in the preview beside; Merge for a branch that waits.
    pub(in crate::app::tsp) fn branch_picker(&self) -> Node<Msg> {
        use std::collections::BTreeMap;
        use ui::{BadgeSpec, OrderEntry, PickerAction, PickerColumn, PickerItem, Tone};
        let (commits, dirty, head) = match &self.log {
            Some((c, d, h)) => (c.as_slice(), Some(d), h.as_str()),
            None => (&[][..], None, self.head.as_str()),
        };
        let now = chrono::Utc::now().timestamp();
        let age = |at: &str| at.parse::<i64>().map_or(String::new(), |t| short_age(now - t));
        let badge = |text: String, tone: Tone| BadgeSpec::new(text).tone(tone);
        fn facts<const N: usize>(pairs: [(&str, String); N]) -> BTreeMap<String, serde_json::Value> {
            pairs.into_iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| (k.to_owned(), serde_json::Value::String(v))).collect()
        }
        let ready = self.hub.ready();
        let mut items = Vec::new();
        let mut order = Vec::new();
        // the members' branches: what each did, ahead and behind, not committed, ready
        let searching = !self.review.branch_query.is_empty();
        let members: Vec<_> = self.agents.iter().filter(|a| !searching && !a.removed).collect();
        if !searching {
            order.push(OrderEntry::Group { group: "members".into(), label: "Members".into(), count: Some(members.len() as u64) });
        }
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let tasks: Vec<_> = board.lines().filter_map(board_item).collect();
        for a in members {
            let id = format!("m:{}", a.name);
            let me = format!("@{}", a.name);
            let mut item = PickerItem::new(&id, me.clone());
            // what it works on, not its branch, which is its tooltip:
            // the task it holds, else the one it reviews
            let held: Vec<_> = tasks.iter().filter(|(_, state, _)| state.split([' ', ',']).next() == Some(me.as_str())).collect();
            let reviews = tasks.iter().find(|(_, state, _)| state.ends_with(&format!("in review by {me}")));
            let holds = held.first();
            item.detail = Some(
                match (holds, reviews) {
                    // more than one: how many more
                    (Some((n, _, title)), _) if held.len() > 1 => format!("task {n} · {} +{}", part_of(title).1, held.len() - 1),
                    (Some((n, _, title)), _) => format!("task {n} · {}", part_of(title).1),
                    (None, Some((n, state, _))) => format!("reviews task {n} of {}", state.split(',').next().unwrap_or_default()),
                    (None, None) => "no task".into(),
                }
                .into(),
            );
            // the tooltip: its branch, then each task it holds and the one it
            // reviews in full, as a narrow row cuts the detail short
            let mut tip = worktree::branch(&a.name).to_string();
            for (n, _, title) in &held {
                tip.push_str(&format!("\ntask {n} · {}", part_of(title).1));
            }
            if let Some((n, state, _)) = reviews {
                tip.push_str(&format!("\nreviews task {n} of {}", state.split(',').next().unwrap_or_default()));
            }
            item.title = Some(tip);
            if let Some((_, by)) = holds.and_then(|(_, state, _)| state.split_once(", in review by ")) {
                item.badges.push(badge(format!("review {by}"), Tone::Info));
            }
            // one it holds and one it reviews: the review as a badge
            if let (Some(_), Some((n, _, _))) = (holds, reviews) {
                item.badges.push(badge(format!("reviews {n}"), Tone::Info));
            }
            item.mark = Some(self.member_mark(&a.name));
            let (ahead, behind) = self.branches.get(&a.name).copied().unwrap_or_default();
            if ahead > 0 {
                item.badges.push(badge(format!("↑{ahead}"), Tone::Success));
            }
            if behind > 0 {
                item.badges.push(badge(format!("↓{behind}"), Tone::Warning));
            }
            let edited = dirty.and_then(|d| d.get(&a.name)).copied();
            if let Some(n) = edited.filter(|&n| n > 0) {
                item.badges.push(badge(format!("{n} edited"), Tone::Warning));
            }
            if ready.iter().any(|(n, _)| *n == a.name) {
                item.badges.push(badge("ready".into(), Tone::Success));
            }
            if item.badges.is_empty() && edited == Some(0) {
                // a state, not whose: by its name, not in the who column
                item.badges.push(badge("up to date".into(), Tone::Muted));
            }
            order.push(OrderEntry::Item(id));
            items.push(item);
        }
        // the main checkout's last commits: whose, which task, how long ago
        let shown = if searching { commits.len() } else { self.commits_shown(commits.len()) };
        let matches = commits[..shown].iter().filter(|commit| self.branch_commit_matches(commit));
        let count = if searching { matches.clone().count() } else { commits.len() };
        if !searching || count > 0 {
            order.push(OrderEntry::Group { group: "commits".into(), label: "Recent commits".into(), count: Some(count as u64) });
        }
        for Commit { short, who, when, subject, .. } in matches {
            let id = format!("c:{short}");
            let (subject, task) = commit_parts(subject);
            let mut item = PickerItem::new(&id, subject);
            item.icon = Some("git-commit".into());
            item.facts = facts([("sha", short.clone()), ("who", task.map_or_else(|| who.clone(), |t| format!("{who} · {t}"))), ("when", age(when))]);
            item.title = Some(short.clone());
            order.push(OrderEntry::Item(id));
            items.push(item);
        }
        if shown < commits.len() {
            let mut more = PickerItem::new("c:more", format!("{} more", commits.len() - shown));
            more.icon = Some("chevron-down".into());
            order.push(OrderEntry::Item("c:more".into()));
            items.push(more);
        }
        // the pull requests members opened, out on GitHub: last
        if !searching && !self.review.prs.is_empty() {
            order.push(OrderEntry::Group { group: "prs".into(), label: "Pull requests".into(), count: Some(self.review.prs.len() as u64) });
        }
        for [n, who, url, when] in self.review.prs.iter().filter(|_| !searching) {
            let id = format!("p:{n}");
            let (title, state) = self.pr_said(url, who);
            let mut item = PickerItem::new(&id, if title.is_empty() { format!("#{n}") } else { format!("#{n} {title}") });
            item.icon = Some("git-pull-request".into());
            if !state.is_empty() {
                let tone = match state.as_str() {
                    "open" => Tone::Success,
                    "merged" => Tone::Accent,
                    _ => Tone::Error,
                };
                item.badges.push(badge(state, tone));
            }
            item.facts = facts([("who", format!("@{who}")), ("when", age(when))]);
            item.title = Some(url.clone());
            order.push(OrderEntry::Item(id));
            items.push(item);
        }
        let columns = vec![
            PickerColumn {
                id: "sha".into(),
                format: Some(ui::ColumnFormat::Dim),
                priority: Some(3.0),
                min: commits.iter().map(|commit| commit.short.len() as u32).max(),
                ..Default::default()
            },
            PickerColumn { id: "who".into(), priority: Some(2.0), ..Default::default() },
            PickerColumn { id: "when".into(), format: Some(ui::ColumnFormat::Dim), priority: Some(1.0), min: Some(3), ..Default::default() },
        ];
        // Merge for a branch that waits for it, GitHub for a pull request
        let mut actions = Vec::new();
        if let Some(name) = self.branch_pick.strip_prefix("m:").filter(|n| ready.iter().any(|(r, _)| r == n)) {
            actions.push(PickerAction { id: "merge".into(), label: Some(format!("Merge @{name}")), primary: Some(true), ..Default::default() });
        }
        let (name, state) = head.split_once(" · ").unwrap_or((head, ""));
        let reading = self.branch_reading();
        let state = if reading { "Reading changes…" } else { state };
        let rows = items.len();
        let count = format!("{rows} {}", if rows == 1 { "row" } else { "rows" });
        let meta = if state.is_empty() { count } else { format!("{state} · {count}") };
        let picker = ui::picker()
            .key("branch")
            .role("collab.branch")
            .size(ui::PickerSize::Screen)
            .preview(ui::PickerPreview::None)
            .title("History")
            // no head row of its own: the panel's head has the close button
            .prop("search", "list")
            .prop("query", self.review.branch_query.clone())
            .prop("placeholder", "Search commit id")
            .noun("rows")
            .items(items)
            .order(order)
            .columns(columns)
            .selected(self.branch_pick.clone())
            .actions(actions)
            .on_select(|id| Msg::BranchPick(id.to_owned()))
            .on_activate(|id| Msg::BranchPick(id.to_owned()))
            .on_action("clear", Msg::BranchClearSearch)
            .on_action("merge", Msg::BranchMerge)
            .on_action("close", Msg::ClosePanel);
        // Give the list 42 cells and the diff 60. Leave room for the divider
        // and both pane bodies' padding before putting them side by side.
        let narrow = self.surface.cols != 0 && self.surface.cols < 110;
        let (dir, min) = if narrow {
            (ui::SplitDir::Col, [ui::Extent::Lines(5.0), ui::Extent::Lines(3.0)])
        } else {
            (ui::SplitDir::Row, [ui::Extent::Ch(42.0), ui::Extent::Ch(60.0)])
        };
        let web = self.surface.browser;
        let body: Node<Msg> = if web && rows == 0 && !searching {
            ui::empty(if reading { "Reading changes…" } else { crate::app::empty::BRANCHES }).key("none").into()
        } else {
            let detail = ui::scroll().key(self.branch_scroll_key()).grow(1.0).child(self.branch_preview());
            ui::split()
                .key("branch-split")
                .dir(dir)
                .sizes(vec![0.4, 0.6])
                .min(ui::PaneMin::Each(min.map(Some).to_vec()))
                .grow(1.0)
                .child(picker)
                .child(detail)
                .into()
        };
        ui::overlay()
            .key("branch-screen")
            .role(screen_role!(self.surface.browser, "app.screen"))
            .size(ui::OverlaySize::Full)
            .modal(true)
            .head(if web && name.is_empty() { "Branches".to_owned() } else { name.to_owned() })
            .icon("git-branch")
            .meta(meta)
            .prop("actions", serde_json::json!({"outside": "close"}))
            .on_action("close", Msg::ClosePanel)
            .child(body)
            .end(close_x(true))
            .into()
    }

    pub(in crate::app::tsp) fn branch_scroll_key(&self) -> String {
        format!("change:{}", self.branch_pick)
    }

    pub(in crate::app) fn branch_commit_matches(&self, commit: &Commit) -> bool {
        commit.full.starts_with(&self.review.branch_query)
    }

    pub(in crate::app) fn sync_branch_search(&mut self) {
        let commits = self.log.as_ref().map_or(&[][..], |log| log.0.as_slice());
        let shown = if self.review.branch_query.is_empty() { self.commits_shown(commits.len()) } else { commits.len() };
        let mut matching = commits[..shown].iter().filter(|commit| self.branch_commit_matches(commit));
        if let Some(picked) = self.branch_pick.strip_prefix("c:")
            && matching.clone().any(|commit| commit.short == picked)
        {
            return;
        }
        let pick = matching.next().map_or_else(String::new, |commit| format!("c:{}", commit.short));
        if self.branch_pick != pick {
            self.pick_branch_row(&pick);
        }
    }

    pub(in crate::app::tsp) fn picked_commit(&self) -> Option<&Commit> {
        let short = self.branch_pick.strip_prefix("c:")?;
        self.log.as_ref()?.0.iter().find(|commit| commit.short == short)
    }

    /// The Branch picker's preview: the picked branch's or commit's change,
    /// file by file, or a pull request's summary with its link.
    fn branch_preview(&self) -> Node<Msg> {
        if self.branch_pick.is_empty() && !self.review.branch_query.is_empty() {
            return ui::empty("No matching commits").key("content").into();
        }
        if let Some(n) = self.branch_pick.strip_prefix("p:") {
            let Some([_, who, url, _]) = self.pr(n) else { return ui::empty("").key("content").into() };
            let (title, state) = self.pr_said(url, who);
            return ui::col()
                .key("content")
                .gap(ui::Gap::Sm)
                .child(ui::text(ui::span(format!("#{n} {title}")).style(ui::Token::Strong)).key("title"))
                .child(ui::text(if state.is_empty() { format!("@{who}") } else { format!("@{who} · {state}") }).key("who"))
                .child(ui::text(ui::span(url.clone()).href(url.clone())).key("url"))
                .into();
        }
        let commit = self.picked_commit();
        let mut content = ui::col().key("content").gap(ui::Gap::Md);
        if let Some(commit) = commit {
            let (_, task) = commit_parts(&commit.subject);
            let age = commit.when.parse::<i64>().map_or(String::new(), |at| short_age(chrono::Utc::now().timestamp() - at));
            let mut meta = commit.who.clone();
            if let Some(task) = task {
                meta.push_str(" · ");
                meta.push_str(task);
            }
            if !age.is_empty() {
                meta.push_str(" · ");
                meta.push_str(&age);
            }
            content = content.child(
                ui::col().key("commit").gap(ui::Gap::Sm).child(ui::text(ui::span(commit.subject.clone()).style(ui::Token::Strong)).key("subject")).child(
                    ui::row()
                        .key("meta")
                        .gap(ui::Gap::Sm)
                        .prop("wrap", true)
                        .child(
                            ui::button(commit.short.clone())
                                .key("sha")
                                .size(ui::ButtonSize::Sm)
                                .prop("title", "Copy commit id")
                                .prop("aria", "Copy commit id")
                                .on_click(Msg::CopyCommit(commit.full.clone())),
                        )
                        .child(ui::text(ui::span(meta).style(ui::Token::Dim)).key("details")),
                ),
            );
        }
        let files = self.diff.as_ref().map_or(&[][..], |d| d.2.as_slice());
        let empty = || if self.branch_pick.starts_with("m:") { "Nothing changed against the main checkout" } else { "This commit changes no file" };
        if let Some(note) = self.branch_preview_note().or_else(|| files.is_empty().then(empty)) {
            return if commit.is_some() { content.child(ui::empty(note).key("state")).into() } else { ui::empty(note).key("content").into() };
        }
        // each file's name over its change
        let diffs = files.iter().enumerate().map(|(i, (path, patch, lines))| {
            let name = ui::text(vec![ui::span(path.clone()).style(ui::Token::Path), ui::span(format!("  {lines}")).style(ui::Token::Dim)]).key("name");
            let name = if self.surface.browser { name.role("collab.view.review.path") } else { name };
            ui::col().key(i).gap(ui::Gap::Sm).child(name).child(ui::diff().key("d").text(patch.clone()).path(path.clone()))
        });
        content.children(diffs).into()
    }
}
