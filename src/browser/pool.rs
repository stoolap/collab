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

use std::collections::BTreeMap;
use std::fmt::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, TryLockError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::Value;

use super::cdp::{Error, Wait};
use super::page::{Page, Step};
use super::process::Executable;
use super::tool::{CUT, OPEN, TEXT_LIMIT};
use super::{Call, Output};

const IDLE: Duration = Duration::from_secs(10 * 60);
const STEP_LIMIT: Duration = Duration::from_secs(15);
const TOTAL_LIMIT: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(crate) struct Pool {
    slots: Mutex<Slots>,
    site_generation: AtomicU64,
}

#[derive(Default)]
struct Slots {
    closed: bool,
    members: BTreeMap<String, Arc<Slot>>,
}

#[derive(Default)]
struct Slot {
    retired: AtomicBool,
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    page: Option<Page>,
    opened: bool,
    next_element_number: u64,
    idle: Option<Instant>,
    reaping: bool,
    reaper: Option<JoinHandle<()>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    steps: Vec<Value>,
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Pool {
    pub(crate) fn site_generation(&self) -> u64 {
        self.site_generation.load(Ordering::Acquire)
    }

    pub(crate) fn revoke_sites(&self) {
        self.site_generation.fetch_add(1, Ordering::AcqRel);
    }

    pub(crate) fn run(&self, call: Call<'_>) -> Output {
        self.run_if(OPEN, call)
    }

    pub(super) fn run_if(&self, open: bool, call: Call<'_>) -> Output {
        if !open {
            return Output::error("The browser tool is closed on this system. No step ran.");
        }
        let exe = Executable::installed_for(call.stop);
        if (call.stop)() {
            return Output::error("The person stopped the browser call. No step ran.");
        }
        let Some(exe) = exe else {
            return Output::error("No Chromium executable was found.");
        };
        self.run_with(call, exe)
    }

    fn run_with(&self, call: Call<'_>, exe: &Executable) -> Output {
        let Call { member, tree, scratch, input, earlier, stop, check_file } = call;
        let input: Input = match serde_json::from_value(input) {
            Ok(input) => input,
            Err(e) => return Output::error(format!("Invalid browser input: {e}")),
        };
        if input.steps.is_empty() {
            return Output::error("Give at least one browser step.");
        }
        let slot = {
            let mut slots = lock(&self.slots);
            if slots.closed {
                return Output::error("Collab is closing.");
            }
            slots.members.entry(member.into()).or_default().clone()
        };
        let stopped = || stop() || slot.retired.load(Ordering::Acquire);
        let until = Instant::now() + TOTAL_LIMIT;
        let start = Wait { until: until.min(Instant::now() + STEP_LIMIT), stopped: &stopped };
        let mut state = loop {
            if let Err(e) = start.check() {
                return Output::error(e.to_string());
            }
            match slot.state.try_lock() {
                Ok(state) => break state,
                Err(TryLockError::Poisoned(e)) => break e.into_inner(),
                Err(TryLockError::WouldBlock) => thread::park_timeout(Duration::from_millis(10)),
            }
        };
        let numbers_lost = !state.opened && earlier;
        let mut text = Text::default();
        if state.page.is_none() {
            let mut page = match Page::start(exe, tree, scratch, check_file, start) {
                Ok(page) => page,
                Err(why) => return Output::error(why),
            };
            page.set_next_element_number(state.next_element_number);
            if !state.reaping {
                if let Some(finished) = state.reaper.take() {
                    let _ = finished.join();
                }
                let watched = slot.clone();
                match thread::Builder::new().name("browser-idle".into()).spawn(move || watched.reap()) {
                    Ok(reaper) => state.reaper = Some(reaper),
                    Err(error) => return Output::error(format!("Cannot watch the browser's idle time: {error}")),
                }
                state.reaping = true;
            }
            if state.opened || earlier {
                let _ = writeln!(text, "The browser reopened. Its previous pages are gone.");
            }
            state.opened = true;
            state.page = Some(page);
        }
        let (output, broken) = if let Some(page) = state.page.as_mut() {
            let result = steps(page, input.steps, until, &stopped, text, numbers_lost);
            state.next_element_number = page.next_element_number();
            result
        } else {
            return Output::error("Chromium did not start.");
        };
        if broken {
            state.page = None;
            state.idle = None;
        } else {
            state.idle = Some(Instant::now() + IDLE);
        }
        slot.changed.notify_one();
        output
    }

    pub(crate) fn end_member(&self, member: &str) {
        let slot = lock(&self.slots).members.remove(member);
        if let Some(slot) = slot {
            slot.end();
        }
    }

    pub(crate) fn close(&self) {
        let members = {
            let mut slots = lock(&self.slots);
            slots.closed = true;
            std::mem::take(&mut slots.members)
        };
        for slot in members.values() {
            slot.retired.store(true, Ordering::Release);
        }
        for (_, slot) in members {
            slot.end();
        }
    }

    #[cfg(test)]
    pub(crate) fn process(&self, member: &str) -> Option<(u32, std::path::PathBuf)> {
        let slot = lock(&self.slots).members.get(member)?.clone();
        lock(&slot.state).page.as_ref().map(|page| (page.pid(), page.profile().to_owned()))
    }

    #[cfg(test)]
    pub(super) fn with_page(&self, member: &str, f: impl FnOnce(&mut Page)) {
        let slot = lock(&self.slots).members[member].clone();
        f(lock(&slot.state).page.as_mut().unwrap());
    }

    #[cfg(test)]
    pub(super) fn webrtc_time(&self, member: &str) -> Duration {
        let slot = lock(&self.slots).members[member].clone();
        lock(&slot.state).page.as_ref().unwrap().webrtc_time
    }

    #[cfg(test)]
    pub(super) fn take_settle_time(&self, member: &str) -> Duration {
        let slot = lock(&self.slots).members[member].clone();
        std::mem::take(&mut lock(&slot.state).page.as_mut().unwrap().settle_time)
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.close();
    }
}

impl Slot {
    fn end(&self) {
        self.retired.store(true, Ordering::Release);
        let reaper = {
            let mut state = lock(&self.state);
            state.page = None;
            self.changed.notify_one();
            state.reaper.take()
        };
        if let Some(reaper) = reaper {
            let _ = reaper.join();
        }
    }

