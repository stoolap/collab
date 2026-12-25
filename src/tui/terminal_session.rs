//! The terminal adapter for a started session.

use super::*;

pub(crate) struct TerminalApp {
    pub(crate) app: App,
    pub(crate) layout: layout::State,
}

impl TerminalApp {
    pub(crate) fn new(app: App) -> Self {
        Self { app, layout: Default::default() }
    }

    #[cfg(test)]
    pub(crate) fn offline(names: &[&str]) -> Self {
        Self::new(App::offline(names))
    }
}

impl std::ops::Deref for TerminalApp {
    type Target = App;

    fn deref(&self) -> &App {
        &self.app
    }
}

impl std::ops::DerefMut for TerminalApp {
    fn deref_mut(&mut self) -> &mut App {
        &mut self.app
    }
}

pub(super) const DRIVER: session::TerminalDriver = session::TerminalDriver {
    setup: setup_terminal::run,
    first_commit: nocommit_terminal::ask,
    git_identity: nocommit_terminal::ask_identity,
    trust: trust_terminal::ask,
    input: |tx| {
        // Ask before the key reader starts, or it will take the answer.
        let light = light_ground();
        read_keys(tx)?;
        Ok(light)
    },
    title: set_title,
    run,
};

fn run(app: App, rx: Receiver<Ev>, server: &mut Option<server::Server>, forced: &mut bool) -> (App, io::Result<()>) {
    let mut app = TerminalApp::new(app);
    let mut term = ratatui::init();
    // a paste arrives whole, not as keys that would send each line; a
    // click reaches the buttons, as tern's do (Shift+drag still
    // selects), unless COLLAB_MOUSE=0 leaves the mouse to the terminal (poll 20)
    let mouse = mouse::capture();
    let _ = crossterm::execute!(io::stdout(), crossterm::event::EnableBracketedPaste);
    if mouse {
        let _ = crossterm::execute!(io::stdout(), crossterm::event::EnableMouseCapture);
    }
    let result = app.run(&mut term, &rx).and_then(|()| app.close_term(&mut term, &rx, server, forced));
    if mouse {
        let _ = crossterm::execute!(io::stdout(), crossterm::event::DisableMouseCapture);
    }
    let _ = crossterm::execute!(io::stdout(), crossterm::event::DisableBracketedPaste);
    ratatui::restore();
    if app.close_screen.confirmed && !app.restart {
        let mut out = io::stdout().lock();
        let _ = writeln!(
            out,
            "{}",
            if *forced {
                "Collab exited without waiting."
            } else if result.is_ok() && !app.close_screen.steps.iter().filter_map(|(_, o)| *o).any(close_screen::Outcome::failed) {
                "Collab closed."
            } else {
                "Collab could not close cleanly."
            }
        );
        for line in app.close_summary().usage {
            let _ = writeln!(out, "  {line}");
        }
        for &(step, outcome) in &app.close_screen.steps {
            if let Some(outcome) = outcome {
                let _ = writeln!(out, "  {}", outcome.line(step));
            }
        }
    }
    (app.app, result)
}

