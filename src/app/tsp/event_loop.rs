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

//! The loop that draws the group on tern and the web page, waits for their
//! input and the members' events, and closes the screens.

use super::*;

const STOP_RETURN_GRACE: Duration = Duration::from_millis(400);

impl App {
    pub(crate) fn run_tsp(
        &mut self,
        tern: Session<Msg>,
        rx: Receiver<Ev>,
        server: &mut Option<crate::runtime::server::Server>,
        forced: &mut bool,
        resume: Option<&crate::app::ResumeToken>,
    ) -> io::Result<()> {
        self.run_tsp_screens(Some(tern), None, rx, server, forced, resume)
    }

    pub(in crate::app) fn run_tsp_screens(
        &mut self,
        tern: Option<Session<Msg>>,
        web: Option<WebScreenInbox>,
        rx: Receiver<Ev>,
        server: &mut Option<crate::runtime::server::Server>,
        forced: &mut bool,
        resume: Option<&crate::app::ResumeToken>,
    ) -> io::Result<()> {
        self.tern = true;
        let mut tern = if let Some(mut s) = tern {
            self.surface.no_tray = !s.caps().has_feature("tray");
            self.surface.hour12 = s.caps().hour12;
            self.surface.pace = s.caps().has_feature("pace");
            let opts = SurfaceOptions::inline().title(self.opts.name.clone().unwrap_or_else(|| "collab".into())).role("omp.session");
            let sf = s.open(opts).map_err(io::Error::other)?;
            Some((s, sf))
        } else {
            None
        };
        // the hub's and the members' events wake the wait for keys
        let waker = tern.as_ref().and_then(|(s, _)| s.waker());
        let (wake_main, main_wake) = mpsc::sync_channel(1);
        let headless_wake = if web.is_some() || tern.is_none() { Some(wake_main) } else { None };
        // and a quiet group's screen is drawn again each 30 s, for what
        // counts time on it (an idle member's cache)
        let wait = Some(if waker.is_some() || tern.is_none() { Duration::from_secs(30) } else { Duration::from_millis(200) });
        let notify: web_screen::Wake = std::sync::Arc::new(move || {
            if let Some(w) = &waker {
                w.wake();
            }
            if let Some(w) = &headless_wake {
                let _ = w.try_send(());
            }
        });
        let tern_hour12 = tern.as_ref().map(|_| self.surface.hour12);
        let mut web = web.map(|inbox| web_screen::Browser::new(inbox, notify.clone(), &self.paths.root, tern_hour12));
        let (tx, events) = mpsc::channel();
        self.event_workers.forward_and_wake(rx, tx, |ev| ev, move || notify())?;
        // the status strip is part of the screen: no band of its own, the
        // body's text size rather than the kit's 11.5 px
        let resume = if let Some((s, sf)) = &mut tern {
            s.stylesheet(*sf, "collab", Some(SHEET)).map_err(io::Error::other)?;
            if self.commands.web.as_ref().is_some_and(|link| !link.recording) {
                s.stylesheet(*sf, "browser-invite", Some(super::overlays::INVITE_SHEET)).map_err(io::Error::other)?;
            }
            let resume = resume
                .filter(|_| s.caps().term == "tern")
                // A failed roster write can leave a different group on disk.
                .filter(|_| {
                    let active = self.agents.iter().filter(|a| !a.removed).map(|a| a.name.as_str());
                    self.paths.last_members().is_some_and(|saved| saved.split(',').eq(active))
                })
                .filter(|token| match token.report(&self.paths.root) {
                    Ok(report) => s.write_raw(report.as_bytes()).is_ok(),
                    Err(reason) => {
                        crate::log!("collab: Tern resume not registered: {reason}");
                        false
                    }
                });
            self.retitle();
            self.surface.logo = logo_blob(s);
            self.surface.spin = s.blob(SPIN.as_bytes().to_vec(), Some("image/svg+xml")).ok();
            resume
        } else {
            self.surface.title = self.opts.name.clone().unwrap_or_else(|| "collab".into());
            None
        };
        let (mut reported, mut status, mut scratch) = (String::new(), String::new(), crate::app::startup::StatusMsg::default());
        // a message for the person to scroll to, once the frame holds it
        let mut reveal = None;
        // a field to have the keys once tern has it: after the render. The
        // editor's first one too, as Tern refuses a focus on a node it has
        // not drawn.
        let mut caret: Option<&str> = Some(self.editor_focus());
        // a window's field that has the keys, focused once it shows
        let mut field = None;
        // how many entries were looked at for a done's png
        let mut scanned = 0;
        let mut gone = false;
        let mut visible = tern.is_some();
        // when the person last pressed or typed in Tern: with Tern showing
        // the surface and its input the newest, the tab's notice keeps quiet
        let mut tern_pressed_at: Option<Instant> = None;
        let mut stop_return_until = None;
        let mut group_visible = visible;
        // Last preview submitted to the SDK, and the frame that carries it.
        let mut preview: Option<(u64, u64)> = None;
        let mut last_ack = 0;
        // a line in collab's log when Tern stops acking the frames
        let (mut watch, surface) = (super::frames::Watch::default(), tern.as_ref().map(|(s, sf)| s.surface_id(*sf).to_owned()).unwrap_or_default());
        // the last wake brought nothing the screen shows: wait on to the
        // same deadline, not draw the same frame again
        let (mut drawn_at, mut deadline, mut skip) = (Instant::now(), None, false);
        self.prepare_report();
        self.publish_status();
        while !self.quit {
            if let Some(link) = &mut self.commands.web {
                if link.interrupted() {
                    self.quit = true;
                    break;
                }
                match link.update(&self.paths.data, &self.paths.root, self.tx.as_ref()) {
                    Ok(false) => {}
                    Ok(true) => {
                        skip = false;
                        self.tell_code_given();
                    }
                    Err(error) if tern.is_none() && !link.listening() => return Err(error),
                    Err(error) => {
                        link.failed(&error);
                        skip = false;
                        self.tell_code_given();
                    }
                }
            }
            if let Some(web) = &mut web {
                if web.update(self) {
                    skip = false;
                    // A field opened by the browser must not take Tern's keys.
                    field = self.window_field();
                }
                if self.quit {
                    break;
                }
                let shown = visible || web.visible();
                let first_hidden = (group_visible && !shown).then_some(self.next_entry_serial);
                web.hidden_interval(shown, first_hidden);
                if !visible {
                    if shown {
                        self.surface.hidden_from = None;
                    } else if let Some(first) = first_hidden {
                        self.surface.hidden_from.get_or_insert(first);
                    }
                }
                group_visible = shown;
            }
            skip &= !self.seen_at(web_screen::seen(web.as_ref(), tern.is_some() && visible, tern_pressed_at));
            let was_signing_in = self.secret_window();
            self.poll_sign_in();
            self.poll_askpass();
            self.poll_endpoints();
            self.poll_project_check();
            self.tick_api_waits();
            if was_signing_in && !self.secret_window() {
                caret = Some(self.editor_focus());
            }
            let window_field = self.window_field();
            if window_field != field {
                field = window_field;
                caret = window_field.or(caret);
            }
            skip &= !self.tick_spend_history();
            self.publish();
            // the Diff sheet closed, however: its change is not kept;
            // the Branch picker's preview keeps its picked row's
            if !matches!(self.panel, Some((Panel::Diff | Panel::Branch, _))) {
                self.diff = None;
            }
            // a note half written goes with the Diff or Plan panel, the draft back
            if !matches!(self.panel, Some((Panel::Diff | Panel::Plan, _))) {
                self.drop_note();
            }
            if !matches!(self.panel, Some((Panel::Branch, _))) {
                self.log = None;
                self.stop_branch_preview(false);
                self.stop_branch_read();
            }
            // the pane's width in columns, kept up by tern's resize events
            if let Some((s, _)) = &tern {
                self.surface.cols = s.caps().cols;
            }
            // My messages opens on its list again
            if !self.keeps_inbox_open() && self.reading.take().is_some() {
                self.left_post();
            }
            self.clear_inbox_search_on_close();
            self.cancel_closed_task_search();
            // an armed recap wakes the loop when the group has been settled
            // long enough; one due now is written before this frame
            let now = Instant::now();
            let recap = self.recap_tick(now);
            let (expired, suggestion) = self.suggestion_tick(now);
            let replies_expired = self.surface.replies.tick(now);
            let (jobs_expired, job_expiry) = self.expire_completed_jobs(now, web.as_ref().is_some_and(web_screen::Browser::background_open));
            skip &= !expired && !replies_expired && !jobs_expired;
            // A recap can trim the stream and move the question's entry.
            let web_status = web.as_ref().is_some_and(web_screen::Browser::connected);
            let (idle, finished) = self.idle_tick(now, tern.is_some() || web_status);
            if tern.is_some() || web_status {
                self.program_status(&mut status, &mut scratch);
            }
            if let Some(web) = web.as_mut().filter(|_| web_status) {
                web.status(self, &status, web.quiet(tern.is_some() && visible, tern_pressed_at));
            }
            if let Some(text) = finished {
                let mut record = String::new();
                if let Some((s, _)) = &mut tern {
                    self.done_status(&text, false, &mut record);
                    let _ = s.write_raw(record.as_bytes());
                    // what waits shows again after it
                    reported.clear();
                }
                if let Some(web) = web.as_ref().filter(|_| web_status) {
                    self.done_status(&scratch.with_idle(text), true, &mut record);
                    web.once(&record, web.quiet(tern.is_some() && visible, tern_pressed_at));
                }
            }
            let hidden_question = if visible { None } else { self.hidden_question(scratch.question_entry()) };
            let hidden_serial = hidden_question.map(|i| self.entries[i].serial);
            let hidden_changed = !visible && hidden_serial != preview.map(|(serial, _)| serial);
            if let Some((s, sf)) = &mut tern
                && ((visible && !skip) || hidden_changed)
            {
                if visible {
                    drawn_at = now;
                    preview = None;
                    caret = self.open_returned(None).or(caret);
                    caret = self.check_caret(caret);
                }
                // a done's png goes to tern once, as the blob its card shows;
                // looked for only when entries came
                // the oldest half dropped (push): the last SHOWN again
                if self.entries.len() < scanned {
                    scanned = 0;
                }
                let new = self.entries.len() - scanned;
                scanned = self.entries.len();
                for e in self.entries.iter().rev().take(new.min(SHOWN)) {
                    if let Some(path) = shot_of(e)
                        && !self.surface.shots.contains_key(path)
                    {
                        let blob = std::fs::read(path).ok().and_then(|d| {
                            let (w, h) = png_size(&d)?;
                            let (w, h) = shot_preview_size(w, h);
                            Some((s.blob(d, Some("image/png")).ok()?, w, h))
                        });
                        self.surface.shots.insert(path.to_owned(), blob);
                    }
                }
                let before = self.surface.wire.seen(&surface);
                watch.rendering(before);
                let view = if visible { self.local_tern_view(before, now) } else { self.hidden_view(hidden_question, before, now) };
                super::frames::drawn(s.render(*sf, view))?;
                let after = self.surface.wire.seen(&surface);
                if visible {
                    // A render with no credits may still be in the SDK's queue.
                    let waiting = before.and_then(|b| {
                        (b.written.saturating_sub(b.acked) >= u64::from(s.caps().credits) && after.is_some_and(|a| a.written == b.written))
                            .then_some(b.written + 1)
                    });
                    self.surface.replies.submitted(Instant::now(), waiting);
                    if let Some(frame) = after {
                        self.surface.replies.written(frame.written, frame.written_at);
                    }
                }
                watch.rendered(after);
                #[cfg(test)]
                {
                    self.surface.frames += 1;
                }
                if hidden_changed {
                    // Even if all credits are in use, the SDK puts this
                    // view in the next frame unless another view replaces it.
                    preview = hidden_serial.map(|serial| (serial, before.map_or(1, |s| s.written + 1)));
                    scanned = 0;
                }
                let confirming = self.close_screen.confirming;
                if visible && (confirming || self.commands.web.as_ref().is_none_or(|link| link.window.is_none())) {
                    if !confirming {
                        let inbox = self.inbox_search_reveal();
                        if inbox.is_some() {
                            caret = Some(REPLY);
                        }
                        let conversation = self.conversation_reveal();
                        if let Some(target) = inbox.or(conversation).or_else(|| reveal.take().and_then(|serial| self.reveal_target(serial))) {
                            super::frames::drawn(s.reveal(*sf, &target, RevealAt::Start))?;
                        }
                    }
                    if let Some(id) = caret.take() {
                        self.surface.check_keys = id == CHECK_FIELD;
                        super::frames::drawn(s.focus(*sf, Some(&self.focus_node(id))))?;
                    }
                }
            } else if !visible {
                // The transcript can roll over while hidden. Rescan the visible window once it returns.
                scanned = 0;
            }
            // A question's hidden frame goes out before its notice can
            // bring the pane to the middle.
            if let Some((s, _)) = &mut tern
                && let Some(record) = self.tern_status(&status, &reported)
            {
                super::frames::notice(&status);
                let _ = s.write_raw(record.as_bytes());
                drop(record);
                std::mem::swap(&mut status, &mut reported);
            }
            if let Some(web) = &mut web
                && web.draw(self, !skip, now)
                && !visible
            {
                drawn_at = now;
            }
            let web_ticks = web.as_ref().is_some_and(web_screen::Browser::wants_ticks);
            if !skip || web_ticks {
                let mut timeout = if self.sign_in.is_some() || self.askpass_shown() || self.checking_endpoint() || self.spend_history_loading() {
                    Some(Duration::from_millis(100))
                } else {
                    wait
                };
                if (visible || web_ticks)
                    && let Some(redraw) = crate::app::wait_redraw(&self.agents, Instant::now(), drawn_at)
                {
                    timeout = Some(timeout.map_or(redraw, |t| t.min(redraw)));
                }
                deadline = timeout.map(|t| Instant::now() + t);
            }
            let reply = self.surface.replies.next().into_iter().chain(web.as_ref().and_then(web_screen::Browser::next)).min();
            let wake = deadline
                .into_iter()
                .chain(recap.into_iter().chain(idle).map(|left| now + left))
                .chain(suggestion)
                .chain(reply)
                .chain(self.surface.inbox_search.pending(now))
                .chain(job_expiry)
                .min();
            // and when the frames would stall, to say so: that wake draws nothing
            let stall = watch.due(self.surface.wire.seen(&surface), visible);
            let web_poll = self.commands.web.as_ref().filter(|link| link.should_poll()).map(|_| Instant::now() + Duration::from_millis(100));
            let timeout = wake.into_iter().chain(stall).chain(web_poll).min().map(|d| d.saturating_duration_since(Instant::now()));
            let input = if let Some((s, _)) = &mut tern {
                s.next(timeout)
            } else {
                let _ = main_wake.recv_timeout(timeout.unwrap_or(Duration::from_secs(30)));
                Ok(None)
            };
            // only a wake before the deadline, with events that change nothing drawn, skips the frame
            let mut drawn = !matches!(input, Ok(None)) || self.sign_in.is_some() || self.checking_endpoint() || wake.is_some_and(|d| Instant::now() >= d);
            // an ack the wait took ends a stall before this input counts
            let seen = self.surface.wire.seen(&surface);
            if let Some(frame) = seen {
                self.surface.replies.written(frame.written, frame.written_at);
            }
            if let Some(seen) = seen
                && seen.acked > last_ack
                && let Some(at) = seen.acked_at
            {
                last_ack = seen.acked;
                self.ack_decisions(seen.acked, at);
            }
            watch.check(seen, Instant::now(), visible);
            // a button of the person's, counted; typing and sending are not
            if let Ok(Some(Input::Msg(m, _))) = &input
                && let Some(name) = button(m)
            {
                self.used(&name);
            }
            let kind = match &input {
                Ok(Some(Input::Key(_))) => Some("key"),
                Ok(Some(Input::Msg(..))) => Some("msg"),
                Ok(Some(Input::Event(Event::Visible(_)))) => Some("event:visible"),
                Ok(Some(Input::Event(Event::Resize(_)))) => Some("event:resize"),
                Ok(Some(Input::Event(_))) => Some("event"),
                _ => None,
            };
            if let Some(kind) = kind {
                watch.input(kind, Instant::now(), visible);
            }
            // Tern said hidden and not shown again, yet the person pressed
            let was_visible = visible;
            // A stale Stop can be the very input that makes Tern visible again.
            // Consume the guard on the first click. Do not delay a second click or a key.
            let ignore_stop = matches!(&input, Ok(Some(Input::Msg(Msg::StopAll, Event::Action(a)))) if a.act == "click")
                && (stop_return_until.take().is_some_and(|until| Instant::now() < until) || !was_visible);
            if let Ok(Some(input)) = &input
                && (super::frames::shown_by(input)
                    || matches!(input, Input::Msg(Msg::Edit(..), Event::Edit(edit)) if edit.id == REPLY && (edit.from != edit.to || !edit.text.is_empty())))
            {
                tern_pressed_at = Some(Instant::now());
                if !visible {
                    if let Some((serial, _)) = preview.filter(|&(_, seq)| seen.is_some_and(|frames| frames.acked >= seq)) {
                        caret = self.open_returned(Some(serial)).or(caret);
                    } else {
                        // The person may still see the old frame. Do not
                        // turn its key or click into a conversation action.
                        self.surface.hidden_from = None;
                    }
                    self.surface.hidden = false;
                }
                super::frames::show(&mut visible, true, "input");
            }
            let disconnected = matches!(input, Err(tern_sdk::Error::InputClosed))
                || matches!(input, Ok(Some(Input::Event(Event::Gone(_))))) && tern.as_ref().is_some_and(|(s, sf)| !s.is_open(*sf));
            if disconnected {
                gone = true;
                if web.is_none() || self.commands.web.as_ref().is_some_and(|link| !link.listening()) {
                    break;
                }
                tern = None;
                visible = false;
                self.surface.screen = ScreenState::default();
                continue;
            }
            match input {
                Ok(Some(_)) if ignore_stop => {
                    if self.stop_button_visible() {
                        self.surface.show_notice("Stop was not pressed: this window had just come back.", "Click Stop again to stop everyone.".into());
                    }
                }
                Ok(Some(input)) => {
                    self.surface.input_acked = seen.map(|seen| seen.acked);
                    let fx = self.tsp_input(input, &surface, &mut visible);
                    // OSC 52, which tern puts on the clipboard as it lets programs
                    if let (Some(osc), Some((s, _))) = (&fx.copy, &mut tern) {
                        s.write_raw(osc.as_bytes()).map_err(io::Error::other)?;
                    }
                    if let (Some((target, by)), Some((s, sf))) = (fx.scroll, &mut tern) {
                        super::frames::drawn(s.scroll(*sf, &target, by))?;
                    }
                    reveal = fx.reveal.or(reveal);
                    caret = fx.caret.or(caret);
                }
                Ok(None) => {}
                Err(e) => return Err(io::Error::other(e)),
            }
            if visible && !was_visible {
                let resumed = Instant::now();
                watch.resumed(resumed);
                stop_return_until = (!ignore_stop).then_some(resumed + STOP_RETURN_GRACE);
            }
            drawn |= self.seen_at(web_screen::seen(web.as_ref(), tern.is_some() && visible, tern_pressed_at));
            while let Ok(ev) = events.try_recv() {
                drawn |= self.handle_drawn(ev);
            }
            self.restart_if_idle();
            self.prepare_report();
            self.publish_status();
            if self.checked.is_none_or(|t| t.elapsed() > Duration::from_secs(15)) {
                self.announce_update();
                self.refresh_git();
                if tern.is_some() {
                    self.retitle();
                }
                self.check_rules();
                // kept as it goes too, so a crash loses no more than this
                let _ = self.keep();
                self.checked = Some(Instant::now());
                drawn = true;
            }
            skip = !drawn;
        }
        if gone && web.is_none() {
            self.restart = false;
        }
        if let Some(link) = &self.commands.web {
            link.group_closing(self.restart);
        }
        let closing = self.begin_close(server.take().ok_or_else(|| io::Error::other("missing server"))?)?;
        if let Some(web) = &mut web {
            web.closing(self, closing.stopping);
        }
        let closed = if let Some((mut s, sf)) = tern.filter(|_| !gone) {
            self.finish_tern(&mut s, sf, closing, forced, resume).and(s.close().map_err(io::Error::other))
        } else {
            self.wait_closed(closing)
        };
        if let Some(web) = web {
            web.close(self, &closed);
        }
        closed
    }

    fn finish_tern(
        &mut self,
        s: &mut Session<Msg>,
        sf: tern_sdk::Surface,
        closing: super::super::Closing,
        forced: &mut bool,
        resume: Option<&crate::app::ResumeToken>,
    ) -> io::Result<()> {
        let closed = self.close_tern(s, sf, closing, forced, resume);
        let _ = s.write_raw(b"\x1b]7501;state=idle:app=collab\x1b\\");
        // tern acks the last frames late over ssh, after close's 50 ms
        // drain, and the shell prints them: read them here
        if !*forced && s.is_open(sf) {
            let _ = s.pump(Duration::from_millis(300));
        }
        if !s.is_open(sf) {
            self.restart = false;
        }
        closed
    }
}