    fn reap(&self) {
        let mut state = lock(&self.state);
        while let Some(until) = state.idle.filter(|_| state.page.is_some() && !self.retired.load(Ordering::Acquire)) {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                state.page = None;
                state.idle = None;
                break;
            }
            state = self.changed.wait_timeout(state, left).unwrap_or_else(PoisonError::into_inner).0;
        }
        state.reaping = false;
    }
}

fn steps(page: &mut Page, steps: Vec<Value>, until: Instant, stopped: &dyn Fn() -> bool, mut text: Text, numbers_lost: bool) -> (Output, bool) {
    let call_wait = Wait { until, stopped };
    // Handle events already in the pipe, but don't attribute them to this call.
    if let Err(error) = page.drain_guard_events(call_wait, false) {
        return (Output::error(format!("{error} No step ran.")), true);
    }
    page.take_guard_notices();
    let mut notices = Text::default();
    let mut image = None;
    let mut failed = false;
    let mut broken = false;
    let mut wait_for_guards = false;
    for (i, input) in steps.into_iter().enumerate() {
        let wait = Wait { until: until.min(Instant::now() + STEP_LIMIT), stopped };
        if let Err(error) = wait.check() {
            let _ = writeln!(notices, "{}. {error}", i + 1);
            failed = true;
            break;
        }
        let step = match serde_json::from_value::<Step>(input) {
            Ok(step) => step,
            Err(e) => {
                let _ = writeln!(notices, "{}. Invalid step: {e}", i + 1);
                failed = true;
                break;
            }
        };
        let name = step.name();
        if numbers_lost && step.has_numbered_target() {
            let _ = writeln!(notices, "{}. {name}: The old element numbers are gone. Read the page again.", i + 1);
            failed = true;
            break;
        }
        wait_for_guards |= name == "eval";
        match page.step(step, wait) {
            Ok((result, captured)) => {
                if captured.is_some() {
                    image = captured;
                    text.shot = Some((text.text.len(), format!("{}. {name}: {result}", i + 1)));
                } else {
                    let _ = writeln!(text, "{}. {name}: {result}", i + 1);
                }
            }
            Err(error) => {
                let _ = write!(notices, "{}. {name}: ", i + 1);
                if let Error::Transport { sent, .. } = error {
                    broken = true;
                    if sent && !matches!(name, "console" | "read" | "shot") {
                        let _ = writeln!(notices, "The step may have taken effect. Collab did not repeat it.");
                    }
                }
                let _ = writeln!(notices, "{error}");
                failed = true;
                break;
            }
        }
    }
    if !broken && let Err(error) = page.drain_guard_events(call_wait, wait_for_guards) {
        let _ = writeln!(notices, "Could not finish checking for browser side effects: {error} Collab did not repeat any step.");
        failed = true;
        broken = true;
    }
    for notice in page.take_guard_notices() {
        let _ = writeln!(notices, "{notice}");
    }
    for (target, n) in page.proxy.take_blocked() {
        let _ = writeln!(notices, "Blocked: {target}, {n} requests.");
    }
    for (path, why) in page.proxy.take_file_refusals() {
        let _ = writeln!(notices, "File rule: {}: {why}", path.display());
    }
    (Output { text: text.finish(notices), is_error: failed, image }, broken)
}