impl TerminalApp {
    pub(super) fn close_term(
        &mut self,
        term: &mut ratatui::DefaultTerminal,
        rx: &Receiver<Ev>,
        server: &mut Option<server::Server>,
        forced: &mut bool,
    ) -> io::Result<()> {
        let closing = self.begin_close(server.take().ok_or_else(|| io::Error::other("missing server"))?)?;
        let start = Instant::now();
        let mut animate = self.close_screen.confirmed && !self.restart;
        let mut result = None;
        let mut progress = closing.progress();
        let mut last = None;
        loop {
            if result.is_none() {
                result = closing.poll();
                closing.update(&mut progress);
                if result.is_some() {
                    progress.finish();
                    self.close_screen.steps.clone_from(&progress.steps);
                }
            }
            let elapsed = start.elapsed();
            let frame = animate.then(|| progress.frame(elapsed, result.is_some()));
            let completed = result.as_ref().filter(|_| frame.as_ref().is_some_and(|frame| frame.lit == 0));
            if !animate && result.is_some() {
                return result.unwrap_or(Ok(()));
            }
            let line = closing.line();
            let shown = (frame.as_ref().map(|f| (f.lit, f.visible)), line, result.is_some());
            if last != Some(shown) {
                let draw = term.draw(|f| {
                    if let Some(frame) = &frame {
                        let lines = match completed {
                            Some(result) => {
                                let problem = close_screen::Problem::of(&progress.steps, result, &self.paths.data);
                                close_terminal::closed_lines(problem, self.close_summary().usage)
                            }
                            None => close_terminal::closing_lines(progress.step_line(frame.visible, closing.stopping), result.is_none()),
                        };
                        close_terminal::draw(f, lines, frame.lit);
                    } else {
                        f.render_widget(Paragraph::new(line).wrap(Wrap { trim: true }), f.area());
                    }
                });
                if let Err(e) = draw {
                    return result.unwrap_or_else(|| closing.wait()).and(Err(e));
                }
                last = Some(shown);
            }
            if frame.as_ref().is_some_and(|f| f.lit == 0)
                && let Some(result) = result
            {
                return result;
            }
            let wait = frame.and_then(|f| f.next).map_or(Duration::from_millis(100), |at| at.saturating_sub(start.elapsed()));
            match rx.recv_timeout(wait) {
                Ok(Ev::Key(k)) if close_screen::force_key(k) => {
                    if closing.abort(k) {
                        *forced = true;
                        return Ok(());
                    }
                    // The workers are done. Do not wait out the animation.
                    animate = false;
                }
                Ok(Ev::Redraw | Ev::TerminalResize) => last = None,
                Err(mpsc::RecvTimeoutError::Disconnected) => return result.unwrap_or_else(|| closing.wait()),
                _ => {}
            }
        }
    }
    pub(crate) fn run<W: io::Write>(&mut self, term: &mut ratatui::Terminal<ratatui::backend::CrosstermBackend<W>>, rx: &Receiver<Ev>) -> io::Result<()> {
        // in tern, what collab waits on shows in its tab, inbox and Agents widget
        let tern = crate::platform::run::get().tern;
        let (mut reported, mut status, mut scratch) = (String::new(), String::new(), StatusMsg::default());
        // the last events changed nothing drawn: the next frame waits for
        // the tick, not the same frame drawn again
        let (mut drawn_at, mut skip) = (std::time::Instant::now(), false);
        self.prepare_report();
        while !self.quit {
            if !matches!(self.panel, Some((Panel::Branch, _))) {
                self.stop_branch_preview(false);
                self.stop_branch_read();
            }
            self.poll_sign_in();
            self.poll_askpass();
            self.poll_endpoints();
            self.poll_project_check();
            self.tick_api_waits();
            skip &= !self.tick_spend_history();
            self.publish();
            let (idle, finished) = self.idle_tick(Instant::now(), tern);
            let idle = idle.map(|left| Instant::now() + left);
            if tern {
                if let Some(text) = finished {
                    self.done_status(&text, false, &mut status);
                    let mut out = io::stdout();
                    let _ = out.write_all(status.as_bytes());
                    let _ = out.flush();
                    reported.clear();
                }
                self.program_status(&mut status, &mut scratch);
                if let Some(record) = self.tern_status(&status, &reported) {
                    let mut out = io::stdout();
                    let _ = out.write_all(record.as_bytes());
                    let _ = out.flush();
                    drop(record);
                    std::mem::swap(&mut status, &mut reported);
                }
            }
            if self.checked.is_none_or(|t| t.elapsed() > Duration::from_secs(15)) {
                self.announce_update();
                self.refresh_git();
                self.retitle();
                self.check_rules();
                // kept as it goes too, so a crash loses no more than this
                let _ = self.keep();
                self.checked = Some(std::time::Instant::now());
            }
            // My messages closed, however: it opens on its list again
            if !self.keeps_inbox_open() && self.reading.take().is_some() {
                self.left_post();
            }
            // a note half written goes with the Diff or Plan panel, the
            // draft back, as in tern
            if !matches!(self.panel, Some((Panel::Diff | Panel::Plan, _))) {
                self.drop_note();
            }
            // an armed recap wakes the loop when the group has been settled
            // long enough; one due now is written before this frame
            let now = Instant::now();
            let recap = self.recap_tick(now);
            let (expired, suggestion) = self.suggestion_tick(now);
            let (_, job_expiry) = self.expire_completed_jobs(now, false);
            skip &= !expired;
            if !skip {
                term.draw(|f| self.draw(f))?;
                drawn_at = std::time::Instant::now();
                #[cfg(test)]
                {
                    self.surface.frames += 1;
                }
            }
            // a working member's spinner and turn time move on their own,
            // and a check's bar
            // the welcome's logo blooms in frames of 34ms
            let bloom = self.blooming().is_some();
            let ticks = self.sign_in.is_some()
                || self.askpass_shown()
                || self.checking_endpoint()
                || self.spend_history_loading()
                || self.agents.iter().any(|a| a.since.is_some())
                || !self.hub.checks().is_empty()
                || bloom;
            let tick = drawn_at + Duration::from_millis(if bloom { 34 } else { 100 });
            // Recheck the local day even if Spend stays open with no active turns.
            let spend_redraw = matches!(self.panel, Some((Panel::Spend, _))).then(|| drawn_at + Duration::from_secs(30));
            let shell_redraw = (!self.close_screen.confirming && self.layout.shell.running()).then(|| drawn_at + Duration::from_secs(1));
            let wake = ticks
                .then_some(tick)
                .into_iter()
                .chain(spend_redraw)
                .chain(shell_redraw)
                .chain(recap.map(|left| now + left))
                .chain(idle)
                .chain(suggestion)
                .chain(job_expiry)
                .min();
            let ev = if let Some(at) = wake {
                match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                    Ok(ev) => ev,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if ticks {
                            // a waiting restart gives up on time, with no event
                            self.restart_if_idle();
                        }
                        skip = false;
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            } else {
                let Ok(ev) = rx.recv() else { break };
                ev
            };
            let drawn = self.terminal_batch(ev, rx);
            self.write_selection(term.backend_mut());
            self.restart_if_idle();
            self.prepare_report();
            // with no tick, nothing would draw what waits
            skip = ticks && !drawn && std::time::Instant::now() < tick;
        }
        if tern {
            let _ = io::stdout().write_all(b"\x1b]7501;state=idle:app=collab\x1b\\");
        }
        self.events.key_error.take().map_or(Ok(()), Err)
    }

