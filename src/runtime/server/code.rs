//! The local code-question connection. A scan stays on its connection worker.

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::{door, verify::write_line};
use crate::platform::ipc::Stream;
use crate::runtime::code_map::{self, Question};

pub(crate) const HELLO: &str = "collab-code ";
pub(crate) const FRAME_BYTES: u64 = 32 << 10;
const LIMIT: Duration = Duration::from_secs(5);

#[derive(Deserialize, Serialize)]
pub(crate) struct Request {
    pub member: String,
    pub words: Vec<String>,
    pub dir: PathBuf,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct Reply {
    pub text: String,
}

pub(crate) fn valid_question(words: &[String]) -> bool {
    !words.is_empty()
        && words.len() <= 24
        && words.iter().all(|w| !w.trim().is_empty() && !w.chars().any(char::is_control))
        && words.iter().map(String::len).sum::<usize>() <= 1024
}

#[derive(Default)]
pub(crate) struct Runs {
    active: Mutex<HashMap<String, Arc<AtomicBool>>>,
    #[cfg(test)]
    scan_probe: Mutex<Option<Box<dyn Fn() + Send>>>,
}

impl Runs {
    fn start<'a>(&'a self, member: &'a str) -> Option<Run<'a>> {
        use std::collections::hash_map::Entry;
        let mut jobs = self.active.lock().unwrap_or_else(PoisonError::into_inner);
        let Entry::Vacant(entry) = jobs.entry(member.to_owned()) else { return None };
        let flag = Arc::new(AtomicBool::new(false));
        entry.insert(flag.clone());
        Some(Run { jobs: self, member, flag })
    }

    pub(crate) fn stop(&self, names: &[String]) {
        let all = names.iter().any(|n| n == "all");
        for (member, flag) in self.active.lock().unwrap_or_else(PoisonError::into_inner).iter() {
            if all || names.contains(member) {
                flag.store(true, Ordering::Release);
            }
        }
    }
}

struct Run<'a> {
    jobs: &'a Runs,
    member: &'a str,
    flag: Arc<AtomicBool>,
}

impl Drop for Run<'_> {
    fn drop(&mut self) {
        self.jobs.active.lock().unwrap_or_else(PoisonError::into_inner).remove(self.member);
    }
}

pub(super) fn serve(group: &door::Group, frame: &[u8], stream: &mut Stream) -> io::Result<()> {
    let reply = |stream: &mut Stream, text| write_line(stream, &Reply { text });
    if frame.len() >= FRAME_BYTES as usize {
        return reply(stream, "Give a name, words or a path.".into());
    }
    let Ok(Request { member, words, dir }) = serde_json::from_slice::<Request>(frame) else {
        return reply(stream, "Cannot read the code question.".into());
    };
    if !valid_question(&words) {
        return reply(stream, "Give a name, words or a path.".into());
    }
    let hub = &group.hub;
    if !crate::names::valid_name(&member) || !hub.may_join(&member) {
        return reply(stream, "You are not a member of this group.".into());
    }
    let Some(_work) = hub.admit() else { return reply(stream, "Collab is closing.".into()) };
    let Some(run) = hub.code_questions.start(&member) else { return reply(stream, "Wait for your other code question to end.".into()) };
    let worktree = group.data.join("worktrees").join(&member);
    let Some(worktree) = crate::rules::code_worktree(&group.data, &worktree, &dir) else {
        return reply(stream, "Run collab code in your worktree.".into());
    };
    let start = Instant::now();
    let ended = || run.flag.load(Ordering::Acquire) || hub.is_stopping();
    let stop = || ended() || start.elapsed() >= LIMIT;
    let task = hub.read_until(stop, |s| s.last_claimed(&member).ok().flatten()).flatten();
    let unit = Question::of(&words);
    #[cfg(test)]
    let scan_probe = hub.code_questions.scan_probe.lock().unwrap().take();
    let scan_stop = || {
        #[cfg(test)]
        if let Some(probe) = &scan_probe {
            probe();
        }
        stop()
    };
    let answer = code_map::answer(&worktree, &group.data, &unit, LIMIT.saturating_sub(start.elapsed()), &scan_stop);
    let (kind, result, text) = if ended() {
        (unit.kind(), "stopped", "The person stopped the code question.".into())
    } else if stop() {
        (unit.kind(), "timed_out", "The code question took too long. Ask for a path.".into())
    } else {
        match answer {
            Some(answer) => (if answer.words_only { "words" } else { unit.kind() }, "ok", answer.text),
            None => (unit.kind(), "no_match", "No strong match. Add a name or a path.".into()),
        }
    };
    let bytes = text.len() as i64;
    let ms = start.elapsed().as_millis() as i64;
    if let Err(e) = group.db.execute(
        "INSERT INTO code_calls (member, task, kind, result, reply_bytes, duration_ms) VALUES ($1, $2, $3, $4, $5, $6)",
        (&member, task, kind, result, bytes, ms),
    ) {
        crate::log!("collab: cannot keep a code question count: {e}");
    }
    drop(run);
    reply(stream, text)
}

#[cfg(test)]
mod tests;
