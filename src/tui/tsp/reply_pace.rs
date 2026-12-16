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

use super::{App, Duration, Instant};

struct Reply {
    serial: u64,
    duration: Duration,
    deadline: Option<Instant>,
    awaiting_frame: Option<u64>,
}

/// Presentation only. Serial numbers survive transcript trimming.
#[derive(Default)]
pub(super) struct Replies(Vec<Reply>);

impl Replies {
    pub(super) fn contains(&self, serial: u64) -> bool {
        self.0.iter().any(|reply| reply.serial == serial)
    }

    pub(super) fn remove(&mut self, serial: u64) {
        self.0.retain(|reply| reply.serial != serial);
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    pub(super) fn submitted(&mut self, now: Instant, awaiting_frame: Option<u64>) {
        for reply in &mut self.0 {
            if reply.deadline.is_none() {
                // The final text can match the last delta exactly. If the SDK
                // has no new diff to send, keep the ordinary deadline.
                reply.deadline = Some(now + reply.duration);
                reply.awaiting_frame = awaiting_frame;
            }
        }
    }

    pub(super) fn written(&mut self, frame: u64, at: Instant) {
        for reply in &mut self.0 {
            if reply.awaiting_frame.is_some_and(|expected| frame >= expected) {
                reply.awaiting_frame = None;
                reply.deadline = Some(at + reply.duration);
            }
        }
    }

    pub(super) fn tick(&mut self, now: Instant) -> bool {
        let len = self.0.len();
        self.0.retain(|reply| reply.deadline.is_none_or(|end| end > now));
        len != self.0.len()
    }

    pub(super) fn next(&self) -> Option<Instant> {
        self.0.iter().filter_map(|reply| reply.deadline).min()
    }
}

impl App {
    pub(in crate::tui) fn finish_paced_reply(&mut self, index: usize) {
        let entry = &self.entries[index];
        if self.tern && self.surface.pace && self.surface.hidden_from.is_none() && !entry.text.trim().is_empty() {
            self.surface.replies.0.push(Reply { serial: entry.serial, duration: duration(entry.text.len()), deadline: None, awaiting_frame: None });
        }
    }
}

impl super::State {
    pub(in crate::tui) fn discard_reply(&mut self, serial: u64) {
        self.replies.remove(serial);
    }
}

/// Tern's `pace` feature takes 30 steps/sec and writes at least 3 units or
/// 1/8 of the remaining text per step. Bytes bound the number of units.
/// Allow two steps for frame timing. Never keep the caret past 3 seconds.
fn duration(mut bytes: usize) -> Duration {
    let mut steps = 2;
    while bytes != 0 && steps < 90 {
        bytes = bytes.saturating_sub((bytes / 8).max(3));
        steps += 1;
    }
    Duration::from_millis((steps * 1000_u64).div_ceil(30))
}

#[test]
fn pacing_waits_for_a_queued_frame_but_not_forever() {
    let now = Instant::now();
    let budget = duration(1000);
    let mut replies = Replies(vec![Reply { serial: 1, duration: budget, deadline: None, awaiting_frame: None }]);
    replies.submitted(now, Some(3));
    replies.written(2, now + Duration::from_secs(1));
    assert_eq!(replies.next(), Some(now + budget));
    let sent = now + Duration::from_secs(1);
    replies.written(3, sent);
    assert!(!replies.tick(now + budget));
    assert!(replies.tick(sent + budget));
}
