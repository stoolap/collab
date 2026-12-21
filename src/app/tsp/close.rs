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

//! The close confirmation and result on Tern's Collab surface.

use super::*;
use crate::app::{
    close_screen::{Dissolve, FORCE_HINT, LogSize, Progress},
    startup::Closing,
};
use tern_sdk::{Surface, wire::Event};

/// The confirmation's keys, drawn on its buttons.
const BACK: KeyEvent = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
const CLOSE: KeyEvent = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL);

fn logo_frame(mask: u32) -> Vec<u8> {
    let mut svg = Vec::with_capacity(LOGO_SVG.len());
    let mut dot = 0;
    for line in LOGO_SVG.lines() {
        if line.trim_start().starts_with("<circle ") {
            let visible = mask & (1 << dot) != 0;
            dot += 1;
            if !visible {
                continue;
            }
        }
        svg.extend_from_slice(line.as_bytes());
        svg.push(b'\n');
    }
    svg
}

fn body(logo: Option<&String>, title: &str) -> ui::Col<Msg> {
    brand(ui::col().key("close").role("collab.close"), logo).child(ui::text(title.to_owned()).key("title").role("collab.setup.title"))
}

impl App {
    pub(super) fn close_prompt(&self) -> View<Msg> {
        let summary = self.close_summary();
        let prompt = ui::col()
            .key("prompt")
            .role("collab.brand.body")
            .gap(ui::Gap::Sm)
            .prop("align", "center")
            .child(ui::text(summary.working_line()).key("working"))
            .children(summary.usage.into_iter().enumerate().map(|(i, line)| ui::text(line).key(format!("usage{i}"))))
            .child(
                buttons_row("actions")
                    .role("collab.setup.actions")
                    .child(keyed("Back", BACK).key("back").on_click(Msg::ExitDecision(false)))
                    // closing stops every member's turn, which no key takes back
                    .child(keyed("Close", CLOSE).key("confirm").variant(ui::ButtonVariant::Danger).on_click(Msg::ExitDecision(true))),
            );
        let card = body(self.surface.logo.as_ref(), "Close Collab?").child(prompt);
        View::new().main(ui::col().child(card))
    }

    pub(super) fn close_log_view(
        &self,
        logo: Option<&String>,
        title: &str,
        progress: &Progress,
        visible: Option<usize>,
        done: bool,
        size: &LogSize,
    ) -> View<Msg> {
        let mut log = ui::col().key("lines").role("collab.close.lines").gap(ui::Gap::Sm);
        if let Some(visible) = visible {
            log = log.children(progress.lines(visible).enumerate().map(|(i, (line, pending))| {
                let row = ui::text(line).key(format!("step{i}"));
                if pending { row.role("collab.close.pending") } else { row }
            }));
        }
        if done {
            log = log.children(self.close_summary().usage.into_iter().enumerate().map(|(i, line)| ui::text(line).key(format!("usage{i}"))));
        } else {
            log = log.child(ui::text(FORCE_HINT).key("force").role("collab.close.hint"));
        }
        let card = body(logo, title)
            .child(ui::col().key("log").role("collab.close.log").child(ui::text(size.text.as_str()).key("sizing").role("collab.close.sizing")).child(log));
        View::new().main(ui::col().child(card))
    }

    pub(super) fn browser_close_view(&self, logo: Option<&String>, title: &str) -> View<Msg> {
        View::new().main(ui::col().child(body(logo, title)))
    }

