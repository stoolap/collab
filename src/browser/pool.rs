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

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fmt::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, TryLockError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::Value;

use super::cdp::{Error, Wait};
use super::page::{Page, Step, View};
use super::process::Executable;
use super::proxy::{Cancel, Proxy};
use super::tool::{CUT, TEXT_LIMIT};
use super::{Call, Origin, Output};

const IDLE: Duration = Duration::from_secs(10 * 60);
const STEP_LIMIT: Duration = Duration::from_secs(15);
/// The first start after a boot reads the browser's files from the disk. On a
/// slow disk that can take longer than a step may.
pub(super) const START_LIMIT: Duration = Duration::from_secs(30);
const TOTAL_LIMIT: Duration = Duration::from_secs(60);
const REVOKED: &str = "A saved site approval was revoked. Open the site again.";

#[cfg(test)]
mod site_tests;

pub(crate) struct Pool {
    slots: Mutex<Slots>,
    site_generation: AtomicU64,
}

impl Default for Pool {
    fn default() -> Self {
        Self { slots: Mutex::default(), site_generation: AtomicU64::new(1) }
    }
}

#[derive(Default)]
struct Slots {
    closed: bool,
    members: BTreeMap<String, Arc<Slot>>,
}

#[derive(Default)]
struct Slot {
    retired: AtomicBool,
    site: Mutex<Option<(u64, Cancel)>>,
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    page: Option<Page>,
    opened: bool,
    view: View,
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

    pub(crate) fn revoke_sites(&self) -> impl FnOnce() + use<> {
        let slots = lock(&self.slots);
        let before = self.site_generation.fetch_add(1, Ordering::AcqRel);
        let mut active = Vec::new();
        for slot in slots.members.values() {
            if let Some((_, cancel)) = &*lock(&slot.site) {
                cancel.stop();
                active.push(slot.clone());
            }
        }
        move || {
            for slot in active {
                slot.close_revoked(before);
            }
        }
    }

    pub(crate) fn run(&self, call: Call<'_>) -> Output {
        let exe = Executable::installed_for(call.stop);
        if (call.stop)() {
            return Output::error("The person stopped the browser call. No step ran.");
        }
        let Some(exe) = exe else {
            return Output::error("No Chromium executable was found.");
        };
        self.run_with(call, &exe)
    }

    fn run_with(&self, mut call: Call<'_>, exe: &Executable) -> Output {
        let input: Input = match serde_json::from_value(call.input.take()) {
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
            slots.members.entry(call.member.into()).or_default().clone()
        };
        let epoch = Cell::new(0);
        let revoked = || epoch.get() != 0 && epoch.get() != self.site_generation();
        let stopped = || (call.stop)() || slot.retired.load(Ordering::Acquire) || revoked();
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
        let live_epoch = slot.site_epoch();
        if live_epoch != 0 && live_epoch != self.site_generation() {
            slot.clear_page(&mut state);
        } else {
            epoch.set(live_epoch);
        }
        if epoch.get() != 0 && call.site.is_none() {
            return Output::error("This browser tool version cannot use the site browser. Renew the session. No step ran.");
        }
        let run = Run { pool: self, slot: &slot, state: &mut state, call: &call, exe, epoch: &epoch };
        let output = run.steps(input.steps, Wait { until, stopped: &stopped }, &revoked);
        if state.page.is_some() {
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
    fn site_epoch(&self) -> u64 {
        lock(&self.site).as_ref().map_or(0, |(epoch, _)| *epoch)
    }

    fn clear_page(&self, state: &mut State) {
        state.page = None;
        *lock(&self.site) = None;
        state.idle = None;
    }

    fn close_revoked(&self, before: u64) {
        while (1..=before).contains(&self.site_epoch()) {
            let mut state = match self.state.try_lock() {
                Ok(state) => state,
                Err(TryLockError::Poisoned(e)) => e.into_inner(),
                Err(TryLockError::WouldBlock) => {
                    thread::park_timeout(Duration::from_millis(10));
                    continue;
                }
            };
            if (1..=before).contains(&self.site_epoch()) {
                self.clear_page(&mut state);
                self.changed.notify_one();
            }
            break;
        }
    }

    fn end(&self) {
        self.retired.store(true, Ordering::Release);
        let reaper = {
            let mut state = lock(&self.state);
            self.clear_page(&mut state);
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
                self.clear_page(&mut state);
                break;
            }
            state = self.changed.wait_timeout(state, left).unwrap_or_else(PoisonError::into_inner).0;
        }
        state.reaping = false;
    }
}

struct Run<'a> {
    pool: &'a Pool,
    slot: &'a Arc<Slot>,
    state: &'a mut State,
    call: &'a Call<'a>,
    exe: &'a Executable,
    epoch: &'a Cell<u64>,
}

