//! The active Web Usage period and its cancellable worker. The Web screen
//! wakes on completion; it does not poll the database or run a frame timer.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};

use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use tern_sdk::ui::{self, Node};

use super::{App, Msg, web_screen::Wake};
use crate::runtime::hub::{Hub, role_of};
use crate::store::performance::{self, Usage, Work};

const HOUR_MS: i64 = 60 * 60 * 1_000;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub(crate) struct Request {
    period: u8,
    from: i64,
    until: i64,
    days: Vec<i64>,
}

impl Request {
    fn bounds(&self) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
        let width = self.until.checked_sub(self.from)?;
        if !matches!(self.period, 1 | 7 | 30)
            || !(1..=(31 * 24 + 1) * HOUR_MS).contains(&width)
            || self.days.len() != usize::from(self.period.min(7))
            || self.days.first().is_none_or(|&d| d < self.from)
            || self.days.last().is_none_or(|&d| d >= self.until)
            || !self.days.windows(2).all(|w| w[0] < w[1])
        {
            return None;
        }
        Some((DateTime::from_timestamp_millis(self.from)?, DateTime::from_timestamp_millis(self.until)?))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Action {
    Select(Request),
    Hide,
    Invalid,
}

impl Action {
    pub(super) fn read(value: Option<&Value>) -> Self {
        match value.filter(|v| !v.is_null()) {
            None => Self::Hide,
            Some(value) => match Request::deserialize(value) {
                Ok(request) if request.bounds().is_some() => Self::Select(request),
                _ => Self::Invalid,
            },
        }
    }
}

type WorkRows = BTreeMap<String, Work>;
type UsageRows = BTreeMap<String, Usage>;
type Outcome = Option<stoolap::Result<(WorkRows, Option<UsageRows>)>>;

struct Load {
    request: Request,
    revision: u64,
    stop: Arc<AtomicBool>,
    result: mpsc::Receiver<Outcome>,
}

impl Drop for Load {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

struct Saved {
    request: Request,
    revision: u64,
    work: WorkRows,
    usage: UsageRows,
    team: Value,
}

fn team_totals(work: &WorkRows, usage: &UsageRows) -> Value {
    let mut claims: Vec<_> = work.values().flat_map(|w| w.claims_ms.iter().copied()).collect();
    claims.sort_unstable();
    let (mut tokens, mut input, mut cached, mut billed, mut measured_tasks, mut billed_tasks) = (0u64, 0u64, 0u64, 0.0, 0u64, 0u64);
    for (name, u) in usage {
        let finished = work.get(name).map_or(0, |w| u64::from(w.finished));
        // known dollars over all its tasks would be too low a mean
        if let Some(usd) = u.reported_usd.filter(|_| !u.price_unknown) {
            billed += usd;
            billed_tasks += finished;
        }
        if let (Some(i), Some(o)) = (u.input, u.output) {
            tokens = tokens.saturating_add(i.saturating_add(o));
            input = input.saturating_add(i);
            cached = cached.saturating_add(u.cached.unwrap_or_default());
            measured_tasks += finished;
        }
    }
    let ratio = |x: f64, n| (n != 0).then_some(x / n as f64);
    json!({"merged": work.values().map(|w| u64::from(w.merged)).sum::<u64>(),
        "firstPass": work.values().map(|w| u64::from(w.first_pass)).sum::<u64>(), "medianMs": performance::median(&claims),
        "tokensPerTask": ratio(tokens as f64, measured_tasks), "cachedShare": ratio(cached as f64, input), "usdPerTask": ratio(billed, billed_tasks)})
}

#[derive(Default)]
pub(super) struct State {
    active: Option<Request>,
    attempted: Option<(Request, u64)>,
    running: Option<Load>,
    saved: BTreeMap<u8, Saved>,
    shown: Option<u8>,
    message: Option<&'static str>,
    seen_stop: u64,
}

impl State {
    fn cancel_load(&mut self) {
        if let Some(load) = &self.running {
            load.stop.store(true, Ordering::Release);
        }
        self.attempted = None;
    }

    pub(super) fn select(&mut self, action: Action) {
        if self.message.is_none() && matches!(&action, Action::Select(r) if Some(r) == self.active.as_ref()) {
            return;
        }
        self.cancel_load();
        self.active = None;
        self.message = None;
        match action {
            Action::Hide => {}
            Action::Invalid => self.message = Some("invalid"),
            Action::Select(request) => {
                if self.saved.get(&request.period).is_some_and(|s| s.request == request) {
                    self.shown = Some(request.period);
                }
                self.active = Some(request);
            }
        }
    }

    pub(super) fn close(&mut self) {
        self.cancel_load();
        self.active = None;
        self.saved.clear();
        self.shown = None;
        self.message = None;
    }