    pub(super) fn close_tern(
        &mut self,
        s: &mut Session<Msg>,
        sf: Surface,
        closing: Closing,
        forced: &mut bool,
        resume: Option<&crate::app::ResumeToken>,
    ) -> io::Result<()> {
        let clear_resume = |s: &mut Session<Msg>| {
            if let Some(token) = resume
                && let Ok(report) = token.clear()
            {
                let _ = s.write_raw(report.as_bytes());
            }
        };
        let start = Instant::now();
        let mut animate = self.close_screen.confirmed;
        let mut result = None;
        let mut progress = closing.progress();
        let mut shown = None;
        let mut logo = None;
        loop {
            if result.is_none() {
                result = closing.poll();
                closing.update(&mut progress);
                if result.is_some() {
                    progress.finish();
                }
            }
            let frame = animate.then(|| progress.frame(start.elapsed(), result.is_some()));
            let mask = frame.as_ref().map_or(0, |f| f.lit);
            let completed = result.as_ref().filter(|_| mask == 0);
            let done = completed.is_some();
            let line = completed.map_or("Closing Collab…", |r| progress.result_title(r));
            let visible = if done { progress.len() } else { frame.as_ref().map_or(0, |f| f.visible) };
            if shown != Some((mask, line, visible)) {
                let render = (|| {
                    if shown.is_none_or(|(old, _, _)| old != mask) {
                        logo = match mask {
                            Dissolve::ALL => self.surface.logo.clone(),
                            0 if !animate => None,
                            _ => Some(s.blob(logo_frame(mask), Some("image/svg+xml"))?),
                        };
                    }
                    s.render(sf, self.close_log_view(logo.as_ref(), line, &progress, (animate || done).then_some(visible), done, &closing.log_size))
                })();
                if let Err(e) = render {
                    if super::frames::is_gone(&e) {
                        self.restart = false;
                        return result.unwrap_or_else(|| closing.wait());
                    }
                    return result.unwrap_or_else(|| closing.wait()).and(Err(io::Error::other(e)));
                }
                shown = Some((mask, line, visible));
            }
            if done {
                // /quit and /exit also set quit, but do not animate a
                // confirmation. Terminal loss returns through a different arm.
                if self.quit && !self.restart {
                    clear_resume(s);
                }
                return result.unwrap_or(Ok(()));
            }
            let wait = frame.and_then(|f| f.next).map_or(Duration::from_millis(if animate { 20 } else { 100 }), |at| at.saturating_sub(start.elapsed()));
            match s.next(Some(wait)) {
                Ok(Some(Input::Key(k))) => {
                    if let Some(k) = key_event(&k).filter(|&k| crate::app::close_screen::force_key(k)) {
                        if closing.abort(k) {
                            *forced = true;
                            if self.quit && !self.restart {
                                clear_resume(s);
                            }
                            return Ok(());
                        }
                        // The workers finished. Skip the remaining frames.
                        animate = false;
                    }
                }
                Ok(Some(Input::Event(Event::Gone(_)))) if !s.is_open(sf) => {
                    self.restart = false;
                    return result.unwrap_or_else(|| closing.wait());
                }
                Ok(Some(Input::Event(Event::Error(error)))) => log_terminal_error(&error),
                Err(tern_sdk::Error::InputClosed) => {
                    self.restart = false;
                    return result.unwrap_or_else(|| closing.wait());
                }
                Err(e) => return result.unwrap_or_else(|| closing.wait()).and(Err(io::Error::other(e))),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    mod peer {
        use super::*;
        use std::{cell::RefCell, collections::VecDeque, rc::Rc};
        use tern_sdk::term::Terminal;

        #[derive(Default)]
        pub(super) struct Peer {
            input: VecDeque<&'static [u8]>,
            pub(super) output: Vec<u8>,
            pub(super) send_gone: bool,
            pub(super) read_gone: bool,
        }

        pub(super) struct Tern(pub(super) Rc<RefCell<Peer>>);

        impl Terminal for Tern {
            fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
                const GONE: &[u8] = b"\x1b_tsp;e;{\"ev\":\"gone\",\"sf\":\"s1\",\"ids\":[\"s1\"]}\x1b\\";
                let mut peer = self.0.borrow_mut();
                if peer.output.is_empty() {
                    peer.input.push_back(b"\x1b_tsp;r;{\"r\":\"hello\",\"v\":1,\"term\":\"tern\",\"apc\":65536,\"credits\":32,\"cols\":100}\x1b\\");
                }
                if peer.send_gone && bytes.starts_with(b"\x1b_tsp;f;") && !peer.read_gone && !peer.input.contains(&GONE) {
                    peer.input.push_back(GONE);
                }
                peer.output.extend_from_slice(bytes);
                Ok(())
            }

            fn read(&mut self, buf: &mut [u8], wait: Option<Duration>) -> io::Result<Option<usize>> {
                let mut peer = self.0.borrow_mut();
                if let Some(next) = peer.input.pop_front() {
                    peer.read_gone |= next.windows(4).any(|w| w == b"gone");
                    buf[..next.len()].copy_from_slice(next);
                    return Ok(Some(next.len()));
                }
                // Do not send EOF to bail out of a missed gone event.
                if peer.send_gone {
                    return Err(io::Error::other("unexpected read from the scripted peer"));
                }
                thread::sleep(wait.unwrap_or_default());
                Ok(None)
            }
        }
    }

    #[test]
    fn ctrl_d_confirms_only_on_empty_input() {
        let mut app = crate::app::tests::app();
        app.tern = true;
        app.agents[0].status = Status::Working;
        app.input.set("draft".into());
        let ctrl_d = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL);
        app.key(ctrl_d);
        assert!(!app.close_screen.confirming && !app.quit);
        assert_eq!(app.input.text(), "draft");
        let view = |app: &App| app.view().regions().iter().flatten().map(|n| n.to_json().to_string()).collect::<String>();
        app.input.clear();
        app.key(ctrl_d);
        let prompt = view(&app);
        assert!(prompt.contains("Close Collab?") && prompt.contains("1 member is working."), "{prompt}");
        assert!(prompt.contains(r#""role":"collab.brand.body""#), "{prompt}");
        // the keys are in the buttons, not said again under them
        assert!(prompt.contains(r#""keys":["esc"]"#) && prompt.contains(r#""keys":["ctrl","D"]"#) && !prompt.contains("Esc: back"), "{prompt}");
        // and each does what its button does
        app.key(BACK);
        assert!(!app.close_screen.confirming && !app.quit);
        app.key(ctrl_d);
        app.on_msg(Msg::Send("stale composer event".into()));
        app.on_msg(Msg::ExitDecision(false));
        assert!(!app.close_screen.confirming && !app.quit);
        assert!(app.input.is_empty());
        assert!(app.agents[0].status == Status::Working);
        app.key(ctrl_d);
        assert!(app.close_screen.confirming && !app.quit);
        app.on_msg(Msg::ExitDecision(true));
        assert!(app.close_screen.confirmed && app.quit);
        let mut app = crate::app::tests::app();
        app.tern = true;
        app.key(ctrl_d);
        app.key(CLOSE);
        assert!(app.close_screen.confirmed && app.quit);
    }

    #[test]
    fn quit_command_closes_without_confirmation() {
        let mut app = crate::app::tests::app();
        app.tern = true;
        app.on_msg(Msg::Send("/quit".into()));
        assert!(app.quit && !app.close_screen.confirming);
    }

    #[test]
    fn close_logo_uses_the_shared_mask_at_each_deadline() {
        let circles: Vec<_> = LOGO_SVG.lines().filter(|l| l.trim_start().starts_with("<circle ")).collect();
        let (mask, _) = Dissolve::frame(Duration::from_millis(119));
        assert_eq!(mask, Dissolve::ALL ^ (1 << 17) ^ (1 << 3));
        let svg = String::from_utf8(logo_frame(mask)).unwrap();
        assert_eq!(svg.lines().filter(|l| l.trim_start().starts_with("<circle ")).count(), 27);
        for (i, circle) in circles.into_iter().enumerate() {
            assert_eq!(svg.contains(circle), mask & (1 << i) != 0, "circle {i}");
        }
    }

    #[test]
    #[ignore]
    fn close_screen_cost() {
        use crate::app::close_screen::{Outcome, Step};
        use crate::tui::close_terminal::draw;
        use std::sync::atomic::Ordering::Relaxed;

        let mut app = App::offline(&["alice", "bob"]);
        app.agents[0].init = Some(crate::runtime::member::Init { key_source: "none".into(), ..Default::default() });
        app.agents[0].login = crate::store::Paid::Plan;
        app.agents[1].harness = crate::harness::Kind::OpenAi;
        app.sign_stamp.2 = true;
        app.limits.extend([
            crate::runtime::member::Limit { name: "seven_day".into(), used: 0.9, resets: 0, status: String::new() },
            crate::runtime::member::Limit { name: "seven_day_overage_included".into(), used: 0.36, resets: 0, status: String::new() },
            crate::runtime::member::Limit { name: "openai_five_hour".into(), used: 0.4, resets: 0, status: String::new() },
        ]);
        let mut progress = Progress::default();
        progress.set(Step::Claude, Outcome::Members { stopped: 2, all_stopped: true });
        progress.set(Step::OpenAi, Outcome::Members { stopped: 1, all_stopped: true });
        progress.set(Step::Mcp, Outcome::Mcp { shell_signals: 17, stopped: true });
        progress.set(Step::Database, Outcome::Database(Duration::from_millis(999)));
        let size = LogSize::new(progress.steps.iter().filter_map(|&(step, outcome)| outcome.map(|outcome| (step, outcome))), app.close_summary().usage);
        let frames: u32 = std::env::var("FRAMES").ok().and_then(|s| s.parse().ok()).unwrap_or(3_000);
        let what = std::env::var("WHAT").unwrap_or_else(|_| "terminal".into());
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        if frames == 0 {
            return;
        }
        let mut frame = || {
            const TITLE: &str = "Collab closed.";
            if what == "tern" {
                std::hint::black_box(app.close_log_view(None, TITLE, &progress, Some(4), true, &size));
            } else {
                term.draw(|f| draw(f, progress.terminal_lines(4, TITLE, Some(app.close_summary().usage), false), 0, Some(size.cells))).unwrap();
            }
        };
        frame();
        let (c0, b0, t0) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed), Instant::now());
        for _ in 0..frames {
            frame();
        }
        let took = t0.elapsed();
        let allocs = (crate::ALLOCS.load(Relaxed) - c0) as f64 / f64::from(frames);
        let bytes = (crate::ALLOC_BYTES.load(Relaxed) - b0) as f64 / f64::from(frames);
        let us = took.as_secs_f64() * 1e6 / f64::from(frames);
        println!("{what}: {us:.3} us/frame, {allocs:.2} allocs, {bytes:.1} B");
    }

    #[cfg(unix)]
    #[test]
    fn gone_closes_a_working_group_and_releases_the_database() {
        use peer::{Peer, Tern};
        use std::{
            cell::RefCell,
            process::{Command, Stdio},
            rc::Rc,
        };

        const TEST: &str = "app::tsp::close::tests::gone_closes_a_working_group_and_releases_the_database";
        const PROBE: &str = "COLLAB_TEST_TERN_GONE_DSN";
        if let Ok(dsn) = std::env::var(PROBE) {
            let db = stoolap::Database::open(&dsn).unwrap();
            assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM messages WHERE body = 'saved before gone'", ()).unwrap(), 1);
            db.close().unwrap();
            return;
        }

        let mut scripted = Peer::default();
        scripted.send_gone = true;
        let peer = Rc::new(RefCell::new(scripted));
        let session = Session::with_terminal(Tern(peer.clone()), Options::new().app("collab").record(None)).unwrap().unwrap();
        let mut app = crate::app::tests::app();
        let (hub, server) = crate::runtime::server::start(&app.paths).unwrap();
        app.hub = hub.clone();
        hub.post("alice", "finding", "saved before gone").unwrap();
        let pids = app.paths.root.join("pids");
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 60 & echo $! > \"$1\"; wait", "sh"]).arg(&pids);
        let mut shell = crate::platform::proc::spawn_group(&mut cmd).unwrap();
        app.shells.push(shell.id());
        let mut member = Command::new("sleep").arg("60").stdin(Stdio::piped()).spawn().unwrap();
        let member_pid = member.id();
        let stdin = member.stdin.take().unwrap();
        app.agents[0].run_on(Box::new(crate::harness::claude::Claude::new(member, stdin, "alice").unwrap()));
        let until = Instant::now() + Duration::from_secs(5);
        let child = loop {
            if let Ok(pid) = std::fs::read_to_string(&pids)
                && !pid.trim().is_empty()
            {
                break pid;
            }
            assert!(Instant::now() < until);
            thread::sleep(Duration::from_millis(5));
        };
        app.checked = Some(Instant::now());
        let (_tx, rx) = mpsc::channel();
        let mut server = Some(server);
        let mut forced = false;
        let token = crate::app::ResumeToken::new("dummy-token-replace-me".into()).unwrap();
        app.sync_roster();
        let result = app.run_tsp(session, rx, &mut server, &mut forced, Some(&token));
        if result.is_err() {
            let _ = crate::platform::proc::kill_group(shell.id());
        }
        result.unwrap();
        assert!(server.is_none() && hub.is_stopping() && !forced);
        assert!(peer.borrow().read_gone);
        let transcript = String::from_utf8_lossy(&peer.borrow().output).into_owned();
        assert_eq!(transcript.matches("\x1b]7577;").count(), 1);
        assert!(!transcript.contains(":clear=1:"));
        assert!(!transcript.contains("Closing Collab"));
        let until = Instant::now() + Duration::from_secs(5);
        while shell.try_wait().unwrap().is_none() {
            assert!(Instant::now() < until, "shell group did not stop");
            thread::sleep(Duration::from_millis(5));
        }
        crate::platform::proc::ended(shell.id());
        for pid in [child.trim(), &member_pid.to_string()] {
            let status = Command::new("ps").args(["-o", "stat=", "-p", pid]).output().unwrap();
            let status = String::from_utf8_lossy(&status.stdout);
            assert!(status.trim().is_empty() || status.trim().starts_with('Z'), "process {pid} is still alive: {status}");
        }
        let probe = Command::new(std::env::current_exe().unwrap()).args(["--exact", TEST]).env(PROBE, &app.paths.dsn).output().unwrap();
        assert!(probe.status.success(), "{}", String::from_utf8_lossy(&probe.stdout));
    }

    #[cfg(unix)]
    #[test]
    fn program_resume_requires_a_current_roster_and_clears_only_after_user_exit() {
        use peer::{Peer, Tern};
        use std::{cell::RefCell, rc::Rc};

        let secret = "dummy-token-replace-me";
        let token = crate::app::ResumeToken::new(secret.into()).unwrap();
        for (has_token, saved, restart, confirm) in
            [(true, true, false, true), (true, true, false, false), (true, true, true, false), (false, true, false, true), (true, false, false, true)]
        {
            let peer = Rc::new(RefCell::new(Peer::default()));
            let session = Session::with_terminal(Tern(peer.clone()), Options::new().app("collab").record(None)).unwrap().unwrap();
            let mut app = crate::app::tests::app();
            let (hub, server) = crate::runtime::server::start(&app.paths).unwrap();
            app.hub = hub;
            if !saved {
                app.paths.keep_members(&["bob".into()]).unwrap();
                // Block the atomic write without making the old roster unreadable.
                std::fs::create_dir(app.paths.data.join("members.new")).unwrap();
            }
            app.sync_roster();
            assert_eq!(app.paths.last_members().as_deref(), Some(if saved { "alice" } else { "bob" }));
            if confirm {
                app.ask_to_close();
                app.close_key(CLOSE);
            } else {
                app.submit(if restart { "/restart" } else { "/quit" });
            }
            let (_tx, rx) = mpsc::channel();
            app.run_tsp(session, rx, &mut Some(server), &mut false, has_token.then_some(&token)).unwrap();
            let transcript = String::from_utf8_lossy(&peer.borrow().output).into_owned();
            let reports = transcript.matches("\x1b]7577;").count();
            let registered = has_token && saved;
            assert_eq!(
                reports,
                if !registered {
                    0
                } else if restart {
                    1
                } else {
                    2
                }
            );
            assert_eq!(transcript.contains(":clear=1:"), registered && !restart);
            assert!(!transcript.contains(secret));
        }
    }
}
