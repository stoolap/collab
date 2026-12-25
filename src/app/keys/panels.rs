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

//! Panel key handlers, in the order the terminal offers them a key.

use super::*;

impl App {
    pub(super) fn tape_key(&mut self, k: KeyEvent) -> bool {
        // the tape is modal, as tern's: Esc closes it, ↑↓ and PgUp/PgDn
        // scroll its lanes, other keys go nowhere
        if self.tape {
            let page = self.tape_page();
            match k.code {
                KeyCode::Up => self.scroll_tape(-1),
                KeyCode::Down => self.scroll_tape(1),
                KeyCode::PageUp => self.scroll_tape(-page),
                KeyCode::PageDown => self.scroll_tape(page),
                _ => self.tape = k.code != KeyCode::Esc,
            }
            return true;
        }
        false
    }

    pub(super) fn inbox_key(&mut self, k: KeyEvent, ctrl: bool) -> bool {
        // Ctrl+P: My Messages, opened or closed (Ctrl+G, K, Y and J are
        // tern's editor chords while something is written)
        if ctrl && k.code == KeyCode::Char('p') {
            self.panel = (self.panel.map(|(p, _)| p) != Some(Panel::Inbox)).then_some((Panel::Inbox, 0));
            return true;
        }
        if let Some((Panel::Inbox, scroll)) = self.panel {
            match (self.reading, k.code) {
                // Esc in a conversation goes back to the list, as Back
                // does; on the list it closes the window
                (Some(_), KeyCode::Esc) => self.read(None),
                // on the list ↑↓ pick a conversation and Enter opens it, in
                // tern too
                // from the row shown picked: the list may have shrunk under it
                (None, KeyCode::Up) => self.panel = Some((Panel::Inbox, (tsp::picked(scroll, self.inbox().len()) as u16).saturating_sub(1))),
                (None, KeyCode::Down) => self.panel = Some((Panel::Inbox, (scroll + 1).min(self.inbox().len().saturating_sub(1) as u16))),
                // PgUp PgDn a page of them, never past the last
                (None, KeyCode::PageUp) => self.panel = Some((Panel::Inbox, (tsp::picked(scroll, self.inbox().len()) as u16).saturating_sub(10))),
                (None, KeyCode::PageDown) => {
                    self.panel = Some((Panel::Inbox, scroll.saturating_add(10).min(self.inbox().len().saturating_sub(1) as u16)));
                }
                (None, KeyCode::Enter) => {
                    let rows = self.inbox();
                    if let Some(&(i, ..)) = rows.get(tsp::picked(scroll, rows.len())) {
                        self.read(Some(i));
                    }
                }
                // the rest are tern's buttons and clicks
                _ if self.tern => return false,
                // Ctrl+G shows it in the stream in the ratatui terminal
                (Some(i), KeyCode::Char('g')) if ctrl => {
                    self.goto(i);
                    self.sel = Some(i);
                }
                // Ctrl+R reviews a plan in it, as Enter on its card in the
                // stream does
                (Some(i), KeyCode::Char('r')) if ctrl && let Some(p) = self.plan_in(i) => self.open_plan(p),
                // its lines from the newest up
                (Some(_), KeyCode::PageUp) => self.panel = Some((Panel::Inbox, scroll.saturating_add(10).min(self.panel_end.get()))),
                (Some(_), KeyCode::PageDown) => self.panel = Some((Panel::Inbox, scroll.saturating_sub(10))),
                _ => return false,
            }
            return true;
        }
        false
    }

    pub(super) fn review_panel_key(&mut self, k: KeyEvent, ctrl: bool, now: Instant) -> bool {
        if matches!(self.panel, Some((Panel::Plan, _)))
            && let Some(post) = self.review.cancel_plan
        {
            match k.code {
                KeyCode::Esc => self.plan_cancel_action(post, Some(false)),
                KeyCode::Enter if !self.tern && k.modifiers.is_empty() => self.plan_cancel_action(post, Some(true)),
                // no plain key closes the question unanswered
                _ => return !self.tern || k.modifiers.is_empty(),
            }
            return true;
        }
        if self.review_note_key(k, now) {
            return true;
        }
        if k.code == KeyCode::Esc && matches!(self.panel, Some((Panel::Plan | Panel::Diff, _))) {
            self.close_review_panel();
            return true;
        }
        self.diff_panel_key(k, ctrl) || self.plan_panel_key(k, ctrl, now)
    }

