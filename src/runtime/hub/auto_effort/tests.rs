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
use std::sync::mpsc::Receiver;

fn hub() -> (Arc<Hub>, Receiver<Claimed>) {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    let (tx, claims) = channel();
    hub.set_effort_claims(tx);
    hub.set_auto_effort(vec!["ann".into()]);
    (hub, claims)
}

/// How long ann's claim waits while `during` runs with it.
fn waited(hub: &Arc<Hub>, stop: &AtomicBool, during: impl FnOnce()) -> Duration {
    std::thread::scope(|s| {
        let call = s.spawn(|| {
            let from = Instant::now();
            hub.await_effort("ann", 7, hub.program("ann").as_ref(), Some(stop));
            from.elapsed()
        });
        during();
        call.join().unwrap()
    })
}

#[test]
fn a_claim_waits_for_the_effort_with_no_lock_held() {
    let (hub, claims) = hub();
    let took = waited(&hub, &AtomicBool::new(false), || {
        let claimed = claims.recv().unwrap();
        assert_eq!((claimed.member.as_str(), claimed.task), ("ann", 7));
        // the app reads and writes the store before its word
        hub.write(|s| s.member_effort("ann")).unwrap();
        claimed.told.send(()).unwrap();
    });
    assert!(took < CLAIM_WAIT, "{took:?}");
    // the app ended with no word
    assert!(waited(&hub, &AtomicBool::new(false), || drop(claims.recv().unwrap())) < CLAIM_WAIT);
    // a member not on auto asks for nothing
    hub.await_effort("bob", 8, None, None);
    assert!(claims.try_recv().is_err());
    // no answer: the reply goes at the limit
    let kept = std::cell::RefCell::new(None);
    assert!(waited(&hub, &AtomicBool::new(false), || *kept.borrow_mut() = claims.recv().ok()) >= CLAIM_WAIT);
    assert!(kept.into_inner().unwrap().over());
}

#[test]
fn the_end_of_the_program_ends_the_wait_for_an_effort_before_it_and_during_it() {
    let (hub, claims) = hub();
    let go = AtomicBool::new(false);
    let gone = Arc::new(AtomicBool::new(false));
    hub.set_program("ann", gone.clone());
    let mut claimed = None;
    let took = waited(&hub, &go, || {
        claimed = claims.recv().ok();
        assert!(!claimed.as_ref().unwrap().over());
        gone.store(true, Ordering::Release);
        // the app sees it before the wait does
        assert!(claimed.as_ref().unwrap().over());
    });
    assert!(took < CLAIM_WAIT, "{took:?}");
    assert!(waited(&hub, &go, || {}) < CLAIM_WAIT);
    assert!(claims.try_recv().is_err(), "ended before it asked");
    // the next program's claim waits; the old one stays over
    hub.set_program("ann", Arc::default());
    waited(&hub, &go, || claims.recv().unwrap().told.send(()).unwrap());
    assert!(claimed.unwrap().over());
}

#[test]
fn a_stop_ends_the_wait_for_an_effort_before_it_and_during_it() {
    let (hub, claims) = hub();
    hub.await_effort("ann", 7, None, Some(&AtomicBool::new(true)));
    assert!(claims.try_recv().is_err(), "stopped before it asked");
    // its own call's stop, and the one /stop and /kill give by name
    let stop = AtomicBool::new(false);
    for by_name in [false, true] {
        let mut claimed = None;
        let took = waited(&hub, &stop, || {
            claimed = claims.recv().ok();
            if by_name { hub.stop_question_calls(&["ann".into()]) } else { stop.store(true, Ordering::Release) }
        });
        assert!(took < CLAIM_WAIT, "{by_name}: {took:?}");
        assert!(claimed.unwrap().over());
        stop.store(false, Ordering::Release);
    }
}

#[test]
fn many_members_on_auto_effort_are_one_line() {
    let one = auto_news(&["ann"]);
    assert!(one.starts_with("@ann is now on `auto`: it works at the effort of the task it holds. Add the accept line `effort: LEVEL` to a new task, or send `task_accept` with only that line to set it on any open task."), "{one}");
    let many = auto_news(&["ann", "bob", "cy"]);
    assert!(many.starts_with("@ann, @bob and @cy are now on `auto`: each works at"), "{many}");
    assert!(many.len() < one.len() + 30);
}
