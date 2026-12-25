//! One notice when every member has finished its turn.

use super::*;

type Turns = std::sync::Arc<std::sync::Mutex<Vec<Option<String>>>>;

struct Group {
    app: App,
    turns: Turns,
    rx: mpsc::Receiver<Ev>,
}

impl Group {
    /// alice, the advisor, and bob: both work.
    fn working() -> Self {
        let mut app = App::offline(&["alice", "bob"]);
        app.tern = true;
        app.hub.set_person(&app.opts.human);
        app.hub.set_role("alice", Some(Role::Advisor));
        let turns = Turns::default();
        for name in ["alice", "bob"] {
            app.events.context_auto.insert(name.into());
        }
        for a in &mut app.agents {
            a.run_on(Box::new(Suggests(turns.clone())));
            a.status = Status::Working;
            a.begin_turn();
        }
        let (tx, rx) = mpsc::channel();
        app.tx = Some(tx);
        Self { app, turns, rx }
    }

    fn end(&mut self, i: usize) {
        self.fail(i, "", Never);
    }

    /// Member `i`'s turn ends, with `error` if it failed.
    fn fail(&mut self, i: usize, error: &str, retry: member_types::TurnRetry) {
        self.app.handle(Ev::Agent(i, AgentEvent::TurnEnd { is_error: !error.is_empty(), cost: None, window: 0, error: error.into(), retry }));
        self.app.prepare_report();
    }

    fn finish_task(&self, id: i64) {
        self.app.hub.write(|s| {
            s.add_task(id, "A task", "alice", None, None).unwrap();
            assert!(s.claim(id, "bob", &mut String::new()).unwrap().is_none());
            assert!(s.done(id, "bob", None, None, &mut String::new()).unwrap().is_none());
        });
    }

    fn tick(&mut self, now: Instant) -> (Option<Duration>, Option<String>) {
        self.app.idle_tick(now, true)
    }

    /// The notice after the group stayed idle; none if it is not idle.
    fn notice(&mut self) -> Option<String> {
        let now = Instant::now();
        let (left, text) = self.tick(now);
        assert_eq!(text, None, "told before the group settled");
        let left = left?;
        let text = self.tick(now + left).1;
        assert_eq!(self.tick(now + left * 10), (None, None), "told twice");
        text
    }
}

#[test]
fn the_last_turn_s_end_gives_one_notice_after_the_group_settled() {
    let mut group = Group::working();
    group.end(0);
    assert_eq!(group.notice(), None, "bob still works");
    group.end(1);
    let start = Instant::now();
    let left = group.tick(start).0.unwrap();
    assert_eq!(left, Duration::from_secs(5));
    let most = left - Duration::from_millis(1);
    assert_eq!(group.tick(start + most), (Some(left - most), None));

    // a wake inside the wait: the same stretch goes on
    group.app.tell(1, 0, "One more thing".into());
    assert!(group.app.agents[1].status == Status::Working);
    assert_eq!(group.tick(start + left), (None, None));
    group.end(1);
    assert_eq!(group.notice().as_deref(), Some("All members are idle"));
    assert_eq!(group.notice(), None);
    group.app.tell(1, 0, "The next stretch".into());
    group.end(1);
    assert_eq!(group.notice().as_deref(), Some("All members are idle"));
}

/// A turn that starts and ends within one batch of events is work too.
#[test]
fn a_turn_between_two_ticks_starts_the_wait_again() {
    let mut group = Group::working();
    group.end(0);
    group.end(1);
    let start = Instant::now();
    let left = group.tick(start).0.unwrap();
    group.app.tell(1, 0, "Short".into());
    group.end(1);
    assert_eq!(group.tick(start + left), (Some(left), None));
}

#[test]
fn the_text_counts_the_tasks_and_names_a_clear_board() {
    let mut group = Group::working();
    // no advisor: no report turn
    group.app.hub.set_role("alice", Some(Role::Writer));
    group.end(0);
    group.finish_task(1);
    group.finish_task(2);
    group.end(1);
    assert_eq!(group.notice().as_deref(), Some("All work finished · 2 tasks"));

    group.app.hub.write(|s| s.add_task(9, "Open", "alice", None, None)).unwrap();
    // its wake is not what this test is about
    group.app.hub.stop_idle_tasks(&["all".into()]);
    group.app.tell(1, 0, "Go on".into());
    group.finish_task(3);
    group.end(1);
    assert_eq!(group.notice().as_deref(), Some("All members are idle · 1 task finished"));
    group.app.tell(1, 0, "Go on".into());
    group.end(1);
    assert_eq!(group.notice().as_deref(), Some("All members are idle"));
}