    fn review_note_key(&mut self, k: KeyEvent, now: Instant) -> bool {
        // a note on a line of the Diff panel takes the keys: Enter adds it,
        // Esc drops it, and either gives the draft back; Enter in the Plan
        // panel's Send back field sends the plan back
        if self.noting.is_some() {
            match k.code {
                KeyCode::Enter if k.modifiers.is_empty() && self.noting.as_ref().is_some_and(|n| n.0 == Self::PLAN_BACK) => {
                    self.plan_key(false, now);
                }
                KeyCode::Enter if k.modifiers.is_empty() => self.add_note(),
                KeyCode::Esc => self.drop_note(),
                _ => return false,
            }
            return true;
        }
        false
    }

    fn diff_panel_key(&mut self, k: KeyEvent, ctrl: bool) -> bool {
        // the Diff panel's keys, as tern's clicks: ←→ a file, ↑↓ a line,
        // Enter a note on it, a or b the verdict, written in the composer
        if !self.tern
            && self.noting.is_none()
            && let (Some((Panel::Diff, row)), Some((id, _, files, pick))) = (self.panel, &self.diff)
        {
            let (id, n, pick) = (*id, files.len().max(1), *pick);
            let mut last = files.get(pick).map_or(0, |f| tsp::patch_rows(&f.1).len().saturating_sub(1)) as u16;
            // a commit's scrolls no further than its last line in view
            if id.is_none() {
                last = last.min(self.panel_end.get());
            }
            let file = |d: &mut Option<(Option<i64>, String, Vec<DiffFile>, usize)>, to: usize| {
                if let Some(d) = d {
                    d.3 = to;
                }
            };
            match k.code {
                KeyCode::Up => self.panel = Some((Panel::Diff, row.saturating_sub(1))),
                KeyCode::Down => self.panel = Some((Panel::Diff, (row + 1).min(last))),
                KeyCode::PageUp => self.panel = Some((Panel::Diff, row.saturating_sub(20))),
                KeyCode::PageDown => self.panel = Some((Panel::Diff, row.saturating_add(20).min(last))),
                KeyCode::Left | KeyCode::BackTab => {
                    file(&mut self.diff, (pick + n - 1) % n);
                    self.panel = Some((Panel::Diff, 0));
                }
                KeyCode::Right | KeyCode::Tab => {
                    file(&mut self.diff, (pick + 1) % n);
                    self.panel = Some((Panel::Diff, 0));
                }
                KeyCode::Enter => self.note_on(row as usize),
                KeyCode::Char(c @ ('a' | 'b')) if !ctrl => {
                    if let Some(id) = id {
                        self.start_task_verdict(id, if c == 'a' { "ok" } else { "back" });
                    }
                }
                KeyCode::Char('q') => self.close_review_panel(),
                _ => {}
            }
            return true;
        }
        false
    }

    fn plan_panel_key(&mut self, k: KeyEvent, ctrl: bool, now: Instant) -> bool {
        // the Plan panel's: ↑↓ a row, Enter a note on it, a approves, b
        // opens the field for why it goes back, in one post to its author
        if !self.tern
            && self.noting.is_none()
            && let (Some((Panel::Plan, row)), Some((i, _))) = (self.panel, &self.plan)
        {
            let i = *i;
            if self.early_back(k, now) {
                return true;
            }
            let last = tsp::plan_rows(&self.entries[i].detail).len().saturating_sub(1) as u16;
            match k.code {
                KeyCode::Up => self.panel = Some((Panel::Plan, row.saturating_sub(1))),
                KeyCode::Down => self.panel = Some((Panel::Plan, (row + 1).min(last))),
                KeyCode::PageUp => self.panel = Some((Panel::Plan, row.saturating_sub(20))),
                KeyCode::PageDown => self.panel = Some((Panel::Plan, row.saturating_add(20).min(last))),
                KeyCode::Enter => self.note_at(row as usize),
                KeyCode::Char(c @ ('a' | 'b')) if !ctrl => self.plan_key(c == 'a', now),
                KeyCode::Char('c') if !ctrl => self.plan_cancel_action(self.entries[i].post, None),
                KeyCode::Char('s') if !ctrl => self.send_plan_notes(),
                KeyCode::Char('q') => self.close_review_panel(),
                _ => {}
            }
            return true;
        }
        false
    }