impl Run<'_> {
    fn open_origin(&self, step: &mut Step) -> Result<Option<Origin>, String> {
        if self.call.site.is_none() {
            return Ok(None);
        }
        let url = match step {
            Step::Open { url: Some(url), file: None } => url,
            Step::Open { url: None, file: Some(_) } => return Ok(None),
            Step::Open { .. } => return Err("Give one `url` or one `file`.".into()),
            _ => return Ok(None),
        };
        let origin = Origin::parse(url)?;
        if let Some((scheme, _)) = url.split_once("://") {
            let len = scheme.len();
            url[..len].make_ascii_lowercase();
        }
        if origin.is_loopback() {
            return Ok(None);
        }
        if !origin.can_request_site() {
            return Err("Only a public site origin can be approved.".into());
        }
        if !crate::platform::browser::SITE_SUPPORTED {
            return Err("Site browsers are closed on this system. Local pages work.".into());
        }
        Ok(Some(origin))
    }

    fn start(&mut self, page: Page, wait: Wait<'_>) -> Result<(), String> {
        let mut page = page;
        page.set_next_element_number(self.state.next_element_number);
        page.restore_view(self.state.view, wait).map_err(|e| e.to_string())?;
        if !self.state.reaping {
            if let Some(finished) = self.state.reaper.take() {
                let _ = finished.join();
            }
            let watched = self.slot.clone();
            let reaper = thread::Builder::new()
                .name("browser-idle".into())
                .spawn(move || watched.reap())
                .map_err(|error| format!("Cannot watch the browser's idle time: {error}"))?;
            self.state.reaper = Some(reaper);
            self.state.reaping = true;
        }
        self.state.opened = true;
        self.state.page = Some(page);
        Ok(())
    }

    fn prepare_site(&mut self, origin: Origin, wait: Wait<'_>) -> Result<(Origin, Vec<String>), String> {
        let site = self.call.site.as_ref().ok_or("This browser tool version cannot open sites.")?;
        if self.epoch.get() == 0 {
            self.epoch.set(self.pool.site_generation());
        }
        let stopped = || (wait.stopped)() || Instant::now() >= wait.until;
        let prepared = (|| {
            let saved = (site.saved)(&stopped)?;
            let already = self.state.page.as_ref().is_some_and(|page| page.proxy.site_allows(&origin));
            if !already && !saved.contains(&origin.to_string()) && !(site.approve)(&origin, &stopped)? {
                return Err(format!("Site approval was denied for {origin}."));
            }
            Ok((origin, saved))
        })();
        if !(wait.stopped)() && Instant::now() >= wait.until {
            return Err("The browser call reached its time limit before the site opened.".into());
        }
        prepared
    }

    fn start_site(&mut self, wait: Wait<'_>) -> Result<(), String> {
        #[cfg(test)]
        let fixture = self.call.site.as_ref().and_then(|site| site.proxy);
        #[cfg(test)]
        let proxy = if let Some(fixture) = fixture { fixture() } else { Proxy::start_site() };
        #[cfg(not(test))]
        let proxy = Proxy::start_site();
        let proxy = proxy.map_err(|error| format!("Cannot start the site proxy: {error}"))?;
        {
            let _slots = lock(&self.pool.slots);
            if self.epoch.get() != self.pool.site_generation() {
                return Err(REVOKED.into());
            }
            wait.check().map_err(|e| e.to_string())?;
            *lock(&self.slot.site) = Some((self.epoch.get(), proxy.cancel_handle()));
        }
        let result = Page::start_site(
            self.exe,
            proxy,
            wait,
            #[cfg(test)]
            fixture.is_some(),
        )
        .and_then(|page| self.start(page, wait));
        if result.is_err() {
            self.slot.clear_page(self.state);
        }
        result
    }

    fn grant(&self, origin: Origin, saved: Vec<String>, wait: Wait<'_>) -> Result<(), String> {
        let proxy = &self.state.page.as_ref().ok_or("The site browser did not start.")?.proxy;
        let saved = saved.into_iter().filter_map(|key| Origin::parse(&key).ok());
        let _slots = lock(&self.pool.slots);
        if self.epoch.get() != self.pool.site_generation() {
            return Err(REVOKED.into());
        }
        wait.check().map_err(|e| e.to_string())?;
        if !proxy.allow_origin(origin) {
            return Err("The site proxy could not apply the approval.".into());
        }
        for origin in saved {
            proxy.allow_origin(origin);
        }
        Ok(())
    }

    fn steps(mut self, steps: Vec<Value>, call_wait: Wait<'_>, revoked: &dyn Fn() -> bool) -> Output {
        let mut text = Text::default();
        let mut notices = Text::default();
        let mut boundary = Text::default();
        let mut image = None;
        let mut failed = false;
        let mut broken = false;
        let mut wait_for_guards = false;
        let mut site_blocks = BTreeMap::new();
        let mut numbers_lost = self.state.page.is_none() && (self.call.earlier || self.state.opened);
        if let Some(page) = self.state.page.as_mut() {
            // Handle events already in the pipe without attributing them to this call.
            if let Err(error) = page.drain_guard_events(call_wait, false) {
                self.slot.clear_page(self.state);
                return Output::error(format!("{error} No step ran."));
            }
            page.take_guard_notices();
        }
        for (i, input) in steps.into_iter().enumerate() {
            if let Err(error) = call_wait.check() {
                let _ = writeln!(notices, "{}. {error}", i + 1);
                failed = true;
                break;
            }
            let mut step = match serde_json::from_value::<Step>(input) {
                Ok(step) => step,
                Err(e) => {
                    let _ = writeln!(notices, "{}. Invalid step: {e}", i + 1);
                    failed = true;
                    break;
                }
            };
            let name = step.name();
            let prepared = self.open_origin(&mut step).and_then(|origin| origin.map(|origin| self.prepare_site(origin, call_wait)).transpose());
            let approved = match prepared {
                Ok(approved) => approved,
                Err(error) => {
                    let _ = writeln!(notices, "{}. {name}: {error}", i + 1);
                    failed = true;
                    break;
                }
            };
            let within = |limit| Wait { until: call_wait.until.min(Instant::now() + limit), ..call_wait };
            if matches!(step, Step::Open { .. })
                && let Some(page) = self.state.page.as_mut().filter(|page| page.proxy.is_site() != approved.is_some())
            {
                let drained = page.drain_guard_events(within(STEP_LIMIT), wait_for_guards);
                collect_notices(page, &mut boundary, &mut site_blocks);
                self.slot.clear_page(self.state);
                if approved.is_none() && !revoked() {
                    self.epoch.set(0);
                }
                if let Err(error) = drained {
                    let _ = writeln!(notices, "Could not finish checking for browser side effects: {error} Collab did not repeat any step.");
                    failed = true;
                    break;
                }
                let switched = if approved.is_some() { "Closed the local browser for a site open.\n" } else { "Closed the site browser for a local open.\n" };
                if text.first.is_none() {
                    text.first = Some(switched);
                } else {
                    let _ = text.write_str(switched);
                }
                numbers_lost = true;
                wait_for_guards = false;
            }
            let ready = if self.state.page.is_some() {
                Ok(())
            } else if approved.is_some() {
                self.start_site(within(START_LIMIT))
            } else {
                let wait = within(START_LIMIT);
                Page::start(self.exe, self.call.tree, self.call.scratch, self.call.check_file.clone(), wait).and_then(|page| self.start(page, wait))
            };
            let wait = within(STEP_LIMIT);
            if let Err(error) = ready.and_then(|_| approved.map_or(Ok(()), |(origin, saved)| self.grant(origin, saved, wait))) {
                let _ = writeln!(notices, "{}. {name}: {error}", i + 1);
                failed = true;
                break;
            }
            if numbers_lost && text.first.is_none() && i == 0 {
                let _ = writeln!(text, "The browser reopened. Its previous pages are gone.");
            }
            if numbers_lost && step.has_numbered_target() {
                let _ = writeln!(notices, "{}. {name}: The old element numbers are gone. Read the page again.", i + 1);
                failed = true;
                break;
            }
            wait_for_guards |= name == "eval";
            let Some(page) = self.state.page.as_mut() else { return Output::error("Chromium did not start.") };
            let result = page.step(step, wait);
            self.state.next_element_number = page.next_element_number();
            self.state.view = page.view();
            match result {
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
        if revoked() {
            if !notices.text.contains(REVOKED) {
                let _ = writeln!(notices, "{REVOKED}");
            }
            failed = true;
            broken |= self.slot.site_epoch() != 0;
        }
        if let Some(page) = self.state.page.as_mut() {
            if !broken
                && !revoked()
                && let Err(error) = page.drain_guard_events(call_wait, wait_for_guards)
            {
                let _ = writeln!(notices, "Could not finish checking for browser side effects: {error} Collab did not repeat any step.");
                failed = true;
                broken = true;
            }
            collect_notices(page, &mut boundary, &mut site_blocks);
        }
        if broken || ((call_wait.stopped)() && self.slot.site_epoch() != 0) {
            self.slot.clear_page(self.state);
        }
        let _ = notices.write_str(&boundary.text);
        notices.cut |= boundary.cut;
        if !site_blocks.is_empty() {
            let _ = writeln!(notices, "To ask for an origin, open it.");
            for (target, n) in site_blocks {
                let _ = writeln!(notices, "Blocked: {target}, {n} requests.");
            }
        }
        Output { text: text.finish(notices), is_error: failed, image }
    }
}

fn collect_notices(page: &mut Page, notices: &mut Text, site_blocks: &mut BTreeMap<String, usize>) {
    for notice in page.take_guard_notices() {
        let _ = writeln!(notices, "{notice}");
    }
    for (target, n) in page.take_blocked() {
        if page.proxy.is_site() {
            let count = site_blocks.entry(target).or_default();
            *count = count.saturating_add(n);
        } else {
            let _ = writeln!(notices, "Blocked: {target}, {n} requests.");
        }
    }
    for (origin, why) in page.proxy.take_unreached() {
        let _ = writeln!(notices, "No connection: {origin}, {why}.");
    }
    for (path, why) in page.proxy.take_file_refusals() {
        let _ = writeln!(notices, "File rule: {}: {why}", path.display());
    }
}

#[derive(Default)]
struct Text {
    text: String,
    cut: bool,
    shot: Option<(usize, String)>,
    first: Option<&'static str>,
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
        let first = self.first.unwrap_or_default();
        let limit = TEXT_LIMIT - first.len();
        let cut = self.cut || notices.cut || self.text.len() + shot_len + separator + notices.text.len() > limit;
        if cut {
            // Keep the image description and notices even when an earlier step fills the result.
            let limit = limit - CUT.len() - shot_len;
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
        self.text.insert_str(0, first);
        self.text
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    use std::path::Path;

    fn fixture<'a>(member: &'a str, root: &'a Path, input: Value) -> Call<'a> {
        Call { member, tree: root, scratch: root, input, earlier: false, stop: &|| false, check_file: Arc::new(|_| None), site: None }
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
        // A busy Windows machine takes seconds to end a browser, and about as
        // long to list its processes.
        let until = Instant::now() + STEP_LIMIT;
        while open(bob) {
            assert!(Instant::now() < until, "the idle browser still runs");
            thread::park_timeout(Duration::from_millis(10));
        }
        let result = pool.run_with(fixture("bob", root.path(), json!({"steps":[{"op":"eval","js":"document.title"}]})), exe);
        assert!(result.text.contains("previous pages are gone") && !result.text.contains("Green fixture"), "{}", result.text);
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

    /// On a slow disk the first start can take longer than a step may.
    #[cfg(unix)]
    #[test]
    fn browser_start_can_take_longer_than_a_step_and_still_ends_at_stop() {
        let Some(exe) = Executable::installed() else { return };
        let root = tempfile::tempdir().unwrap();
        // Without the flag, a system that has no sandbox starts it twice.
        let slow = crate::browser::process::launcher(exe, root.path(), &format!("sleep {}", STEP_LIMIT.as_secs() + 1), "--no-sandbox");
        let input = json!({"steps":[{"op":"eval","js":"'Ran'"}]});
        thread::scope(|scope| {
            let stopped = scope.spawn(|| {
                let start = Instant::now();
                let stop = || start.elapsed() > Duration::from_millis(500);
                let result = Pool::default().run_with(Call { stop: &stop, ..fixture("alice", root.path(), input.clone()) }, &slow);
                assert!(result.is_error && result.text.contains("stopped"), "{}", result.text);
                assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
            });
            let result = Pool::default().run_with(fixture("bob", root.path(), input.clone()), &slow);
            assert!(!result.is_error && result.text.contains("Ran"), "{}", result.text);
            stopped.join().unwrap();
        });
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
        let text = Text { text: format!("{before}3. read: After\n"), shot: shot(), ..Text::default() };
        assert_eq!(text.finish(Text::default()), "1. read: Before\n2. shot: Viewport\n3. read: After");

        let text = Text { text: before.into(), shot: shot(), ..Text::default() };
        let mut notices = Text::default();
        let _ = writeln!(notices, "3. click: The step may have taken effect. Collab did not repeat it.");
        let _ = writeln!(notices, "Blocked: {}", "🙂".repeat(3500));
        let result = text.finish(notices);
        assert!(result.contains("2. shot: Viewport\n3. click: The step may have taken effect."));
        assert!((TEXT_LIMIT - 5..=TEXT_LIMIT).contains(&result.len()) && result.ends_with(CUT));
    }
}
