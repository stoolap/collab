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

use super::*;
use crate::store::questions::{self, Answer, Question};

pub(crate) enum Ask {
    Sent(i64),
    Pending(i64),
    Stopped,
}

pub(crate) struct QuestionCall {
    hub: Arc<Hub>,
    pub(crate) stop: Arc<AtomicBool>,
}

/// A wake with one or more saved question outcomes. Sending it to a worker
/// is not delivery. Only that worker knows when a transport write begins.
pub struct QuestionWake {
    call: QuestionCall,
    ids: Vec<i64>,
}

impl QuestionWake {
    pub(crate) fn new(hub: &Arc<Hub>, member: &str, ids: Vec<i64>) -> Self {
        Self { call: hub.question_call(member), ids }
    }

    fn stopped(&self) -> bool {
        self.call.stop.load(Ordering::Acquire)
    }

    pub(crate) fn write_local(&self, write: impl FnOnce() -> std::io::Result<()>) -> std::io::Result<()> {
        if !self.begin().map_err(std::io::Error::other)? {
            return Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "question wake was cancelled"));
        }
        write()?;
        self.written().map_err(std::io::Error::other)
    }

    pub(crate) fn begin(&self) -> stoolap::Result<bool> {
        let hub = &self.call.hub;
        let Some(st) = hub.lock_until(&hub.state, || self.stopped()) else { return Ok(false) };
        if self.stopped() || hub.is_stopping() {
            return Ok(false);
        }
        st.session.question_write_begin(&self.ids)
    }

    pub(crate) fn written(&self) -> stoolap::Result<()> {
        let hub = &self.call.hub;
        let Some(st) = hub.lock_until(&hub.state, || false) else { return Ok(()) };
        st.session.question_write_done(&self.ids)
    }

    /// Keeps the wake's user `item` in conversation `session`, the
    /// background jobs `told` as taken by it, and the read position of
    /// `read`, the ordinary news it carries, in the same transaction.
    /// False: an answer was kept or cancelled before, or `stop` or the
    /// wake's cancel came first; `read` is then unread again.
    pub(crate) fn keep_native(
        &self,
        session: &str,
        item: &serde_json::value::RawValue,
        told: &[&str],
        read: Option<ReadMark>,
        stop: impl Fn() -> bool,
    ) -> stoolap::Result<bool> {
        let hub = &self.call.hub;
        let stopped = || self.stopped() || stop();
        let Some(mut st) = hub.marks_until(stopped) else { return Ok(false) };
        if stopped() || hub.is_stopping() {
            return Ok(false);
        }
        let st = &mut *st;
        let Some(r) = &read else { return st.session.keep_question_wake(session, item, told, &self.ids, None) };
        let s = &mut st.agents[r.slot];
        let to = r.current(s);
        // not kept: `read`, an argument, drops after the lock and sets the
        // position back
        if !st.session.keep_question_wake(session, item, told, &self.ids, to.map(|to| (s.name.as_str(), to)))? {
            return Ok(false);
        }
        if let Some(read) = read {
            read.kept(s, to);
        }
        Ok(true)
    }
}

impl Drop for QuestionCall {
    fn drop(&mut self) {
        self.hub.question_calls.lock().unwrap_or_else(|e| e.into_inner()).retain(|(_, flag)| !Arc::ptr_eq(flag, &self.stop));
    }
}

impl Hub {
    pub(crate) fn question_call(self: &Arc<Self>, name: &str) -> QuestionCall {
        let stop = Arc::new(AtomicBool::new(false));
        self.question_calls.lock().unwrap_or_else(|e| e.into_inner()).push((name.to_owned(), stop.clone()));
        QuestionCall { hub: self.clone(), stop }
    }

    pub(crate) fn stop_question_calls(&self, names: &[String]) {
        let all = names.iter().any(|n| n == "all");
        for (name, stop) in &*self.question_calls.lock().unwrap_or_else(|e| e.into_inner()) {
            if all || names.contains(name) {
                stop.store(true, Ordering::Release);
            }
        }
    }

    pub(crate) fn open_question(&self, member: &str, questions: &[Question], stop: impl Fn() -> bool) -> stoolap::Result<Ask> {
        let Some(st) = self.lock_until(&self.state, &stop) else { return Ok(Ask::Stopped) };
        if let Some(id) = st.session.pending_question_id(member)? {
            return Ok(Ask::Pending(id));
        }
        if stop() || self.is_stopping() {
            return Ok(Ask::Stopped);
        }
        let id = st.next_msg;
        let body = format!("Asked the user question #{id}.");
        let about = About { step: Some(questions::OPEN.into()), ..About::default() };
        st.session.post_question(id, member, questions, &body)?;
        let person = st.person.clone();
        self.publish_locked(st, member, "ask", &body, None, person.as_deref(), &about, false);
        Ok(Ask::Sent(id))
    }