    fn take_result(&mut self) -> bool {
        let Some(load) = &self.running else { return false };
        let outcome = match load.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(stoolap::Error::internal("Performance worker ended"))),
        };
        let accept = !load.stop.load(Ordering::Acquire) && self.active.as_ref() == Some(&load.request);
        let Some(load) = self.running.take() else { return false };
        if !accept {
            return false;
        }
        match outcome {
            Some(Ok((work, usage))) => {
                let usage = usage.or_else(|| self.saved.remove(&load.request.period).map(|s| s.usage)).unwrap_or_default();
                let team = team_totals(&work, &usage);
                self.shown = Some(load.request.period);
                self.saved.insert(load.request.period, Saved { request: load.request.clone(), revision: load.revision, work, usage, team });
                self.message = None;
            }
            Some(Err(e)) => {
                crate::log!("collab: read Performance: {e}");
                self.message = Some("error");
            }
            None => self.message = Some("stopped"),
        }
        true
    }

    fn next(&self, revision: u64) -> Option<(&Request, bool)> {
        if self.running.is_some() || self.message == Some("stopped") {
            return None;
        }
        let request = self.active.as_ref()?;
        let saved = self.saved.get(&request.period).filter(|s| s.request == *request);
        if saved.is_some_and(|s| s.revision == revision) || self.attempted.as_ref().is_some_and(|(r, rev)| r == request && *rev == revision) {
            return None;
        }
        Some((request, saved.is_none()))
    }

    pub(super) fn tick(&mut self, open: bool, revision: u64, stop: u64, hub: &Arc<Hub>, person: &str, wake: &Wake) -> bool {
        let mut changed = false;
        if !open {
            self.close();
        }
        if self.seen_stop != stop {
            self.seen_stop = stop;
            if self.active.is_some() {
                self.cancel_load();
                self.message = Some("stopped");
                changed = true;
            }
        }
        changed |= self.take_result();
        if let Some((request, full)) = self.next(revision) {
            let request = request.clone();
            self.message = None;
            self.attempted = Some((request.clone(), revision));
            match spawn(request, revision, full, hub.clone(), person.to_owned(), wake.clone()) {
                Ok(load) => self.running = Some(load),
                Err(e) => {
                    crate::log!("collab: start Performance worker: {e}");
                    self.message = Some("error");
                }
            }
            changed = true;
        }
        changed
    }

    pub(super) fn node(&self, app: &App) -> Node<Msg> {
        let saved = self.shown.filter(|_| self.active.is_some() || self.message.is_some()).and_then(|period| self.saved.get(&period));
        let request = self.active.as_ref().or(saved.map(|s| &s.request));
        let mut rows = Vec::new();
        if let Some(s) = saved {
            let roles = app.hub.roles();
            for name in s.work.keys().chain(s.usage.keys().filter(|name| !s.work.contains_key(*name))) {
                let work = s.work.get(name);
                let usage = s.usage.get(name);
                rows.push(json!({"name": name, "role": role_of(&roles, name).map(|r| r.name()), "mark": app.member_mark(name),
                    "left": !app.agents.iter().any(|a| !a.removed && a.name == *name), "work": work, "usage": usage}));
            }
        }
        let loading = self.running.as_ref().is_some_and(|load| Some(&load.request) == self.active.as_ref() && !load.stop.load(Ordering::Acquire));
        let state = self.message.unwrap_or_else(|| {
            if self.active.is_none() {
                "idle"
            } else if loading || saved.is_none_or(|s| Some(&s.request) != self.active.as_ref()) {
                "loading"
            } else {
                "ready"
            }
        });
        ui::col()
            .key("performance")
            .prop(
                "performance",
                json!({
                    "period": request.map(|r| r.period), "from": request.map(|r| r.from), "until": request.map(|r| r.until),
                    "dataFrom": saved.map(|s| s.request.from), "dataUntil": saved.map(|s| s.request.until),
                    "state": state, "team": saved.map(|s| &s.team), "members": rows,
                }),
            )
            .into()
    }
}