#[test]
fn the_advisor_s_report_belongs_to_the_same_stretch() {
    let mut group = Group::working();
    group.end(0);
    group.finish_task(1);
    group.app.hub.report_changed();
    group.end(1);
    assert_eq!(group.notice(), None, "the report is prepared");
    let wake = group.rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(wake, Ev::Report(_)));
    group.app.handle(wake);
    assert_eq!(group.turns.lock().unwrap().len(), 1);
    assert_eq!(group.notice(), None, "the advisor reports");
    group.end(0);
    assert_eq!(group.notice().as_deref(), Some("All work finished · 1 task"));
}

#[test]
fn a_check_and_a_queued_wake_hold_the_notice_but_not_a_background_job() {
    let mut group = Group::working();
    group.end(0);
    group.app.agents[1].jobs.push(member_types::Job::new("job".into(), "Serve".into()));
    group.end(1);
    group.app.hub.check_start(1, "abcd");
    assert_eq!(group.notice(), None);
    assert!(group.app.hub.check_end(1, "abcd"));
    group.app.agents[1].queue.push((0, "waits".into()));
    assert_eq!(group.notice(), None);
    // collab sends nothing to a member at its usage limit
    group.app.agents[1].limited = true;
    assert_eq!(group.notice().as_deref(), Some("All members are idle"));
}

#[test]
fn a_failed_turn_that_is_tried_again_soon_is_not_over() {
    let mut group = Group::working();
    group.end(0);
    group.fail(1, "API Error: 529 Overloaded", ProviderText);
    let now = Instant::now();
    assert_eq!(group.tick(now), (None, None));
    assert!(group.tick(now + Duration::from_secs(61)).0.is_some(), "the retry did not come");

    // the wait for a usage limit is long, and its next failure is no news
    let mut group = Group::working();
    group.end(0);
    group.fail(1, "You've hit your limit", ProviderText);
    assert_eq!(group.notice().as_deref(), Some("All members are idle"));
    group.app.agents[1].status = Status::Working;
    group.fail(1, "You've hit your limit", ProviderText);
    assert_eq!(group.notice(), None);

    // nobody tries this one again
    let mut group = Group::working();
    group.end(0);
    group.fail(1, "Bad request", Never);
    assert_eq!(group.notice().as_deref(), Some("All members are idle"));
}

#[test]
fn no_notice_while_paused_stopped_closing_or_before_any_work() {
    let mut fresh = Group::working();
    for a in &mut fresh.app.agents {
        a.status = Status::Idle;
    }
    assert_eq!(fresh.notice(), None, "no turn ended");

    let ended = || {
        let mut group = Group::working();
        group.end(0);
        group.end(1);
        let now = Instant::now();
        let left = group.tick(now).0.unwrap();
        (group, now + left)
    };
    let (mut group, due) = ended();
    group.app.paused = true;
    assert_eq!(group.tick(due), (None, None));
    group.app.paused = false;
    assert_eq!(group.tick(due), (None, None), "told after /resume");

    let (mut group, due) = ended();
    group.app.stop_named(&["all".into()]);
    assert_eq!(group.tick(due), (None, None));

    let (mut group, due) = ended();
    group.app.quit = true;
    assert_eq!(group.tick(due), (None, None));

    // a window that takes the group's place holds it back
    let (mut group, due) = ended();
    group.app.close_screen.confirming = true;
    assert_eq!(group.tick(due), (None, None));
    group.app.close_screen.confirming = false;
    assert_eq!(group.notice().as_deref(), Some("All members are idle"));

    // no Tern and no page: the next one that connects hears nothing old
    let (mut group, due) = ended();
    assert_eq!(group.app.idle_tick(due, false), (None, None));
    assert_eq!(group.tick(due), (None, None));

    // a stopped turn is the person's own act
    let mut group = Group::working();
    group.app.stop_named(&["all".into()]);
    group.end(0);
    group.end(1);
    assert_eq!(group.notice(), None);
}

#[test]
fn a_compaction_is_no_work() {
    let mut group = Group::working();
    group.end(0);
    group.end(1);
    assert!(group.notice().is_some());
    group.app.agents[1].status = Status::Working;
    group.app.agents[1].compacting = true;
    group.end(1);
    assert_eq!(group.notice(), None);
}
