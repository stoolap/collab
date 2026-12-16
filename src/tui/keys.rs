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

//! Keys, clicks and the wheel, the shortcuts, and the composer's completion.

use super::layout::Decision;
use super::*;

impl App {
    pub(super) fn key(&mut self, k: KeyEvent) {
        self.key_at(k, Instant::now());
    }

    pub(super) fn plan_decision(&self) -> Option<Decision> {
        let (i, _) = self.plan.as_ref()?;
        self.plan_waiting(*i).then(|| Decision::Plan(self.entries[*i].post))
    }

    fn plan_key(&mut self, ok: bool, now: Instant) {
        if self.plan_decision().is_some_and(|decision| self.decision_is_ready(decision, now)) {
            self.plan_verdict(ok);
        }
    }

    pub(super) fn key_at(&mut self, k: KeyEvent, now: Instant) {
        self.handle_key(k, now);
        self.settle_review_navigation();
        self.refresh_review_draft();
    }

    fn handle_key(&mut self, k: KeyEvent, now: Instant) {
        if k.code == KeyCode::Esc && self.has_tool_check() {
            self.cancel_model_choice(None);
        }
        if let Some(window) = &mut self.other_endpoints {
            if window.key(k) {
                self.other_endpoints = None;
            }
            return;
        }
        if let Some(group) = &mut self.sign_in {
            if let Some(action) = group.window.key(k)
                && let Some(copy) = self.on_msg(tsp::Msg::SignInAction(action)).copy
            {
                let mut out = io::stdout();
                let _ = out.write_all(copy.as_bytes());
                let _ = out.flush();
            }
            return;
        }
        if self.close_key(k) || self.question_key(k) {
            return;
        }
        if self.check_key(k) {
            return;
        }
        if k.code == KeyCode::Esc && self.task_verdict_open() {
            return self.close_review_panel();
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        // Ctrl+D leaves, as a shell's end of input: only with nothing being
        // written, so a slip loses no message; Ctrl+C no longer
        // does, so a copy's habit does not stop the group
        if ctrl && k.code == KeyCode::Char('d') {
            if self.input.is_empty() {
                self.ask_to_close();
            }
            return;
        }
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
            return;
        }
        // Ctrl+P: My Messages, opened or closed (Ctrl+G, K, Y and J are
        // tern's editor chords while something is written)
        if ctrl && k.code == KeyCode::Char('p') {
            self.panel = (self.panel.map(|(p, _)| p) != Some(Panel::Inbox)).then_some((Panel::Inbox, 0));
            return;
        }
        if let Some((Panel::Inbox, scroll)) = self.panel {
            match (self.reading, k.code) {
                // Esc in a conversation goes back to the list, as ← Back
                // does; on the list it closes the window
                (Some(_), KeyCode::Esc) => return self.read(None),
                // on the list ↑↓ pick a conversation and Enter opens it, in
                // tern too
                (None, KeyCode::Up) => return self.panel = Some((Panel::Inbox, scroll.saturating_sub(1))),
                (None, KeyCode::Down) => return self.panel = Some((Panel::Inbox, (scroll + 1).min(self.inbox().len().saturating_sub(1) as u16))),
                // PgUp PgDn a page of them, never past the last
                (None, KeyCode::PageUp) => return self.panel = Some((Panel::Inbox, scroll.saturating_sub(10))),
                (None, KeyCode::PageDown) => {
                    return self.panel = Some((Panel::Inbox, scroll.saturating_add(10).min(self.inbox().len().saturating_sub(1) as u16)));
                }
                (None, KeyCode::Enter) => {
                    if let Some(&(i, ..)) = self.inbox().get(scroll as usize) {
                        self.read(Some(i));
                    }
                    return;
                }
                // the rest are tern's buttons and clicks
                _ if self.tern => {}
                // Ctrl+G shows it in the stream, as Show in stream does
                (Some(i), KeyCode::Char('g')) if ctrl => {
                    self.goto(i);
                    self.sel = Some(i);
                    return;
                }
                // Ctrl+R reviews a plan in it, as Enter on its card in the
                // stream does
                (Some(i), KeyCode::Char('r')) if ctrl && let Some(p) = self.plan_in(i) => return self.open_plan(p),
                // its lines from the newest up
                (Some(_), KeyCode::PageUp) => return self.panel = Some((Panel::Inbox, scroll.saturating_add(10).min(self.panel_end.get()))),
                (Some(_), KeyCode::PageDown) => return self.panel = Some((Panel::Inbox, scroll.saturating_sub(10))),
                _ => {}
            }
        }
        // a note on a line of the Diff panel takes the keys: Enter adds it,
        // Esc drops it, and either gives the draft back; Enter in the Plan
        // panel's Send back field sends the plan back
        if self.noting.is_some() {
            match k.code {
                KeyCode::Enter if k.modifiers.is_empty() && self.noting.as_ref().is_some_and(|n| n.0 == Self::PLAN_BACK) => {
                    return self.plan_key(false, now);
                }
                KeyCode::Enter if k.modifiers.is_empty() => return self.add_note(),
                KeyCode::Esc => return self.drop_note(),
                _ => {}
            }
        }
        if k.code == KeyCode::Esc && matches!(self.panel, Some((Panel::Plan | Panel::Diff, _))) {
            return self.close_review_panel();
        }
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
            return;
        }
        // the Plan panel's: ↑↓ a row, Enter a note on it, a approves, b
        // opens the field for why it goes back, in one post to its author
        if !self.tern
            && self.noting.is_none()
            && let (Some((Panel::Plan, row)), Some((i, _))) = (self.panel, &self.plan)
        {
            let last = tsp::plan_rows(&self.entries[*i].detail).len().saturating_sub(1) as u16;
            match k.code {
                KeyCode::Up => self.panel = Some((Panel::Plan, row.saturating_sub(1))),
                KeyCode::Down => self.panel = Some((Panel::Plan, (row + 1).min(last))),
                KeyCode::PageUp => self.panel = Some((Panel::Plan, row.saturating_sub(20))),
                KeyCode::PageDown => self.panel = Some((Panel::Plan, row.saturating_add(20).min(last))),
                KeyCode::Enter => self.note_at(row as usize),
                KeyCode::Char(c @ ('a' | 'b')) if !ctrl => self.plan_key(c == 'a', now),
                KeyCode::Char('s') if !ctrl => self.send_plan_notes(),
                KeyCode::Char('q') => self.close_review_panel(),
                _ => {}
            }
            return;
        }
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
            return;
        }
        // Tern's Members picker: ←→ step through the effort choices.
        if self.tern
            && matches!(self.panel, Some((Panel::Members, _)))
            && matches!(k.code, KeyCode::Left | KeyCode::Right)
            && k.modifiers.is_empty()
            && let Some(i) =
                self.agents.iter().position(|a| !a.removed && Some(&a.name) == self.crew.as_ref()).or_else(|| self.agents.iter().position(|a| !a.removed))
        {
            let steps: Vec<&str> = effort_steps(self.agents[i].harness).collect();
            let at = steps.iter().position(|e| *e == self.agents[i].effort.as_deref().unwrap_or("default")).unwrap_or(0);
            let to = if k.code == KeyCode::Left { at.saturating_sub(1) } else { (at + 1).min(steps.len() - 1) };
            self.on_msg(tsp::Msg::SetEffort(i, steps[to].to_owned()));
            return;
        }
        // the Members window's: Tab a member, ↑↓ a model and Enter switches
        // to it, ←→ its effort at once, as tern's clicks
        if !self.tern
            && let Some((Panel::Members, at)) = self.panel
        {
            let members: Vec<usize> = (0..self.agents.len()).filter(|&i| !self.agents[i].removed).collect();
            let picked = members.iter().position(|&i| Some(&self.agents[i].name) == self.crew.as_ref()).unwrap_or(0);
            let Some(&i) = members.get(picked) else {
                self.panel = None;
                return;
            };
            let levels = efforts_for(self.agents[i].harness);
            let effort = levels.iter().position(|e| *e == self.agents[i].effort.as_deref().unwrap_or("default")).unwrap_or(0);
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
                    let to = if k.code == KeyCode::Left { effort.saturating_sub(1) } else { (effort + 1).min(levels.len() - 1) };
                    self.on_msg(tsp::Msg::SetEffort(i, levels[to].to_owned()));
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
            return;
        }
        // Esc closes the tray's peek first, as its ×, but an entry's box
        // over it first
        if !self.tern && self.panel.is_none() && self.detail.is_none() && self.peek.is_some() && k.code == KeyCode::Esc {
            self.peek = None;
            return;
        }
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
            return;
        }
        // the /model, /effort and /rewind pickers': ↑↓ a row, Enter takes
        // it, as tern's click does
        if !self.tern
            && let Some((open @ (Panel::Model(i) | Panel::Effort(i) | Panel::Rewind(i)), at)) = self.panel
        {
            let turns = self.agents[i].turns.len();
            let rows = match open {
                Panel::Model(_) => self.picker_models().count(),
                Panel::Effort(_) => efforts_for(self.agents[i].harness).len(),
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
                        Panel::Effort(_) => tsp::Msg::Effort(efforts_for(self.agents[i].harness)[at].to_owned()),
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
            return;
        }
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
            return;
        }
        // Ctrl+B: the Branch panel, as the branch seg's click in tern
        if !self.tern && ctrl && k.code == KeyCode::Char('b') {
            return self.open_branch();
        }
        // its keys: ↑↓ a row and its change, Enter the rest of the commits,
        // m merges a branch that waits, PgUp PgDn scroll the change
        if !self.tern
            && let Some((Panel::Branch, scroll)) = self.panel
        {
            let ids: Vec<String> = self.branch_rows().into_iter().filter_map(|(id, _)| id).collect();
            let at = ids.iter().position(|id| *id == self.branch_pick);
            let to = |by: isize| at.map_or(0, |a| a.saturating_add_signed(by).min(ids.len().saturating_sub(1)));
            match k.code {
                KeyCode::Up | KeyCode::Down if !ids.is_empty() => {
                    let id = ids[to(if k.code == KeyCode::Up { -1 } else { 1 })].clone();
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
                    if let Some(id) = self.branch_rows().into_iter().filter_map(|(id, _)| id).filter(|id| id.starts_with("c:")).nth(tsp::COMMITS_SHOWN) {
                        self.pick_branch_row(&id);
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
            return;
        }
        if !self.tern
            && let Some((Panel::Spend, _)) = self.panel
        {
            match k.code {
                KeyCode::Enter if self.spend_detail.is_some() => {
                    self.spend_detail = None;
                    return;
                }
                KeyCode::Left | KeyCode::Right => return self.next_spend_detail(k.code == KeyCode::Left),
                _ => {}
            }
        }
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
            return;
        }
        if self.detail.is_some() {
            match k.code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => self.detail = None,
                KeyCode::Up => self.scroll_detail(-1),
                KeyCode::Down => self.scroll_detail(1),
                KeyCode::PageUp => self.scroll_detail(-20),
                KeyCode::PageDown => self.scroll_detail(20),
                _ => {}
            }
            return;
        }
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        // with the stream lifted or an entry picked, Esc returns it to its
        // end, as its last row says, and denies or puts off nothing
        if k.code == KeyCode::Esc && (self.sel.is_some() || self.lift.get() != 0) {
            return self.key_rest(k, now);
        }
        // a member's permission ask takes them first, as Claude Code's,
        // with nothing written: ↑↓ or 1–3 move its ❯, Enter
        // answers with it, Esc denies; a number does not answer, so a
        // message begun "1." as the ask comes allows nothing
        if !ctrl
            && !alt
            && self.panel.is_none()
            && self.searching.is_none()
            && !self.tern
            && self.input.is_empty()
            && let Some(&ix) = self.asks.front()
        {
            let serial = self.entries[ix].serial;
            let at = if self.layout.ask_at.0 == serial { self.layout.ask_at.1 } else { 0 };
            let answers = self.answers();
            let n = answers.len();
            let decision = Decision::Ask(serial);
            if match k.code {
                KeyCode::Up | KeyCode::Down | KeyCode::Char('1'..='3') => !self.decision_is_shown(decision),
                KeyCode::Enter | KeyCode::Esc => !self.decision_is_ready(decision, now),
                _ => false,
            } {
                return;
            }
            match k.code {
                KeyCode::Up => return self.layout.ask_at = (serial, (at + n - 1) % n),
                KeyCode::Down => return self.layout.ask_at = (serial, (at + 1) % n),
                KeyCode::Char(c @ '1'..='3') if ((c as u8 - b'1') as usize) < n => return self.layout.ask_at = (serial, (c as u8 - b'1') as usize),
                KeyCode::Enter => return self.answer(answers[at].1, answers[at].2),
                KeyCode::Esc => return self.answer(false, false),
                _ => {}
            }
        }
        // a poll not voted on takes the keys as Claude Code's question
        // does, with nothing written: ↑↓ move its ❯,
        // Enter or 1–n votes at once, ←→ go to the other polls, Esc puts
        // it off; None of these first takes its why in its row; under an
        // ask the keys it leaves start a message
        if !ctrl
            && !alt
            && self.panel.is_none()
            && self.searching.is_none()
            && !self.tern
            && self.input.is_empty()
            && self.asks.is_empty()
            && let Some((id, .., options, tabs)) = self.ballot()
        {
            let n = options.len();
            let at = if self.poll_at.0 == id { self.poll_at.1.min(n - 1) } else { 0 };
            let decision = Decision::Poll(id);
            if match k.code {
                KeyCode::Up | KeyCode::Down | KeyCode::Left | KeyCode::Right => !self.decision_is_shown(decision),
                KeyCode::Enter | KeyCode::Esc | KeyCode::Char('0'..='9') => !self.decision_is_ready(decision, now),
                _ => false,
            } {
                return;
            }
            if let Some((w, mut why)) = self.layout.poll_why.take()
                && w == id
            {
                match k.code {
                    KeyCode::Char(c) => why.push(c),
                    KeyCode::Backspace if why.pop().is_none() => return,
                    KeyCode::Enter if !why.trim().is_empty() => return self.vote_now(id, at + 1, why.trim()),
                    KeyCode::Esc | KeyCode::Up | KeyCode::Down => return,
                    _ => {}
                }
                self.layout.poll_why = Some((w, why));
                return;
            }
            match k.code {
                KeyCode::Up => self.poll_at = (id, (at + n - 1) % n),
                KeyCode::Down => self.poll_at = (id, (at + 1) % n),
                KeyCode::Left | KeyCode::Right if tabs.len() > 1 => {
                    let i = tabs.iter().position(|&t| t == id).unwrap_or(0);
                    let next = if k.code == KeyCode::Left { (i + tabs.len() - 1) % tabs.len() } else { (i + 1) % tabs.len() };
                    self.put_off.remove(&tabs[next]);
                    self.poll_at = (tabs[next], 0);
                }
                KeyCode::Enter => self.poll_pick(id, at + 1),
                KeyCode::Esc => _ = self.put_off.insert(id),
                KeyCode::Char(c) => {
                    if let Some(d) = c.to_digit(10).map(|d| d as usize).filter(|d| (1..=n).contains(d)) {
                        self.poll_pick(id, d);
                    }
                }
                _ => return self.key_rest(k, now),
            }
            return;
        }
        self.key_rest(k, now)
    }

    /// The keys past the poll's: the composer's and the screen's.
    fn key_rest(&mut self, k: KeyEvent, now: Instant) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        // while Ctrl+R searches, the message line is its query: Esc gives
        // the draft back, an Enter that finds nothing sends nothing
        if self.searching.is_some() {
            match k.code {
                KeyCode::Esc => return self.input.set(self.searching.take().unwrap_or_default()),
                KeyCode::Enter | KeyCode::Tab if self.list().is_empty() => return,
                _ => {}
            }
        }
        // while a / or @ list shows: ↑↓ pick, Tab or Enter completes
        let listed = self.list().len();
        if listed > 0 && !ctrl && !alt {
            match k.code {
                KeyCode::Up => return self.pick = (self.pick.min(listed - 1) + listed - 1) % listed,
                KeyCode::Down => return self.pick = (self.pick.min(listed - 1) + 1) % listed,
                KeyCode::Tab | KeyCode::Enter if self.complete(k.code == KeyCode::Enter) => return,
                _ => {}
            }
        }
        self.pick = 0;
        // Tab, or → at the end, takes the rest of a message sent before
        if matches!(k.code, KeyCode::Tab | KeyCode::Right)
            && !ctrl
            && !alt
            && let Some(rest) = self.history_ghost()
        {
            let text = format!("{}{rest}", self.input.text());
            return self.input.set(text);
        }
        // Tab takes the newest suggestion, or only the reply recipient's.
        // A key already in flight may arrive as the deadline passes.
        if k.code == KeyCode::Tab && self.input.is_empty() && !self.ghosts.is_empty() {
            let now = Instant::now();
            if let Some(e) = self.replying() {
                if let Some((i, body)) = self.ghosts.iter().enumerate().find_map(|(i, g)| (g.expires > now).then_some((i, g.for_member(&e.who)?))) {
                    let body = body.to_owned();
                    self.ghosts.remove(i);
                    return self.input.set(body);
                }
            } else if self.ghosts.last().is_some_and(|g| g.expires > now)
                && let Some(g) = self.ghosts.pop()
            {
                return self.input.set(g.text);
            }
        }
        match k.code {
            // while something is written, permission requests take Ctrl keys
            // only, so typing never answers one
            KeyCode::Char(c @ ('y' | 'a' | 'n')) if ctrl => {
                if self.ask_serial().is_some_and(|id| self.decision_is_ready(Decision::Ask(id), now)) {
                    self.answer(c != 'n', c == 'a');
                }
            }
            // some terminals send Ctrl+H for Backspace
            // a reference ("pr://1364") goes whole
            KeyCode::Backspace | KeyCode::Char('h') if k.code == KeyCode::Backspace || ctrl => match refs::token_at(self.input.text(), self.input.cursor()) {
                Some((s, e)) => {
                    let (s, e) = (self.input.text()[..s].encode_utf16().count(), self.input.text()[..e].encode_utf16().count());
                    self.input.edit(s, e, "", s);
                }
                None => self.input.backspace(),
            },
            KeyCode::Delete => self.input.delete(),
            KeyCode::Left => self.input.left(),
            KeyCode::Right => self.input.right(),
            KeyCode::Home => self.input.home(),
            KeyCode::End => self.input.end(),
            KeyCode::Char('e') if ctrl => self.input.end(),
            KeyCode::Char('w') if ctrl => self.input.delete_word(),
            KeyCode::Char('u') if ctrl => self.input.delete_to_home(),
            KeyCode::Char('j') if ctrl => self.input.insert('\n'),
            KeyCode::Enter if alt || k.modifiers.contains(KeyModifiers::SHIFT) => self.input.insert('\n'),
            KeyCode::Char('g') if ctrl => self.next_mention(),
            KeyCode::Char('r') if ctrl && self.searching.is_none() => {
                self.searching = Some(self.input.text().to_owned());
                self.input.clear();
            }
            KeyCode::Char('t') if ctrl => self.panel = Some((Panel::Tasks, 0)),
            KeyCode::Char('o') if ctrl => self.panel = self.open_models(),
            KeyCode::Char('f') if ctrl => {
                self.filter = match self.filter {
                    Filter::All => Filter::Group,
                    Filter::Group if !self.agents.is_empty() => Filter::Agent(0),
                    Filter::Agent(i) if i + 1 < self.agents.len() => Filter::Agent(i + 1),
                    _ => Filter::All,
                };
                self.sel = None;
            }
            KeyCode::Char(c) if !ctrl => self.input.insert(c),
            // a pick in the composer votes, the why after it if any
            KeyCode::Enter if !self.tern && self.voting().is_some() && self.cast() => {}
            KeyCode::Enter if !self.input.is_empty() => self.submit_input(true),
            KeyCode::Enter => {
                // a done notice waiting on a review opens its change
                // and a plan post, its rows to note
                if let Some(s) = self.sel {
                    match self.review_of(&self.entries[s]).map(|r| r.0).filter(|_| !self.tern) {
                        Some(id) => {
                            self.open_diff(id);
                            self.sel = None;
                        }
                        // or the notice that one waits for the person
                        None if !self.tern
                            && let Some(p) = Some(s).filter(|&s| is_plan(&self.entries[s])).or_else(|| self.approval_plan(&self.entries[s])) =>
                        {
                            self.open_plan(p);
                            self.sel = None;
                        }
                        None => self.detail = Some((s, 0)),
                    }
                }
            }
            KeyCode::Esc => {
                // lifted or with an entry picked, it returns the stream to
                // its end, as the stream's last row says, and keeps what is
                // written
                let picked = self.sel.take().is_some();
                if self.lift.replace(0) == 0 && !picked && !(self.tern && self.clear_address(None)) {
                    self.input.clear();
                    self.pasted.clear();
                }
            }
            // in a draft of several lines they move the caret, past its
            // first or last line they pick in the stream, as tern's own
            // editor does
            KeyCode::Up if !self.tern && self.sel.is_none() && self.input.up() => {}
            KeyCode::Down if !self.tern && self.sel.is_none() && self.input.down() => {}
            KeyCode::Up => self.select(-1),
            KeyCode::Down => self.select(1),
            KeyCode::PageUp => self.select(-10),
            KeyCode::PageDown => self.select(10),
            // to see what a terminal sends for a key collab does not know
            _ => crate::log!("key not handled: {k:?}"),
        }
    }

    pub(super) fn submit_input(&mut self, reply_in_inbox: bool) {
        self.submit_input_to(reply_in_inbox, self.watched().map(str::to_owned));
    }

    /// The member a draft that names no one goes to: the one whose stream
    /// shows, unless a reply is written.
    pub(super) fn watched(&self) -> Option<&str> {
        let Filter::Agent(i) = self.filter else { return None };
        self.replying().is_none().then_some(self.agents[i].name.as_str())
    }

    /// Sends the draft; one that names no one goes to `watched`, the member
    /// watched when it was sent.
    pub(super) fn submit_input_to(&mut self, reply_in_inbox: bool, watched: Option<String>) {
        if self.task_verdict_open() {
            return self.finish_task_verdict();
        }
        let input = self.input.text().trim();
        if input == "/review" || input.starts_with("/review ") {
            return self.submit_review_draft();
        }
        // An emoticon last, with no space after it, is an emoji too.
        self.input.emoji_word();
        let draft = self.input.take();
        let mut text = self.prepare_input(&draft);
        if let Some(addressed) = watched.and_then(|name| self.address_to(&name, &text)) {
            text = addressed;
        }
        self.pasted.clear();
        self.submit_text(text.trim(), reply_in_inbox);
        self.sel = None;
        // Tern My messages keeps each message unread until it is opened there.
        if !self.tern {
            self.unread.clear();
        }
    }

    pub(super) fn prepare_input(&self, text: &str) -> String {
        // Wrap attachments before putting back any previously marked paste.
        refs::written(&self.unmarked(attachments(text)))
    }

    /// The post what is written answers: in the conversation read in My
    /// messages, its newest not the person's.
    pub(super) fn replying(&self) -> Option<&Entry> {
        if !matches!(self.panel, Some((Panel::Inbox, _))) {
            return None;
        }
        let i = self.reading.filter(|&i| i < self.entries.len())?;
        if let Some(question) = self.surface.task_wait_reply
            && let Some(e) = self.entries.iter().rev().find(|e| e.post == question)
        {
            return Some(e);
        }
        let newest = self.thread(i).into_iter().rev().find(|&j| self.entries[j].kind != Kind::Mine);
        self.entries.get(newest.unwrap_or(i)).filter(|e| e.post > 0)
    }

    pub(super) fn visible(&self, e: &Entry) -> bool {
        // a request shows above the message line until answered, and its
        // tool call is already in the stream
        // and a subagent's step is in its sheet
        if matches!(e.kind, Kind::Ask(_)) || !e.under.is_empty() || e.attempt == AttemptLine::Discarded {
            return false;
        }
        match self.filter {
            Filter::All => !e.hidden,
            Filter::Group => matches!(e.kind, Kind::Mine | Kind::Post { .. } | Kind::Notice),
            Filter::Agent(i) => e.agent == Some(i) || e.who == self.agents[i].name || e.to.contains(&i),
        }
    }

    /// The members a message of the person's goes to, as the hub reads it:
    /// the members it names outside quotes and code, or every one when it
    /// names none of them or @all.
    pub(super) fn addressed(&self, body: &str) -> Vec<usize> {
        let mut named = Vec::new();
        crate::runtime::hub::for_each_addressed(body, |n| named.push(n.to_owned()));
        let member = |n: &String| n == "all" || self.agents.iter().any(|a| !a.removed && a.name == *n);
        let all = !named.iter().any(member) || named.iter().any(|n| n == "all");
        self.agents.iter().enumerate().filter(|(_, a)| !a.removed && (all || named.contains(&a.name))).map(|(i, _)| i).collect()
    }

    /// The draft as it is sent: while one member's stream shows, a message
    /// that names no one goes to that member. A reply goes as written.
    pub(super) fn addressed_draft(&self, text: &str) -> Option<String> {
        self.address_to(self.watched()?, text)
    }

    /// `text` addressed to `name` when it names no member nor @all outside
    /// quotes and code, `!` cutting in on it. A command and a shell line go
    /// as written.
    pub(super) fn address_to(&self, name: &str, text: &str) -> Option<String> {
        let text = text.trim();
        if text.is_empty() || text.starts_with('/') || text.starts_with('$') {
            return None;
        }
        let mut named = false;
        crate::runtime::hub::for_each_addressed(text, |n| named |= n == "all" || self.agents.iter().any(|a| !a.removed && a.name == n));
        if named {
            return None;
        }
        Some(match text.strip_prefix('!') {
            Some(rest) => format!("!@{name} {}", rest.trim_start()),
            None => format!("@{name} {text}"),
        })
    }

    pub(super) fn select(&mut self, by: isize) {
        let shown: Vec<usize> = (0..self.entries.len()).filter(|&i| self.visible(&self.entries[i])).collect();
        if shown.is_empty() {
            return;
        }
        let at = match self.sel.and_then(|s| shown.iter().position(|&i| i == s)) {
            Some(p) => p as isize + by,
            None if by < 0 => shown.len() as isize + by,
            None => return,
        };
        self.sel = if at >= shown.len() as isize { None } else { Some(shown[at.max(0) as usize]) };
        self.unread.retain(|&i| Some(i) != self.sel);
        // the view goes with the selection, not where the wheel left it
        self.lift.set(0);
    }

    /// Selects the oldest post that mentions the user and is not read yet.
    pub(super) fn next_mention(&mut self) {
        if self.unread.is_empty() {
            return;
        }
        let ix = self.unread.remove(0);
        if !self.visible(&self.entries[ix]) {
            self.filter = Filter::All;
        }
        self.sel = Some(ix);
    }

    /// The text with each paste's mark put back as what it stands for.
    pub(super) fn unmarked(&self, mut text: String) -> String {
        for (mark, full) in &self.pasted {
            // One image mark stands for one paste, not for copies typed in the draft.
            text = if mark.starts_with("[image ") { text.replacen(mark, full, 1) } else { text.replace(mark, full) };
        }
        text
    }

    /// The Help panel, as tern's: its keys a group each, the terminal's
    /// own after them, what a rule is and where the two files are, then
    /// the commands, in two columns when `width` holds them.
    pub(super) fn keys_lines(&self, width: usize) -> Vec<Line<'static>> {
        const KEY_W: usize = 22;
        let head = |h: &str| Line::styled(h.to_owned(), Style::default().add_modifier(Modifier::BOLD));
        let key = Style::default().fg(Color::Cyan);
        // a row whose words wrap under its words, not under its key, in
        // `w` cells; each line its key's cell and its words', unpadded
        let cells = |k: &str, what: &str, w: usize| -> Vec<(String, String)> {
            let words = wrap(what, w.saturating_sub(KEY_W + 1).max(20));
            let mut out = vec![(format!("{k:<KEY_W$} "), words.first().cloned().unwrap_or_default())];
            out.extend(words.into_iter().skip(1).map(|w| (" ".repeat(KEY_W + 1), w)));
            out
        };
        let line = |(k, what): (String, String)| vec![Span::styled(k, key), Span::raw(what)];
        let rows = |k: String, what: &str| -> Vec<Line<'static>> { cells(&k, what, width).into_iter().map(|c| Line::from(line(c))).collect() };
        let mut lines = Vec::new();
        for (group, keys) in tsp::KEYS {
            lines.push(head(group));
            for (ids, what) in *keys {
                let caps: Vec<String> = ids.iter().map(|id| keycap(id)).collect();
                lines.extend(rows(caps.join(" "), what));
            }
            lines.push(Line::default());
        }
        lines.push(head("In a terminal"));
        lines.extend(TERM_KEYS.iter().flat_map(|(k, what)| rows((*k).to_owned(), what)));
        lines.push(Line::default());
        let dim = Style::default().fg(Color::DarkGray);
        lines.push(head("Rules"));
        lines.push(Line::raw(
            "A rule refuses a member's tool call before it runs, and tells the member why. Each line is a rule: the tool | text its call holds | what to tell it. For example:",
        ));
        lines.push(Line::styled("  Bash | git stash pop | Never pop the shared stash", key));
        lines.extend(rows("rules file".into(), &self.paths.data.join(crate::rules::FILE).display().to_string()));
        lines.extend(rows("always allowed".into(), &self.paths.data.join(agents::ALLOWED).display().to_string()));
        lines.push(Line::styled("Ctrl+A adds to always allowed; delete a line to take it back.", dim));
        lines.push(Line::default());
        lines.push(head("Commands"));
        // two halves side by side when each has room for its words, as tern's
        let half = width / 2;
        if half >= KEY_W + 30 {
            let (first, second) = COMMANDS.split_at(COMMANDS.len().div_ceil(2));
            for (n, (c, what)) in first.iter().enumerate() {
                let left = cells(c, what, half - 1);
                let right = second.get(n).map_or(Vec::new(), |(c, what)| cells(c, what, half - 1));
                for k in 0..left.len().max(right.len()) {
                    let (key_cell, words) = left.get(k).cloned().unwrap_or_else(|| (" ".repeat(KEY_W + 1), String::new()));
                    let pad = half.saturating_sub(key_cell.chars().count() + words.chars().count());
                    let mut spans = line((key_cell, words + &" ".repeat(pad)));
                    if let Some(c) = right.get(k) {
                        spans.extend(line(c.clone()));
                    }
                    lines.push(Line::from(spans));
                }
            }
        } else {
            lines.extend(COMMANDS.iter().flat_map(|(c, what)| rows((*c).to_owned(), what)));
        }
        lines
    }

    /// A click on the terminal screen: the button drawn last under it
    /// does what tern's click on it does.
    pub(super) fn click(&mut self, at: Position) {
        let Some(m) = self.hit_at(at) else { return };
        if let Some(name) = tsp::button(&m) {
            self.used(&name);
        }
        let fx = self.on_msg(m);
        if let Some(osc) = fx.copy {
            let mut out = io::stdout();
            let _ = out.write_all(osc.as_bytes());
            let _ = out.flush();
        }
        if let Some(i) = fx.reveal.and_then(|serial| self.entry_index(serial)) {
            self.sel = Some(i);
        }
    }

    /// Who the message being written goes to, as the rule above it says:
    /// none for a command.
    pub(super) fn recipients(&self) -> Option<String> {
        // what is sent: the pastes in the draft put back, then the watched
        // member's address. It runs each frame: the attachments' wrapping,
        // which reads the disk and names no one, is left to the send.
        let draft = self.input.text().trim();
        let pasted = self.pasted.iter().any(|(mark, _)| draft.contains(mark.as_str())).then(|| self.unmarked(draft.to_owned()));
        let prepared = pasted.as_deref().map_or(draft, str::trim);
        let watched = self.addressed_draft(prepared);
        let text = watched.as_deref().unwrap_or(prepared);
        if text.starts_with('/') {
            return None;
        }
        let (urgent, body) = match text.strip_prefix('!') {
            Some(b) => (true, b),
            None => (false, text),
        };
        let mut named = Vec::new();
        crate::runtime::hub::for_each_addressed(body, |n| named.push(n.to_owned()));
        let verb = if urgent && !named.is_empty() { "interrupts" } else { "→" };
        if named.is_empty() || named.iter().any(|n| n == "all") {
            return Some(format!("{verb} everyone"));
        }
        let members: Vec<String> = named.iter().filter(|n| self.agents.iter().any(|a| !a.removed && a.name == **n)).map(|n| format!("@{n}")).collect();
        Some(if members.is_empty() { format!("→ no one: no member is named @{}", named[0]) } else { format!("{verb} {}", members.join(" ")) })
    }

    /// The members (and `@all`) whose name starts with the `@name` the
    /// cursor ends, with what each is doing: ↑↓ pick one for Tab or Enter.
    pub(super) fn mentions(&self) -> Vec<(String, String)> {
        let w = self.input.word();
        let Some(typed) = w.strip_prefix('@').or_else(|| w.strip_prefix("!@")) else { return Vec::new() };
        let mut out: Vec<(String, String)> =
            self.agents.iter().filter(|a| !a.removed && a.name.starts_with(typed)).map(|a| (format!("@{}", a.name), activity(a))).collect();
        if "all".starts_with(typed) {
            out.push(("@all".into(), "everyone".into()));
        }
        out
    }

    /// Has gh read the CI run `args` name after `after`, for the background
    /// shell `r` that waits on it.
    pub(super) fn read_run(&self, r: String, args: Vec<String>, after: Duration) {
        let Some(tx) = self.tx.clone() else { return };
        let root = self.paths.root.clone();
        let _ = thread::Builder::new().name("run".into()).spawn(move || {
            thread::sleep(after);
            let out =
                std::process::Command::new("gh").args(&args).current_dir(&root).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output();
            let jobs = out.ok().and_then(|o| String::from_utf8(o.stdout).ok()).and_then(|o| ci::read(&o));
            let _ = tx.send(Ev::Run(r, args, jobs));
        });
    }

    /// What `#word` offers: the board's tasks, the repository's pull
    /// requests and issues, the recent messages. The first `#` starts gh's
    /// read in the background; its list joins once read.
    fn hashes(&self) -> Vec<(String, String)> {
        let Some(typed) = self.input.word().strip_prefix('#') else { return Vec::new() };
        self.read_refs();
        let mut board = String::new();
        let _ = self.hub.board(&mut board);
        let messages: Vec<(i64, String, String)> = self
            .entries
            .iter()
            .rev()
            .filter(|e| e.post > 0 && matches!(e.kind, Kind::Post { .. } | Kind::Mine))
            .take(50)
            .map(|e| {
                let body = e.text.strip_prefix('[').and_then(|t| t.split_once("] ")).map_or(e.text.as_str(), |(_, b)| b);
                (e.post, e.who.clone(), body.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().to_owned())
            })
            .collect();
        let now = chrono::Utc::now().timestamp();
        refs::items(typed, self.after_re(), &refs::board_tasks(&board), &self.gh_refs.borrow().refs, &messages, now)
    }

    /// Starts gh's read of the pull requests and issues in the background,
    /// unless it is fresh or under way.
    fn read_refs(&self) {
        if let Some(tx) = &self.tx
            && self.gh_refs.borrow().wants_read()
        {
            self.gh_refs.borrow_mut().reading = true;
            let (tx, root) = (tx.clone(), self.paths.root.clone());
            let _ = thread::Builder::new().name("refs".into()).spawn(move || {
                let _ = tx.send(Ev::Refs(refs::read(&root)));
            });
        }
    }

    /// Whether "re " comes just before the word being written: "re #" is
    /// a reply, to a message nearly always.
    fn after_re(&self) -> bool {
        let before = &self.input.text()[..self.input.cursor() - self.input.word().len()];
        before.to_lowercase().strip_suffix("re ").is_some_and(|b| b.is_empty() || b.ends_with(char::is_whitespace))
    }

    /// The rest of the newest message the person sent that starts with what
    /// is typed (omp's predict), while the caret is at its end and nothing
    /// else offers a completion.
    pub(super) fn history_ghost(&self) -> Option<&str> {
        let typed = self.input.text();
        if typed.is_empty() || self.input.cursor() < typed.len() || self.input.all() || self.searching.is_some() || self.replying().is_some() {
            return None;
        }
        if !self.list().is_empty() {
            return None;
        }
        self.sent.iter().rev().find(|s| s.len() > typed.len() && s.starts_with(typed)).map(|s| &s[typed.len()..])
    }

    /// The list above the message line: the commands, else the members,
    /// else what `#` offers.
    pub(super) fn list(&self) -> Vec<(String, String)> {
        if self.searching.is_some() {
            return self
                .found()
                .into_iter()
                .map(|i| {
                    let lines = self.sent[i].lines().count();
                    let more = if lines > 1 { format!("+{} lines", lines - 1) } else { String::new() };
                    (self.sent[i].lines().next().unwrap_or_default().to_owned(), more)
                })
                .collect();
        }
        // a pull request or issue written out, not picked, gets its state's colour too
        if refs::on_github(self.input.text()) {
            self.read_refs();
        }
        let commands = self.commands();
        if commands.is_empty() {
            let mentions = self.mentions();
            return if mentions.is_empty() { self.hashes() } else { mentions };
        }
        commands.into_iter().map(|(c, w)| (c.to_owned(), w.to_owned())).collect()
    }

    /// Completes the item picked in the list. On Enter, an item already
    /// written whole (or a command that takes nothing) is left to send:
    /// returns false then.
    pub(super) fn complete(&mut self, enter: bool) -> bool {
        // Ctrl+R's pick goes in the message line whole, to edit or send
        if self.searching.is_some() {
            let found = self.found();
            let Some(&i) = found.get(self.pick.min(found.len().saturating_sub(1))) else { return false };
            self.pick = 0;
            self.searching = None;
            self.input.set(self.sent[i].clone());
            return true;
        }
        let list = self.list();
        let Some((item, _)) = list.get(self.pick.min(list.len().saturating_sub(1))) else { return false };
        let moved = self.pick > 0;
        self.pick = 0;
        // "#2841" written whole: Enter sends it unless the list's first is
        // that number, or ↑↓ picked another
        if let Some(n) = self.input.word().strip_prefix('#').filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            && enter
            && !moved
            && !refs::names(item, n)
        {
            return false;
        }
        if item.starts_with('/') {
            let name = item.split(' ').next().unwrap_or(item);
            if enter && (!item.contains(' ') || self.input.text() == name) {
                self.input.set(name.to_owned());
                return false;
            }
            self.input.set(format!("{name} "));
        } else {
            // "!@bo" keeps its "!"
            let w = self.input.word();
            let bang = if w.starts_with('!') { "!" } else { "" };
            if enter && w.trim_start_matches('!') == item {
                return false;
            }
            // "re #" and a message: re://2841 says the reply itself
            if item.starts_with("re://") && self.after_re() {
                let start = self.input.cursor() - w.len() - "re ".len();
                let at = self.input.text()[..start].encode_utf16().count();
                let cursor = self.input.text()[..self.input.cursor()].encode_utf16().count();
                self.input.edit(at, at + 3, "", cursor - 3);
            }
            self.input.replace_word(&format!("{bang}{} ", refs::shown(item)));
        }
        true
    }

    /// What Ctrl+R's query finds in what was sent: each message with every
    /// word of it, in any case, newest first.
    fn found(&self) -> Vec<usize> {
        let words: Vec<String> = self.input.text().split_whitespace().map(str::to_lowercase).collect();
        (0..self.sent.len())
            .rev()
            .filter(|&i| {
                let sent = self.sent[i].to_lowercase();
                words.iter().all(|w| sent.contains(w.as_str()))
            })
            .collect()
    }

    /// The commands that start with what is typed, while only a `/word` is:
    /// ↑↓ pick one for Tab or Enter.
    pub(super) fn commands(&self) -> Vec<(&'static str, &'static str)> {
        let t = self.input.text();
        if !t.starts_with('/') || t.contains([' ', '\n']) {
            return Vec::new();
        }
        COMMANDS.iter().copied().filter(|(c, _)| c.starts_with(t)).collect()
    }
}