    pub(crate) fn answer_question(&self, id: i64, person: &str, answers: Option<&[Answer]>, wake: bool) -> Result<bool, String> {
        let Some(st) = self.lock_until(&self.state, || false) else { return Ok(false) };
        let Some(card) = st.session.pending_question(id).map_err(|e| e.to_string())? else { return Ok(false) };
        let body = match answers {
            Some(answers) => questions::answer_text(&card, answers)?,
            None => format!("The user closed question #{id} without an answer."),
        };
        let step = if wake { questions::ANSWER } else { questions::CLOSED };
        let about = About { step: Some(step.into()), whom: Some(card.member.clone()), ..About::default() };
        self.settle_question(st, id, person, &body, &about, wake.then_some(card.member.as_str())).map_err(|e| e.to_string())
    }

    pub(crate) fn close_member_question(&self, name: &str, person: &str) -> Result<bool, String> {
        let Some(st) = self.lock_until(&self.state, || false) else { return Ok(false) };
        st.session.cancel_question_deliveries(name).map_err(|e| e.to_string())?;
        let id = st.session.pending_question_id(name).map_err(|e| e.to_string())?;
        drop(st);
        id.map_or(Ok(false), |id| self.answer_question(id, person, None, false))
    }

    pub(crate) fn report_uncertain_question_delivery(&self, answer: i64, member: &str, quick: Option<i64>) -> stoolap::Result<()> {
        let Some(st) = self.lock_until(&self.state, || false) else { return Ok(()) };
        let body = match quick {
            Some(task) => format!("Delivery of quick task {task} to @{member} is uncertain. Collab did not send it again."),
            None => format!(
                "Delivery of answer #{answer} to @{member} is uncertain. Collab did not send it again. If @{member} did not use it, mention @{member} with the answer."
            ),
        };
        if st.session.question_write_uncertain(answer, st.next_msg, &body)? {
            let about = About { step: Some(questions::UNCERTAIN.into()), ..About::default() };
            self.publish_locked(st, SYSTEM, "ask", &body, None, None, &about, false);
        }
        Ok(())
    }

    fn settle_question(&self, st: MutexGuard<'_, State>, card: i64, person: &str, body: &str, about: &About, wake: Option<&str>) -> stoolap::Result<bool> {
        if !st.session.settle_tracked_question(card, st.next_msg, person, body, about)? {
            return Ok(false);
        }
        self.publish_locked(st, person, "ask", body, None, wake, about, false);
        Ok(true)
    }
}

#[cfg(test)]
pub(crate) fn saved_test_answer(hub: &Hub, member: &str) -> i64 {
    let Ask::Sent(card) = hub.open_question(member, &tests::input(), || false).unwrap() else { panic!("question not sent") };
    assert!(hub.answer_question(card, "robin", Some(&[Answer { selected: vec![0], other: String::new() }]), true).unwrap());
    card + 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::questions::OptionItem;

    fn hub() -> Hub {
        let db = stoolap::Database::open_in_memory().unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = Hub::new(Session::new(db).unwrap()).unwrap();
        hub.set_person("pat");
        hub.set_roster(vec!["ann".into(), "bob".into()]);
        hub
    }

    pub(super) fn input() -> [Question; 1] {
        [Question {
            header: "Format".into(),
            question: "Which format?".into(),
            options: vec![OptionItem { label: "SQL".into(), description: "Database".into() }, OptionItem { label: "Text".into(), description: "File".into() }],
            multi: false,
        }]
    }

    #[test]
    fn commits_one_result_and_wakes_only_its_member() {
        let hub = hub();
        let (tx, rx) = std::sync::mpsc::channel();
        hub.set_listener(tx);
        let Ask::Sent(id) = hub.open_question("ann", &input(), || false).unwrap() else { panic!("question not sent") };
        assert_eq!(rx.try_recv().unwrap().mentions, ["pat"]);
        assert!(matches!(hub.open_question("ann", &input(), || false).unwrap(), Ask::Pending(n) if n == id));
        let answers = [Answer { selected: vec![], other: "@all and @bob".into() }];
        assert!(hub.answer_question(id, "pat", Some(&answers), true).unwrap());
        let post = rx.try_recv().unwrap();
        assert_eq!(post.author, "pat");
        assert_eq!(post.mentions, ["ann"]);
        assert!(post.body.ends_with("@all and @bob"));
        assert!(!hub.answer_question(id, "pat", None, true).unwrap());
        assert!(rx.try_recv().is_err());

        let Ask::Sent(id) = hub.open_question("ann", &input(), || false).unwrap() else { panic!("question not sent") };
        let _ = rx.try_recv().unwrap();
        assert!(hub.close_member_question("ann", "pat").unwrap());
        let post = rx.try_recv().unwrap();
        assert!(post.mentions.is_empty());
        assert_eq!(post.body, format!("The user closed question #{id} without an answer."));
    }

    #[test]
    fn stop_before_lock_and_before_commit_creates_no_question() {
        let hub = hub();
        assert!(matches!(hub.open_question("ann", &input(), || true).unwrap(), Ask::Stopped));
        let checks = std::cell::Cell::new(0);
        assert!(matches!(
            hub.open_question("ann", &input(), || {
                let n = checks.get();
                checks.set(n + 1);
                n > 0
            })
            .unwrap(),
            Ask::Stopped
        ));
        assert!(hub.read(|s| s.pending_questions()).unwrap().is_empty());
    }
}