#[derive(Default)]
struct Text {
    text: String,
    cut: bool,
    shot: Option<(usize, String)>,
}

impl fmt::Write for Text {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if !self.cut {
            let n = text.floor_char_boundary(TEXT_LIMIT - self.text.len());
            self.text.push_str(&text[..n]);
            self.cut = n < text.len();
        }
        Ok(())
    }
}

impl Text {
    fn finish(mut self, mut notices: Self) -> String {
        self.text.truncate(self.text.trim_end().len());
        notices.text.truncate(notices.text.trim_end().len());
        let separator = usize::from((!self.text.is_empty() || self.shot.is_some()) && !notices.text.is_empty());
        let shot_len = self.shot.as_ref().map_or(0, |(_, line)| line.len() + usize::from(!self.text.is_empty()));
        let cut = self.cut || notices.cut || self.text.len() + shot_len + separator + notices.text.len() > TEXT_LIMIT;
        if cut {
            // Keep the image description and notices even when an earlier step fills the result.
            let limit = TEXT_LIMIT - CUT.len() - shot_len;
            let notice_limit = if self.shot.is_some() { limit - separator } else { limit };
            notices.text.truncate(notices.text.floor_char_boundary(notice_limit));
            let left = limit.saturating_sub(notices.text.len() + separator);
            self.text.truncate(self.text.floor_char_boundary(left));
            self.text.truncate(self.text.trim_end().len());
        }
        if let Some((offset, line)) = self.shot {
            if offset < self.text.len() {
                self.text.insert(offset, '\n');
                self.text.insert_str(offset, &line);
            } else {
                if !self.text.is_empty() {
                    self.text.push('\n');
                }
                self.text.push_str(&line);
            }
        }
        if !self.text.is_empty() && !notices.text.is_empty() {
            self.text.push('\n');
        }
        self.text.push_str(&notices.text);
        if cut {
            self.text.push_str(CUT);
        }
        self.text
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    use std::path::Path;

    fn fixture<'a>(member: &'a str, root: &'a Path, input: Value) -> Call<'a> {
        Call { member, tree: root, scratch: root, input, earlier: false, stop: &|| false, check_file: Box::new(|_| None) }
    }

    fn pid(pool: &Pool, member: &str) -> u32 {
        lock(&lock(&pool.slots).members[member].state).page.as_ref().unwrap().pid()
    }

    #[test]
    fn browser_keeps_separate_pages_and_ends_a_members_process_and_idle_profile() {
        let Some(exe) = Executable::installed() else { return };
        let root = tempfile::tempdir().unwrap();
        let pool = Pool::default();
        for (member, title) in [("alice", "Blue fixture"), ("bob", "Green fixture")] {
            std::fs::write(root.path().join(format!("{member}.html")), format!("<!doctype html><title>{title}</title>")).unwrap();
            let input = json!({"steps":[{"op":"open","file":format!("{member}.html")}]});
            let result = pool.run_with(fixture(member, root.path(), input), exe);
            assert!(!result.is_error && result.text.contains(title), "{}", result.text);
            assert!(!result.text.contains("collab-browser-check.invalid"), "{}", result.text);
        }
        let (alice, bob) = (pid(&pool, "alice"), pid(&pool, "bob"));
        assert_ne!(alice, bob);
        let input = json!({"steps":[
            {"op":"set","width":560,"height":480,"theme":"dark"},
            {"op":"eval","js":"console.log(document.title); [document.title, innerWidth, matchMedia('(prefers-color-scheme: dark)').matches]"},
            {"op":"console"}
        ]});
        let result = pool.run_with(fixture("alice", root.path(), input), exe);
        assert!(!result.is_error && result.text.contains(r#"["Blue fixture",560,true]"#) && result.text.contains("log Blue fixture"), "{}", result.text);
        assert_eq!(pid(&pool, "alice"), alice);
        let open = crate::browser::tests::processes::running;
        pool.end_member("alice");
        assert!(!open(alice) && open(bob));
        // Advance only the test's deadline. The timer must end the process
        // without a request to it and without ending another slot.
        let slot = lock(&pool.slots).members["bob"].clone();
        lock(&slot.state).idle = Some(Instant::now());
        slot.changed.notify_one();
        let until = Instant::now() + Duration::from_secs(3);
        while open(bob) && Instant::now() < until {
            thread::park_timeout(Duration::from_millis(10));
        }
        assert!(!open(bob));
        let result = pool.run_with(fixture("bob", root.path(), json!({"steps":[{"op":"eval","js":"document.title"}]})), exe);
        assert!(result.text.contains("previous pages are gone") && !result.text.contains("Green fixture"), "{}", result.text);
    }

    #[test]
    fn browser_call_runs_no_step_on_a_closed_system() {
        let root = tempfile::tempdir().unwrap();
        let host = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        host.set_nonblocking(true).unwrap();
        let input = json!({"steps":[{"op":"open","url":format!("http://{}/", host.local_addr().unwrap())}]});
        let pool = Pool::default();
        let call = fixture("alice", root.path(), input);
        // A closed system must refuse through the function that the server calls.
        let result = if OPEN { pool.run_if(false, call) } else { pool.run(call) };
        assert!(result.is_error && result.text == "The browser tool is closed on this system. No step ran.", "{}", result.text);
        assert!(lock(&pool.slots).members.is_empty());
        assert_eq!(host.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    }

    #[test]
    fn browser_stops_before_start_and_does_not_run_a_step_after_failure() {
        let Some(exe) = Executable::installed() else { return };
        let root = tempfile::tempdir().unwrap();
        let pool = Pool::default();
        let input = json!({"steps":[{"op":"open","url":"file:///fixture.html"},{"op":"eval","js":"'Must not run'"}]});
        let mut call = fixture("alice", root.path(), input.clone());
        call.stop = &|| true;
        let result = pool.run_with(call, exe);
        assert!(result.is_error && result.text.contains("stopped"));
        assert!(lock(&lock(&pool.slots).members["alice"].state).page.is_none());
        let result = pool.run_with(fixture("alice", root.path(), input), exe);
        assert!(result.is_error && result.text.contains("HTTP or HTTPS") && !result.text.contains("Must not run"), "{}", result.text);
    }

    #[test]
    fn browser_interaction_does_not_reuse_numbers_when_reopened() {
        let Some(exe) = Executable::installed() else { return };
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("old.html"), "<!doctype html><button>Old</button>").unwrap();
        std::fs::write(root.path().join("new.html"), "<!doctype html><button onclick=\"this.textContent='Clicked'\">New</button>").unwrap();
        let pool = Pool::default();
        let open = json!({"steps":[{"op":"open","file":"old.html"}]});
        let old = pool.run_with(fixture("alice", root.path(), open), exe);
        assert!(old.text.contains("[1] button \"Old\""), "{}", old.text);

        let slot = lock(&pool.slots).members["alice"].clone();
        lock(&slot.state).idle = Some(Instant::now());
        slot.changed.notify_one();
        let until = Instant::now() + Duration::from_secs(3);
        while pool.process("alice").is_some() && Instant::now() < until {
            thread::park_timeout(Duration::from_millis(10));
        }
        assert!(pool.process("alice").is_none());

        let reopen = json!({"steps":[{"op":"open","file":"new.html"},{"op":"click","target":1}]});
        let read = json!({"steps":[{"op":"read"}]});
        let reopened = pool.run_with(fixture("alice", root.path(), reopen.clone()), exe);
        assert!(reopened.is_error && reopened.text.contains("previous pages are gone") && reopened.text.contains("Read the page again"), "{}", reopened.text);
        let result = pool.run_with(fixture("alice", root.path(), read.clone()), exe);
        assert!(result.text.contains("button \"New\"") && !result.text.contains("[1] button"), "{}", result.text);
        drop(pool);

        let pool = Pool::default();
        let mut call = fixture("alice", root.path(), reopen);
        call.earlier = true;
        let restarted = pool.run_with(call, exe);
        assert!(
            restarted.is_error && restarted.text.contains("previous pages are gone") && restarted.text.contains("Read the page again"),
            "{}",
            restarted.text
        );
        let result = pool.run_with(fixture("alice", root.path(), read), exe);
        assert!(result.text.contains("button \"New\"") && !result.text.contains("Clicked"), "{}", result.text);
    }

    #[test]
    fn browser_text_cut_keeps_the_result_utf8_and_within_its_limit() {
        let mut text = Text::default();
        let _ = write!(text, "{}", "🙂".repeat(3500));
        let result = text.finish(Text::default());
        assert!((TEXT_LIMIT - 4..=TEXT_LIMIT).contains(&result.len()) && result.ends_with(CUT));
    }

    #[test]
    fn browser_text_notices_report_a_cut_even_when_they_fill_the_result() {
        let mut text = Text::default();
        let mut notices = Text::default();
        let _ = writeln!(text, "Successful step");
        let _ = writeln!(notices, "Blocked: {}", "🙂".repeat(3500));
        let result = text.finish(notices);
        assert!((TEXT_LIMIT - 4..=TEXT_LIMIT).contains(&result.len()) && result.ends_with(CUT));
        assert!(result.contains("Blocked: 🙂") && !result.contains("Successful step"));
    }

    #[test]
    fn browser_text_keeps_shot_order_and_reserves_room_when_notices_fill_the_result() {
        let before = "1. read: Before\n";
        let shot = || Some((before.len(), "2. shot: Viewport".into()));
        let text = Text { text: format!("{before}3. read: After\n"), shot: shot(), cut: false };
        assert_eq!(text.finish(Text::default()), "1. read: Before\n2. shot: Viewport\n3. read: After");

        let text = Text { text: before.into(), shot: shot(), cut: false };
        let mut notices = Text::default();
        let _ = writeln!(notices, "3. click: The step may have taken effect. Collab did not repeat it.");
        let _ = writeln!(notices, "Blocked: {}", "🙂".repeat(3500));
        let result = text.finish(notices);
        assert!(result.contains("2. shot: Viewport\n3. click: The step may have taken effect."));
        assert!((TEXT_LIMIT - 5..=TEXT_LIMIT).contains(&result.len()) && result.ends_with(CUT));
    }
}