    pub(super) fn other_panel_key(&mut self, k: KeyEvent, ctrl: bool) -> bool {
        if self.context_picker_key(k) || self.members_key(k, ctrl) {
            return true;
        }
        // Esc closes the tray's peek first, as its ×, but an entry's box
        // over it first
        if !self.tern && self.panel.is_none() && self.detail.is_none() && self.peek.is_some() && k.code == KeyCode::Esc {
            self.peek = None;
            return true;
        }
        self.member_sheet_key(k, ctrl)
            || self.model_picker_key(k)
            || self.sessions_key(k)
            || self.copy_picker_key(k)
            || self.branch_panel_key(k, ctrl)
            || self.spend_panel_key(k)
            || self.scroll_panel_key(k, ctrl)
            || self.detail_key(k)
    }

    fn context_picker_key(&mut self, k: KeyEvent) -> bool {
        // the Context picker's: ↑↓ a member (asked unless its table is
        // kept), Enter asks it again
        if !self.tern
            && let Some((Panel::Context, _)) = self.panel
        {
            let names: Vec<String> = self.agents.iter().filter(|a| !a.removed).map(|a| a.name.clone()).collect();
            let at = names.iter().position(|n| *n == self.context_pick).unwrap_or(0);
            match k.code {
                KeyCode::Up | KeyCode::Down if !names.is_empty() => {
                    let to = if k.code == KeyCode::Up { at.saturating_sub(1) } else { (at + 1).min(names.len() - 1) };
                    let ask = !self.usages.contains_key(&names[to]);
                    self.pick_context(&names[to].clone(), ask);
                }
                KeyCode::Enter if !names.is_empty() => self.pick_context(&names[at].clone(), true),
                KeyCode::Esc | KeyCode::Char('q') => self.panel = None,
                _ => {}
            }
            return true;
        }
        false
    }

    fn members_key(&mut self, k: KeyEvent, ctrl: bool) -> bool {
        // Tern's Members picker: ←→ step through the effort choices.
        if self.tern
            && matches!(self.panel, Some((Panel::Members, _)))
            && matches!(k.code, KeyCode::Left | KeyCode::Right)
            && k.modifiers.is_empty()
            && let Some(i) =
                self.agents.iter().position(|a| !a.removed && Some(&a.name) == self.crew.as_ref()).or_else(|| self.agents.iter().position(|a| !a.removed))
        {
            let steps = self.effort_steps(i);
            let at = steps.iter().position(|e| *e == effort_on(&self.agents[i])).unwrap_or(0);
            let to = if k.code == KeyCode::Left { at.saturating_sub(1) } else { (at + 1).min(steps.len() - 1) };
            self.on_msg(tsp::Msg::SetEffort(i, steps[to].to_owned()));
            return true;
        }
        // the Members window's: Tab a member, ↑↓ a model and Enter switches
        // to it, ←→ its effort at once, as tern's clicks
        if !self.tern
            && let Some((Panel::Members, at)) = self.panel
        {
            let members: Vec<usize> = (0..self.agents.len()).filter(|&i| !self.agents[i].removed).collect();
            let picked = members.iter().position(|&i| Some(&self.agents[i].name) == self.crew.as_ref()).unwrap_or(0);
            let Some(&i) = members.get(picked) else {
                match k.code {
                    KeyCode::Char('t') if ctrl => self.panel = Some((Panel::Tasks, 0)),
                    KeyCode::Char('o') if ctrl => self.panel = None,
                    KeyCode::Esc | KeyCode::Char('q') => self.panel = None,
                    _ => {}
                }
                return true;
            };
            let efforts = self.efforts_of(i);
            let effort = efforts.iter().position(|e| *e == effort_on(&self.agents[i])).unwrap_or(0);
            match k.code {
                KeyCode::Tab | KeyCode::BackTab => {
                    let to = if k.code == KeyCode::Tab { (picked + 1) % members.len() } else { (picked + members.len() - 1) % members.len() };
                    self.crew = Some(self.agents[members[to]].name.clone());
                    self.panel = Some((Panel::Members, self.members_at()));
                }
                KeyCode::Up => self.panel = Some((Panel::Members, at.saturating_sub(1))),
                KeyCode::Down => self.panel = Some((Panel::Members, (at + 1).min(self.picker_models().count() as u16 - 1))),
                KeyCode::Enter => {
                    let picked = self.picker_models().nth(at as usize);
                    if let Some((model, _)) = picked {
                        self.on_msg(tsp::Msg::SetModel(i, model));
                    }
                }
                KeyCode::Left | KeyCode::Right => {
                    let to = if k.code == KeyCode::Left { effort.saturating_sub(1) } else { (effort + 1).min(efforts.len() - 1) };
                    self.on_msg(tsp::Msg::SetEffort(i, efforts[to].to_owned()));
                }
                KeyCode::Char('r') if !ctrl => {
                    let on = ROLES.iter().position(|&r| r == self.hub.role(&self.agents[i].name)).unwrap_or(0);
                    self.on_msg(tsp::Msg::SetRole(i, ROLES[(on + 1) % ROLES.len()]));
                }
                KeyCode::Char('t') if ctrl => self.panel = Some((Panel::Tasks, 0)),
                KeyCode::Esc | KeyCode::Char('q') => self.panel = None,
                KeyCode::Char('o') if ctrl => self.panel = None,
                _ => {}
            }
            return true;
        }
        false
    }

