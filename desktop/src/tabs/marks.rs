use collab::app::{WaitKind, Waiting};
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Dot {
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
        } else if !self.waiting.is_empty() {
            Some(Dot::Waiting)
        } else if self.finished {
            Some(Dot::Finished)
        } else {
            self.working.then_some(Dot::Working)
        }
    }

    pub fn local(&mut self, back: bool, working: bool, waiting: &[Waiting]) {
        let key = |item: &Waiting| (item.kind, item.key);
        if back && waiting.iter().any(|item| !self.waiting.contains(&key(item))) {
            self.arrive();
        }
        self.working = working;
        self.waiting.clear();
        self.waiting.extend(waiting.iter().map(key));
    }

    pub fn finish(&mut self, back: bool) {
        if back && !std::mem::replace(&mut self.finished, true) && self.waiting.is_empty() {
            self.arrive();
        }
    }

    pub fn remote(&mut self, back: bool) {
        if back && !self.lost && !std::mem::replace(&mut self.notice, true) {
            self.arrive();
        }
    }

    pub fn disconnect(&mut self) {
        self.lost = true;
    }

    pub fn open(&mut self) {
        self.finished = false;
        self.notice = false;
    }

    pub fn reset(&mut self) {
        self.working = false;
        self.waiting.clear();
        self.open();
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
        marks.local(false, true, &[]);
        assert_eq!(marks.dot(), Some(Dot::Working));
        marks.finish(false);
        assert_eq!(marks.dot(), Some(Dot::Working));
        marks.local(true, true, &[question(WaitKind::Question, 1)]);
        assert_eq!((marks.dot(), marks.arrival), (Some(Dot::Waiting), 1));
        marks.finish(true);
        assert_eq!((marks.dot(), marks.arrival), (Some(Dot::Waiting), 1));
        marks.local(true, true, &[question(WaitKind::Question, 1)]);
        assert_eq!(marks.arrival, 1, "a new status with the same question is not an arrival");
        marks.local(true, true, &[question(WaitKind::Poll, 1)]);
        assert_eq!(marks.arrival, 2, "a new kind with the same key and count is an arrival");
        marks.local(true, true, &[question(WaitKind::Poll, 2)]);
        assert_eq!(marks.arrival, 3, "a new key with the same kind and count is an arrival");
        marks.local(true, true, &[]);
        assert_eq!((marks.dot(), marks.arrival), (Some(Dot::Finished), 3));
        marks.open();
        assert_eq!(marks.dot(), Some(Dot::Working));
        marks.finish(true);
        assert_eq!((marks.dot(), marks.arrival), (Some(Dot::Finished), 4));
        marks.reset();
        assert_eq!((marks.dot(), marks.arrival), (None, 4));
    }

    #[test]
    fn remote_notice_is_unread_once_and_lost_wins() {
        let mut marks = Marks::default();
        marks.remote(false);
        assert_eq!((marks.dot(), marks.arrival), (None, 0));
        marks.remote(true);
        marks.remote(true);
        assert_eq!((marks.dot(), marks.arrival), (Some(Dot::Notice), 1));
        marks.open();
        assert_eq!(marks.dot(), None);
        marks.remote(true);
        assert_eq!((marks.dot(), marks.arrival), (Some(Dot::Notice), 2));
        marks.disconnect();
        marks.remote(true);
        marks.open();
        assert_eq!((marks.dot(), marks.arrival), (Some(Dot::Lost), 2));
    }
}