    pub(crate) fn write_selection(&mut self, out: &mut impl io::Write) {
        if matches!(self.layout.selection_clipboard.write(out), Ok(true)) {
            self.terminal_hint = Some(selection::SENT);
        }
    }

    pub(crate) fn terminal_batch(&mut self, mut ev: Ev, rx: &Receiver<Ev>) -> bool {
        let mut drawn = false;
        loop {
            // Mouse cells refer to the previous frame. A scroll under a
            // held pointer needs its own frame before the next drag or up.
            let redraw_first = matches!(ev, Ev::TerminalResize)
                || matches!(ev, Ev::Scroll(_) | Ev::Mouse(Pointer { phase: PointerPhase::Scroll(_), .. }))
                    && (self.layout.stream_selection.get_mut().pressed()
                        || self.layout.input_selection.get_mut().pressed()
                        || self.layout.overlay_selection.get_mut().pressed());
            drawn |= self.handle_drawn(ev);
            if redraw_first || self.quit {
                return drawn;
            }
            let Ok(next) = rx.try_recv() else { return drawn };
            ev = next;
        }
    }
}
/// Sets the terminal's title; not from tests, which run in someone's
/// terminal.
fn set_title(t: &str) {
    if !cfg!(test) {
        let _ = crossterm::execute!(io::stdout(), crossterm::terminal::SetTitle(t));
    }
}