    fn member_sheet_key(&mut self, k: KeyEvent, ctrl: bool) -> bool {
        // a member's sheet follows its newest; ↑↓ and PgUp/PgDn go back
        // from it and forth again
        if !self.tern
            && let Some((open @ (Panel::Member(_) | Panel::Steps), up)) = self.panel
        {
            let end = self.panel_end.get();
            self.panel = match k.code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => None,
                KeyCode::Char('t') if ctrl => Some((Panel::Tasks, 0)),
                KeyCode::Char('o') if ctrl => self.open_models(),
                KeyCode::Up => Some((open, up.saturating_add(1).min(end))),
                KeyCode::Down => Some((open, up.saturating_sub(1))),
                KeyCode::PageUp => Some((open, up.saturating_add(20).min(end))),
                KeyCode::PageDown => Some((open, up.saturating_sub(20))),
                _ => Some((open, up)),
            };
            return true;
        }
        false
    }

    fn model_picker_key(&mut self, k: KeyEvent) -> bool {
        // the /model, /effort and /rewind pickers': ↑↓ a row, Enter takes
        // it, as tern's click does
        if !self.tern
            && let Some((open @ (Panel::Model(i) | Panel::Effort(i) | Panel::Rewind(i)), at)) = self.panel
        {
            let turns = self.agents[i].turns.len();
            // read once: a refresh of the plan's models can take `auto` away
            let efforts = if matches!(open, Panel::Effort(_)) { self.efforts_of(i) } else { Vec::new() };
            let rows = match open {
                Panel::Model(_) => self.picker_models().count(),
                Panel::Effort(_) => efforts.len(),
                _ => turns,
            };
            let at = match (open, self.rewind_ask) {
                // the row of the message asked about, whatever came in since
                (Panel::Rewind(_), Some((k, _))) => turns.saturating_sub(1 + k),
                _ => (at as usize).min(rows.saturating_sub(1)),
            };
            match k.code {
                KeyCode::Up | KeyCode::Down if rows > 0 => {
                    let to = if k.code == KeyCode::Up { at.saturating_sub(1) } else { (at + 1).min(rows - 1) };
                    self.panel = Some((open, to as u16));
                    // the newest first: the preview shows the one picked
                    if let Panel::Rewind(_) = open {
                        self.on_msg(tsp::Msg::RewindPick((turns - 1 - to).to_string()));
                    }
                }
                KeyCode::Enter if rows > 0 => {
                    let m = match open {
                        Panel::Model(_) => tsp::Msg::Model(self.picker_models().nth(at).map_or_else(|| "default".into(), |(model, _)| model)),
                        Panel::Effort(_) => tsp::Msg::Effort(efforts[at].to_owned()),
                        // the first Enter asks, as tern's confirm strip does
                        // the one it asked about, whatever came in since
                        _ if let Some((k, _)) = self.rewind_ask => tsp::Msg::Rewind(k.to_string()),
                        _ => tsp::Msg::RewindAsk((turns - 1 - at).to_string()),
                    };
                    self.on_msg(m);
                }
                // Esc on the question keeps the conversation and the picker
                KeyCode::Esc | KeyCode::Char('q') if matches!(open, Panel::Rewind(_)) && self.rewind_ask.is_some() => {
                    self.rewind_ask = None;
                    self.panel = Some((open, at as u16));
                }
                KeyCode::Esc | KeyCode::Char('q') => self.panel = None,
                _ => {}
            }
            return true;
        }
        false
    }

    fn copy_picker_key(&mut self, k: KeyEvent) -> bool {
        // the Copy picker's: ↑↓ a row, Enter copies it by OSC 52 (as a
        // click on it in tern), PgUp PgDn scroll its preview
        if !self.tern
            && let Some((Panel::Copy, scroll)) = self.panel
        {
            let ids: Vec<String> = self.copy_rows().into_iter().map(|r| r.0).collect();
            let at = ids.iter().position(|id| *id == self.copy_pick).unwrap_or(0);
            match k.code {
                KeyCode::Up | KeyCode::Down if !ids.is_empty() => {
                    let to = if k.code == KeyCode::Up { at.saturating_sub(1) } else { (at + 1).min(ids.len() - 1) };
                    self.copy_pick = ids[to].clone();
                    self.panel = Some((Panel::Copy, 0));
                }
                KeyCode::PageUp => self.panel = Some((Panel::Copy, scroll.saturating_sub(10))),
                KeyCode::PageDown => self.panel = Some((Panel::Copy, scroll.saturating_add(10).min(self.panel_end.get()))),
                KeyCode::Enter if !ids.is_empty() => {
                    if let Some(osc) = self.on_msg(tsp::Msg::Copy(ids[at].clone())).copy {
                        let mut out = io::stdout();
                        let _ = out.write_all(osc.as_bytes());
                        let _ = out.flush();
                        self.info("copied: the terminal puts it on the clipboard if it takes OSC 52".into());
                    }
                }
                KeyCode::Esc | KeyCode::Char('q') => self.panel = None,
                _ => {}
            }
            return true;
        }
        false
    }

    fn branch_ids(&self) -> Vec<String> {
        let commits = self.log.as_ref().map_or(&[][..], |(commits, _, _)| commits.as_slice());
        if !self.review.branch_query.is_empty() {
            return commits.iter().filter(|commit| self.branch_commit_matches(commit)).map(|commit| format!("c:{}", commit.short)).collect();
        }
        let shown = self.commits_shown(commits.len());
        self.agents
            .iter()
            .filter(|member| !member.removed)
            .map(|member| format!("m:{}", member.name))
            .chain(commits[..shown].iter().map(|commit| format!("c:{}", commit.short)))
            .chain((shown < commits.len()).then(|| "c:more".into()))
            .chain(self.prs().iter().map(|[number, ..]| format!("p:{number}")))
            .collect()
    }

    fn branch_panel_key(&mut self, k: KeyEvent, ctrl: bool) -> bool {
        // Ctrl+B: the Branch panel, as the branch seg's click in tern
        if !self.tern && ctrl && k.code == KeyCode::Char('b') {
            self.open_branch();
            return true;
        }
        // its keys: ↑↓ a row and its change, Enter the rest of the commits,
        // m merges a branch that waits, PgUp PgDn scroll the change
        if (self.tern || self.surface.browser)
            && matches!(self.panel, Some((Panel::Branch, _)))
            && !k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER)
        {
            let query = &mut self.review.branch_query;
            match k.code {
                KeyCode::Char(ch) if ch.is_ascii_hexdigit() => {
                    if query.len() < 64 {
                        query.push(ch.to_ascii_lowercase());
                        self.sync_branch_search();
                    }
                    return true;
                }
                KeyCode::Backspace if !query.is_empty() => {
                    query.pop();
                    self.sync_branch_search();
                    return true;
                }
                KeyCode::Esc if !query.is_empty() => {
                    query.clear();
                    self.sync_branch_search();
                    return true;
                }
                _ => {}
            }
        }
        let navigation = k.modifiers.is_empty() && matches!(k.code, KeyCode::Up | KeyCode::Down | KeyCode::Enter | KeyCode::Esc);
        if (!self.tern || navigation)
            && let Some((Panel::Branch, scroll)) = self.panel
        {
            match k.code {
                KeyCode::Up | KeyCode::Down => {
                    let ids = self.branch_ids();
                    let by = if k.code == KeyCode::Up { -1 } else { 1 };
                    let next = ids.iter().position(|id| *id == self.branch_pick).map_or(0, |at| at.saturating_add_signed(by).min(ids.len() - 1));
                    let Some(id) = ids.into_iter().nth(next) else { return true };
                    // "N more" opens on Enter, not as it is passed
                    if id == "c:more" {
                        self.stop_branch_preview(false);
                        self.branch_pick = id;
                    } else {
                        self.pick_branch_row(&id);
                    }
                    self.panel = Some((Panel::Branch, 0));
                }
                KeyCode::Enter if self.branch_pick == "c:more" => {
                    self.pick_branch_row("c:more");
                    // on the first commit it did not list
                    if let Some(commit) = self.log.as_ref().and_then(|(commits, _, _)| commits.get(tsp::COMMITS_SHOWN)) {
                        self.pick_branch_row(&format!("c:{}", commit.short));
                    }
                }
                KeyCode::PageUp => self.panel = Some((Panel::Branch, scroll.saturating_sub(20))),
                KeyCode::PageDown => self.panel = Some((Panel::Branch, scroll.saturating_add(20).min(self.panel_end.get()))),
                KeyCode::Char('m') if !ctrl => {
                    if let Some(name) = self.branch_pick.strip_prefix("m:").filter(|n| self.hub.ready().iter().any(|(r, _)| r == n)).map(str::to_owned) {
                        self.panel = None;
                        self.merge(&format!("@{name}"), None);
                    }
                }
                KeyCode::Esc | KeyCode::Char('q') => self.open_branch(),
                _ => {}
            }
            return true;
        }
        false
    }

    fn spend_panel_key(&mut self, k: KeyEvent) -> bool {
        if !self.tern
            && let Some((Panel::Spend, _)) = self.panel
        {
            match k.code {
                KeyCode::Enter if self.spend_detail.is_some() => {
                    self.spend_detail = None;
                }
                KeyCode::Left | KeyCode::Right => self.next_spend_detail(k.code == KeyCode::Left),
                _ => return false,
            }
            return true;
        }
        false
    }

    fn scroll_panel_key(&mut self, k: KeyEvent, ctrl: bool) -> bool {
        // a reply under a post in My messages takes the keys but Esc
        if let Some((open, scroll)) = self.panel
            && ((self.replying().is_none() && self.noting.is_none()) || k.code == KeyCode::Esc)
        {
            self.panel = match k.code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => None,
                // its own key closes a panel, the other's switches to it
                KeyCode::Char('t') if ctrl => (open != Panel::Tasks).then_some((Panel::Tasks, 0)),
                KeyCode::Char('o') if ctrl && open != Panel::Members => self.open_models(),
                KeyCode::Up => Some((open, scroll.saturating_sub(1))),
                KeyCode::Down => Some((open, scroll.saturating_add(1).min(self.panel_end.get()))),
                KeyCode::PageUp => Some((open, scroll.saturating_sub(20))),
                KeyCode::PageDown => Some((open, scroll.saturating_add(20).min(self.panel_end.get()))),
                _ => Some((open, scroll)),
            };
            return true;
        }
        false
    }

    fn detail_key(&mut self, k: KeyEvent) -> bool {
        if self.detail.is_some() {
            match k.code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => self.detail = None,
                KeyCode::Up => self.scroll_detail(-1),
                KeyCode::Down => self.scroll_detail(1),
                KeyCode::PageUp => self.scroll_detail(-20),
                KeyCode::PageDown => self.scroll_detail(20),
                _ => {}
            }
            return true;
        }
        false
    }
}
