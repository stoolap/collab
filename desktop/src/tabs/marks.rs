use collab::app::{FailedMember, WaitKind, Waiting};
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Dot {
    Failed,
    Waiting,
    Finished,
    Working,
    Notice,
    Lost,
}

#[derive(Default)]
pub(super) struct Marks {
    working: bool,
    waiting: Vec<(WaitKind, i64)>,
    remote_waiting: bool,
    pub failed_members: Vec<String>,
    // Entry serials increase within a worker run. Reset when the worker ends.
    last_failure: Option<u64>,
    finished: bool,
    notice: bool,
    lost: bool,
    // A row redraw does not replay a news event. Only a new arrival changes this number.
    pub arrival: u32,
}

impl Marks {
    pub fn dot(&self) -> Option<Dot> {
        if self.lost {
            Some(Dot::Lost)
        } else if self.notice {
            Some(Dot::Notice)
        } else if !self.failed_members.is_empty() {
            Some(Dot::Failed)
        } else if self.remote_waiting || !self.waiting.is_empty() {
            Some(Dot::Waiting)
        } else if self.finished {
            Some(Dot::Finished)
        } else {
            self.working.then_some(Dot::Working)
        }
    }

    pub fn local(&mut self, back: bool, working: bool, waiting: &[Waiting], failures: &[FailedMember]) -> bool {
        let before = (self.dot(), self.arrival);
        let key = |item: &Waiting| (item.kind, item.key);
        let newest = failures.iter().map(|f| f.serial).max();
        let new_failure = newest > self.last_failure;
        if new_failure {
            self.last_failure = newest;
        }
        if back && (new_failure || (failures.is_empty() && self.failed_members.is_empty() && waiting.iter().any(|item| !self.waiting.contains(&key(item))))) {
            self.arrive();
        }
        let names_changed = self.failed_members.iter().ne(failures.iter().map(|f| &f.member));
        if names_changed {
            self.failed_members.clear();
            self.failed_members.extend(failures.iter().map(|f| f.member.clone()));
        }
        self.working = working;
        self.waiting.clear();
        self.waiting.extend(waiting.iter().map(key));
        names_changed || before != (self.dot(), self.arrival)
    }

    pub fn finish(&mut self, back: bool) -> bool {
        let arrival = back && !std::mem::replace(&mut self.finished, true) && self.waiting.is_empty() && self.failed_members.is_empty();
        if arrival {
            self.arrive();
        }
        arrival
    }

    pub fn notify(&mut self, back: bool) -> bool {
        let arrival = back && !self.lost && !std::mem::replace(&mut self.notice, true);
        if arrival {
            self.arrive();
        }
        arrival
    }

    /// Every member finished its turn: a mark that asks for more stays.
    pub fn idle(&mut self, back: bool) -> bool {
        matches!(self.dot(), None | Some(Dot::Working)) && self.notify(back)
    }

    pub fn remote_working(&mut self, on: bool) -> bool {
        let before = self.dot();
        self.working = on && !self.lost;
        before != self.dot()
    }

    pub fn remote_waiting(&mut self, on: bool) -> bool {
        let before = self.dot();
        self.remote_waiting = on && !self.lost;
        before != self.dot()
    }

    pub fn is_lost(&self) -> bool {
        self.lost
    }

    pub fn disconnect(&mut self) -> bool {
        self.working = false;
        self.remote_waiting = false;
        !std::mem::replace(&mut self.lost, true)
    }

    pub fn open(&mut self) {
        self.finished = false;
        self.notice = false;
    }

    pub fn reset(&mut self) -> bool {
        let before = self.dot();
        self.working = false;
        self.waiting.clear();
        self.remote_waiting = false;
        self.failed_members.clear();
        self.last_failure = None;
        self.open();
        before != self.dot()
    }