fn spawn(request: Request, revision: u64, full: bool, hub: Arc<Hub>, person: String, wake: Wake) -> std::io::Result<Load> {
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = stop.clone();
    let req = request.clone();
    let (tx, result) = mpsc::sync_channel(1);
    crate::platform::log::spawn(std::thread::Builder::new().name("web-performance".into()), move || {
        let stopped = || worker_stop.load(Ordering::Acquire) || hub.is_stopping();
        let outcome = (|| {
            let (from, until) = req.bounds()?;
            let db = hub.read_until(stopped, crate::store::Session::database)?;
            let result = performance::work(&db, from, until, &req.days, &person, stopped).and_then(|work| {
                let usage = if full && !stopped() { Some(performance::usage(&db, from, until, stopped)?) } else { None };
                Ok((work, usage))
            });
            (!stopped()).then_some(result)
        })();
        if tx.send(outcome).is_ok() {
            wake();
        }
    })?;
    Ok(Load { request, revision, stop, result })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(from: i64) -> Request {
        Request { period: 1, from, until: from + 25 * HOUR_MS, days: vec![from] }
    }

    fn period(days: u8) -> Request {
        let day = 24 * HOUR_MS;
        Request { period: days, from: -i64::from(days) * day, until: 0, days: (1..=days.min(7)).rev().map(|d| -i64::from(d) * day).collect() }
    }

    fn start(state: &mut State, revision: u64, full: bool) -> mpsc::SyncSender<Outcome> {
        let (request, got_full) = state.next(revision).expect("one load is due");
        assert_eq!(got_full, full);
        let request = request.clone();
        let (send, result) = mpsc::sync_channel(1);
        state.attempted = Some((request.clone(), revision));
        state.running = Some(Load { request, revision, stop: Default::default(), result });
        send
    }

    fn finish(send: mpsc::SyncSender<Outcome>, full: bool) {
        send.send(Some(Ok((WorkRows::new(), full.then(UsageRows::new))))).unwrap();
    }

    #[test]
    fn web_performance_team_divides_by_finishes_with_the_matching_usage() {
        let work = WorkRows::from([
            ("cedar".into(), Work { merged: 1, first_pass: 1, finished: 2, ..Work::default() }),
            ("finch".into(), Work { finished: 1, ..Work::default() }),
            ("birch".into(), Work { finished: 5, ..Work::default() }),
        ]);
        let usage = UsageRows::from([
            ("cedar".into(), Usage { input: Some(24), output: Some(6), reported_usd: Some(4.0), ..Usage::default() }),
            ("finch".into(), Usage { reported_usd: Some(5.0), ..Usage::default() }),
        ]);
        let team = team_totals(&work, &usage);
        assert_eq!(team["merged"], 1);
        assert_eq!(team["firstPass"], 1);
        assert_eq!(team["tokensPerTask"], 15.0);
        assert_eq!(team["usdPerTask"], 3.0);
        // finch's known $5.00 is not all it spent: its dollars and task leave the mean
        let mut partly = usage;
        partly.get_mut("finch").unwrap().price_unknown = true;
        assert_eq!(team_totals(&work, &partly)["usdPerTask"], 2.0);
        assert_eq!(serde_json::to_value(&partly["finch"]).unwrap()["priceUnknown"], true);
        assert!(serde_json::to_value(&partly["cedar"]).unwrap().get("priceUnknown").is_none());
        let usage = partly;
        let empty = team_totals(&WorkRows::new(), &usage);
        assert!(empty["tokensPerTask"].is_null());
        assert!(empty["usdPerTask"].is_null());
    }

    #[test]
    fn web_performance_a_burst_queues_one_work_refresh_without_reloading_usage() {
        let mut s = State::default();
        s.select(Action::Select(day(0)));
        let first = start(&mut s, 1, true);
        for revision in 2..=6 {
            assert!(s.next(revision).is_none());
        }
        finish(first, true);
        assert!(s.take_result());
        let second = start(&mut s, 6, false);
        finish(second, false);
        assert!(s.take_result());
        assert!(s.next(6).is_none());
        s.select(Action::Hide);
        assert!(s.next(7).is_none());
        s.select(Action::Select(day(0)));
        assert!(!s.next(7).unwrap().1, "the same period kept its usage");
    }

    #[test]
    fn web_performance_returns_to_a_cached_period_before_the_other_load_exits() {
        let app = App::offline(&["cedar"]);
        let mut s = State::default();
        s.select(Action::Select(period(7)));
        finish(start(&mut s, 1, true), true);
        assert!(s.take_result());

        s.select(Action::Select(period(30)));
        let other = start(&mut s, 1, true);
        assert_eq!(s.node(&app).props()["performance"]["state"], "loading");
        s.select(Action::Select(period(7)));
        assert_eq!(s.node(&app).props()["performance"]["state"], "ready");
        assert_eq!(s.node(&app).props()["performance"]["period"], 7);

        finish(other, true);
        assert!(!s.take_result());
        assert!(s.next(1).is_none());
        assert_eq!(s.node(&app).props()["performance"]["state"], "ready");
    }

    #[test]
    fn web_performance_task_close_notices_refresh_only_open_work() {
        let mut app = App::offline(&["cedar"]);
        let mut s = State::default();
        s.select(Action::Select(day(0)));
        finish(start(&mut s, 1, true), true);
        assert!(s.take_result());

        for (id, step, body) in [
            (2, "drop.drop", "Task changed"),
            (3, "drop.reopen", "Task changed"),
            (4, "drop.give", "Task changed"),
            (5, "done.alone", "Finished without a reviewer"),
            (6, "check.alone", crate::store::NO_COMMIT_CHECK_END),
        ] {
            app.posted(crate::runtime::hub::Posted {
                id,
                author: "collab".into(),
                kind: "drop".into(),
                body: body.into(),
                mentions: vec![],
                about: crate::store::About::of("cedar", Some(1), Some(step)),
            });
            let revision = app.surface.performance_revision;
            assert_eq!(revision, id as u64);
            assert!(!s.next(revision).unwrap().1);
            finish(start(&mut s, revision, false), false);
            assert!(s.take_result());
        }
        s.close();
        assert!(s.next(7).is_none());
    }

    #[test]
    fn web_performance_close_period_change_and_stop_discard_an_inflight_result() {
        let app = App::offline(&["cedar"]);
        let wake: Wake = Arc::new(|| ());
        let mut s = State::default();
        s.select(Action::Select(day(0)));
        let first = start(&mut s, 1, true);
        s.select(Action::Select(day(HOUR_MS)));
        finish(first, true);
        assert!(!s.take_result());
        assert!(s.saved.is_empty());
        assert_eq!(s.next(1).unwrap().0.from, HOUR_MS);

        let second = start(&mut s, 1, true);
        s.close();
        finish(second, true);
        assert!(!s.tick(false, 1, 0, &app.hub, &app.opts.human, &wake));
        assert!(s.next(1).is_none());

        s.select(Action::Select(day(HOUR_MS)));
        let third = start(&mut s, 1, true);
        assert!(s.tick(true, 1, 1, &app.hub, &app.opts.human, &wake));
        assert_eq!(s.message, Some("stopped"));
        assert_eq!(s.node(&app).props()["performance"]["from"], HOUR_MS);
        finish(third, true);
        assert!(!s.tick(true, 2, 1, &app.hub, &app.opts.human, &wake));
        assert!(s.saved.is_empty());
        assert!(s.next(2).is_none());
    }

    #[test]
    fn web_performance_validates_the_range_and_leaves_tern_unchanged() {
        use crate::app::Panel;
        let mut app = App::offline(&["cedar"]);
        app.panel = Some((Panel::Spend, 0));
        let now = std::time::Instant::now();
        let before = app.view_for_tern(None, now).regions()[2].unwrap().to_json();
        let payload = json!({"period": 1, "from": 0, "until": 25 * HOUR_MS, "days": [0]});
        let action = Action::read(Some(&payload));
        assert_eq!(action, Action::Select(day(0)));
        let invalid = json!({"period": 30, "from": 0, "until": 32 * 24 * HOUR_MS, "days": [0,1,2,3,4,5,6]});
        assert_eq!(Action::read(Some(&invalid)), Action::Invalid);
        assert_eq!(Action::read(Some(&Value::Null)), Action::Hide);
        app.surface.browser = true;
        app.on_msg(Msg::WebPerformance(action));
        let web = app.view_for_web(None, now, &[]).regions()[2].unwrap().to_json();
        assert!(web.to_string().contains("\"state\":\"loading\""));
        app.surface.browser = false;
        assert_eq!(app.view_for_tern(None, now).regions()[2].unwrap().to_json(), before);
    }

    #[test]
    fn web_performance_worker_sends_a_ready_result_with_members_that_left() {
        let app = App::offline(&["cedar"]);
        app.hub.write(|s| {
            for (id, name) in [(1_i64, "cedar"), (2, "gone")] {
                s.database()
                    .execute(
                        "INSERT INTO messages (id,kind,author,body,at,task,step,actor)
                    VALUES ($1,'merge','collab','',$2,$1,'merge.ok',$3)",
                        (id, DateTime::<Utc>::UNIX_EPOCH, name),
                    )
                    .unwrap();
            }
        });
        let (send, recv) = mpsc::sync_channel(1);
        let wake: Wake = Arc::new(move || {
            let _ = send.try_send(());
        });
        let mut s = State::default();
        s.select(Action::Select(day(0)));
        assert!(s.tick(true, 2, 0, &app.hub, &app.opts.human, &wake));
        recv.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
        assert!(s.tick(true, 2, 0, &app.hub, &app.opts.human, &wake));
        let node = s.node(&app);
        let payload = &node.props()["performance"];
        assert_eq!(payload["state"], "ready");
        assert_eq!(payload["team"]["merged"], 2);
        assert_eq!(payload["members"][0]["left"], false);
        assert_eq!(payload["members"][1]["left"], true);
        assert!(payload["members"][1]["usage"].is_null());
    }
}