    fn arrive(&mut self) {
        self.arrival = self.arrival.wrapping_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_outweighs_a_kept_finish_which_outweighs_work() {
        let mut marks = Marks::default();
        let question = |kind, key| Waiting { kind, key, member: String::new(), text: String::new() };
        marks.local(false, true, &[], &[]);
        assert_eq!(marks.dot(), Some(Dot::Working));
        marks.finish(false);
        assert_eq!(marks.dot(), Some(Dot::Working));
        marks.local(true, true, &[question(WaitKind::Question, 1)], &[]);
        assert_eq!((marks.dot(), marks.arrival), (Some(Dot::Waiting), 1));
        marks.finish(true);
        assert_eq!((marks.dot(), marks.arrival), (Some(Dot::Waiting), 1));
        marks.local(true, true, &[question(WaitKind::Question, 1)], &[]);
        assert_eq!(marks.arrival, 1, "a new status with the same question is not an arrival");
        marks.local(true, true, &[question(WaitKind::Poll, 1)], &[]);
        assert_eq!(marks.arrival, 2, "a new kind with the same key and count is an arrival");
        marks.local(true, true, &[question(WaitKind::Poll, 2)], &[]);
        assert_eq!(marks.arrival, 3, "a new key with the same kind and count is an arrival");
        marks.local(true, true, &[], &[]);
        assert_eq!((marks.dot(), marks.arrival), (Some(Dot::Finished), 3));
        marks.open();
        assert_eq!(marks.dot(), Some(Dot::Working));
        marks.finish(true);
        assert_eq!((marks.dot(), marks.arrival), (Some(Dot::Finished), 4));
        marks.reset();
        assert_eq!((marks.dot(), marks.arrival), (None, 4));
    }

    #[test]
    fn failures_win_and_only_new_serials_arrive() {
        let mut marks = Marks::default();
        let fail = |serial, member: &str| FailedMember { serial, member: member.into() };
        let waiting = |key| [Waiting { kind: WaitKind::Question, key, member: "ada".into(), text: String::new() }];
        marks.finish(true);
        marks.local(true, true, &waiting(1), &[]);
        assert_eq!((marks.dot(), marks.arrival), (Some(Dot::Waiting), 2));
        let first = [fail(0, "ada"), fail(1, "bea")];
        marks.local(true, true, &waiting(1), &first);
        assert_eq!((marks.dot(), marks.arrival), (Some(Dot::Failed), 3), "two failures in one snapshot, one arrival");
        marks.local(true, true, &waiting(2), &first);
        assert_eq!(marks.arrival, 3, "a wait behind a failure does not play red");
        marks.open();
        assert_eq!(marks.dot(), Some(Dot::Failed), "opening the tab does not read My messages");
        marks.finish(true);
        assert_eq!(marks.arrival, 3, "a finish behind a failure does not play red");
        marks.local(true, true, &waiting(2), &[fail(2, "ada"), first[1].clone()]);
        assert_eq!(marks.arrival, 4, "the same member can fail again");
        marks.local(true, true, &waiting(2), &[fail(2, "ada"), first[1].clone(), fail(3, "cam")]);
        assert_eq!(marks.arrival, 5, "a new member can fail while the mark is red");
        assert!(marks.local(true, true, &waiting(2), &[fail(3, "cam")]), "the visible names changed");
        assert_eq!(marks.arrival, 5, "reading one failure does not play the effect again");
        marks.local(true, true, &waiting(3), &[]);
        assert_eq!((marks.dot(), marks.arrival), (Some(Dot::Waiting), 5));
        marks.local(true, true, &[], &[]);
        assert_eq!((marks.dot(), marks.arrival), (Some(Dot::Finished), 5));
        marks.open();
        assert_eq!(marks.dot(), Some(Dot::Working));
        marks.local(false, false, &[], &[fail(4, "dan")]);
        marks.local(true, false, &[], &[fail(4, "dan")]);
        assert_eq!(marks.arrival, 5, "a failure in front cannot arrive later");
        marks.local(true, false, &[], &[]);
        marks.local(true, false, &[], &[fail(4, "dan")]);
        assert_eq!(marks.arrival, 5, "a previously filtered failure cannot arrive again");
        marks.reset();
        marks.local(true, false, &[], &first[..1]);
        assert_eq!((marks.dot(), marks.arrival), (Some(Dot::Failed), 6), "a new worker starts at serial zero again");
    }

    #[test]
    fn remote_notice_is_unread_once_and_lost_wins() {
        let mut marks = Marks::default();
        marks.notify(false);
        assert_eq!((marks.dot(), marks.arrival), (None, 0));
        marks.notify(true);
        marks.notify(true);
        assert_eq!((marks.dot(), marks.arrival), (Some(Dot::Notice), 1));
        marks.open();
        assert_eq!(marks.dot(), None);
        marks.notify(true);
        assert_eq!((marks.dot(), marks.arrival), (Some(Dot::Notice), 2));
        marks.disconnect();
        marks.notify(true);
        marks.open();
        assert_eq!((marks.dot(), marks.arrival), (Some(Dot::Lost), 2));
    }

    #[test]
    fn idle_members_mark_the_tab_only_when_nothing_else_does() {
        let mut marks = Marks::default();
        assert!(!marks.idle(false));
        marks.local(true, true, &[], &[]);
        assert!(marks.idle(true));
        assert_eq!((marks.dot(), marks.arrival), (Some(Dot::Notice), 1));
        marks.open();
        marks.finish(true);
        assert!(!marks.idle(true));
        assert_eq!((marks.dot(), marks.arrival), (Some(Dot::Finished), 2));
        marks.local(true, false, &[], &[FailedMember { serial: 1, member: "ada".into() }]);
        assert!(!marks.idle(true));
        assert_eq!(marks.dot(), Some(Dot::Failed));
    }

    #[test]
    fn remote_working_neither_arrives_nor_hides_a_higher_mark() {
        let mut marks = Marks::default();
        assert!(marks.remote_working(true));
        assert!(!marks.remote_working(true));
        assert_eq!((marks.dot(), marks.arrival), (Some(Dot::Working), 0));
        assert!(marks.remote_working(false));
        assert!(!marks.remote_working(false));
        assert_eq!(marks.dot(), None);

        let waiting = Waiting { kind: WaitKind::Question, key: 1, member: String::new(), text: String::new() };
        let fail = FailedMember { serial: 1, member: "member".into() };
        marks.finish(true);
        assert!(!marks.remote_working(true));
        assert_eq!(marks.dot(), Some(Dot::Finished));
        marks.local(false, false, &[waiting], &[]);
        assert!(!marks.remote_working(true));
        assert_eq!(marks.dot(), Some(Dot::Waiting));
        marks.local(false, false, &[], &[fail]);
        assert!(!marks.remote_working(true));
        assert_eq!(marks.dot(), Some(Dot::Failed));
        assert!(marks.notify(true));
        assert!(!marks.remote_working(false));
        assert!(!marks.remote_working(true));
        assert_eq!(marks.dot(), Some(Dot::Notice));
        assert!(marks.disconnect());
        assert!(!marks.remote_working(true));
        assert!(!marks.working);
        assert_eq!(marks.dot(), Some(Dot::Lost));
    }

    #[test]
    fn remote_waiting_never_arrives_and_lost_outweighs_notice_and_waiting() {
        let mut marks = Marks::default();
        assert!(marks.remote_waiting(true));
        assert_eq!((marks.dot(), marks.arrival), (Some(Dot::Waiting), 0));
        assert!(!marks.remote_waiting(true));
        assert!(marks.notify(true));
        assert_eq!((marks.dot(), marks.arrival), (Some(Dot::Notice), 1));
        marks.open();
        assert_eq!(marks.dot(), Some(Dot::Waiting));
        marks.disconnect();
        assert!(!marks.remote_waiting(true) && !marks.remote_waiting);
        assert_eq!((marks.dot(), marks.arrival), (Some(Dot::Lost), 1));
    }
}
