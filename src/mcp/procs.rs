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

//! The processes of local MCP servers that members' calls keep: one for
//! each member and server registration, started at the member's first
//! approved call and kept for the next, so that a server keeps its state
//! between calls. One call at a time goes to a process. A process ends at
//! the member's /clear, removal or rename, at the server's removal or
//! change, and when collab closes; and when a call on it fails in a way
//! that leaves its state unknown.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::stdio::{self, Killer, Launch, Limits, POLL, Process};
use super::{CALL_ID, CallResult, Last, Tool, Why, answer, call_result, check_tools, handshake, pages};

/// How long a cancelled request has to answer before its process ends:
/// a cancellation does not tell that the work stopped.
const CANCEL: Duration = Duration::from_secs(2);

/// Whose process: a member's, for one registration of a server in one
/// settings directory.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Key {
    pub dir: PathBuf,
    pub member: String,
    pub registration: String,
}

struct Slot {
    key: Key,
    /// Set while a call, or a cancellation that outlives its call, has
    /// the process.
    busy: AtomicBool,
    live: Mutex<Option<Live>>,
    /// Ends the process in `live` without its call's lock.
    killer: Mutex<Option<Killer>>,
    /// A process of this slot started before.
    started: AtomicBool,
    /// Ended: no process starts in it again.
    gone: AtomicBool,
}

/// A process past its handshake, and the id its next request takes.
struct Live {
    process: Process,
    next: u64,
}

#[derive(Default)]
pub(crate) struct Pool {
    slots: Mutex<Slots>,
    cancelling: Mutex<Vec<thread::JoinHandle<()>>>,
}

#[derive(Default)]
struct Slots {
    closed: bool,
    live: Vec<Arc<Slot>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Pool {
    /// `key`'s slot, made if there is none and the project is open.
    fn slot(&self, key: Key) -> Result<Arc<Slot>, Why> {
        let mut slots = lock(&self.slots);
        if slots.closed {
            return Err(gone());
        }
        if let Some(slot) = slots.live.iter().find(|s| s.key == key) {
            return Ok(slot.clone());
        }
        let slot = Arc::new(Slot {
            key,
            busy: AtomicBool::new(false),
            live: Mutex::new(None),
            killer: Mutex::new(None),
            started: AtomicBool::new(false),
            gone: AtomicBool::new(false),
        });
        slots.live.push(slot.clone());
        Ok(slot)
    }
}

/// A slot held for one call, until dropped.
struct Turn(Arc<Slot>);

impl Drop for Turn {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::SeqCst);
    }
}

/// Waits for `slot`'s turn. A wait that /stop or `limits` ends has sent
/// nothing.
fn turn(slot: Arc<Slot>, limits: &Limits) -> Result<Turn, Why> {
    loop {
        stdio::live(limits)?;
        if slot.gone.load(Ordering::SeqCst) {
            return Err(gone());
        }
        if slot.busy.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            return Ok(Turn(slot));
        }
        thread::sleep(POLL);
    }
}

fn gone() -> Why {
    Why::Refused("collab ended the MCP server's process before the call was sent".into())
}

/// Sends `body`, a `call_body` of `tool`, to `key`'s process, started if
/// there is none: the tools are listed first, and unless the server
/// offers `tool` as it was approved nothing is sent (`Why::Changed`);
/// `last` runs just before the body goes, and `fresh` before a process
/// starts: the server may have been removed while the call waited its
/// turn. The result, and whether a process started again after the
/// conversation called the server before (`earlier`).
///
/// A call that /stop or `limits` ends while a request waits for its
/// answer returns at once: the server is told that the request is
/// cancelled, and its process ends unless the request's answer comes in
/// `CANCEL`. Until then no other call goes to it. Any other failure but
/// the server's own error ends the process.
#[allow(clippy::too_many_arguments)]
pub(crate) fn call(
    pool: &Pool,
    key: Key,
    launch: &Launch,
    server: &str,
    tool: &Tool,
    body: &[u8],
    last: &Last,
    fresh: &Last,
    limits: &Limits,
    earlier: &dyn Fn() -> bool,
) -> (Result<CallResult, Why>, bool) {
    let turn = match pool.slot(key).and_then(|slot| turn(slot, limits)) {
        Ok(turn) => turn,
        Err(Why::Stopped | Why::TooLong) => {
            return (Err(Why::Refused("collab stopped the call while it waited for an earlier call to the server; it was not sent".into())), false);
        }
        Err(why) => return (Err(why), false),
    };
    if turn.0.gone.load(Ordering::SeqCst) {
        return (Err(gone()), false);
    }
    let mut restarted = false;
    let kept = lock(&turn.0.live).take();
    let mut live = match kept {
        Some(live) => live,
        None if turn.0.gone.load(Ordering::SeqCst) => return (Err(gone()), false),
        None => {
            if let Err(why) = fresh() {
                return (Err(Why::Refused(why)), false);
            }
            restarted = turn.0.started.swap(true, Ordering::SeqCst) || earlier();
            match start(&turn.0, launch, limits) {
                Ok(live) => live,
                Err(why) => return (Err(why), restarted),
            }
        }
    };
    let mut pending = None;
    let result = call_on(&mut live, &mut pending, server, tool, body, last, limits);
    match (&result, pending) {
        (Err(Why::Stopped | Why::TooLong), Some(id)) => {
            let worker = thread::spawn(move || cancel(turn, live, id));
            let mut cancelling = lock(&pool.cancelling);
            cancelling.retain(|worker| !worker.is_finished());
            cancelling.push(worker);
        }
        (Ok(_) | Err(Why::Rpc { .. } | Why::Changed | Why::Refused(_) | Why::Stopped | Why::TooLong), _) => keep(&turn.0, live),
        _ => discard(live.process),
    }
    (result, restarted)
}

fn start(slot: &Slot, launch: &Launch, limits: &Limits) -> Result<Live, Why> {
    let mut process = Process::start(launch, limits)?;
    *lock(&slot.killer) = Some(process.killer());
    // after the killer is set: an end from here on kills it
    if slot.gone.load(Ordering::SeqCst) {
        discard(process);
        return Err(gone());
    }
    match handshake(&mut |b| process.exchange(b, limits)) {
        Ok(()) => Ok(Live { process, next: 2 }),
        Err(why) => {
            discard(process);
            Err(why)
        }
    }
}

/// The call on a live process. `pending` is the id of the request whose
/// answer has not come.
fn call_on(live: &mut Live, pending: &mut Option<u64>, server: &str, tool: &Tool, body: &[u8], last: &Last, limits: &Limits) -> Result<CallResult, Why> {
    let Live { process, next } = live;
    let mut send = |b: &[u8]| {
        stdio::live(limits)?;
        *pending = serde_json::from_slice::<Value>(b).ok().and_then(|v| v.get("id")?.as_u64());
        let answer = process.exchange(b, limits);
        if answer.is_ok() {
            *pending = None;
        }
        answer
    };
    let offered = pages(&mut send, next)?;
    if !check_tools(server, offered).tools.contains(tool) {
        return Err(Why::Changed);
    }
    last().map_err(Why::Refused)?;
    let id = *next;
    *next += 1;
    let body = with_id(body, id)?;
    Ok(call_result(answer(send(&body)?, id)?))
}

/// A request's first bytes, up to its id, as `call_body` writes them.
fn head(id: u64) -> String {
    format!(r#"{{"jsonrpc":"2.0","id":{id},"#)
}

/// `body`, a `call_body`, with the id `id`: its `params` as they are.
fn with_id(body: &[u8], id: u64) -> Result<Vec<u8>, Why> {
    let rest = body.strip_prefix(head(CALL_ID).as_bytes()).ok_or(Why::Protocol("the call's body is not one collab made"))?;
    let mut out = head(id).into_bytes();
    out.extend_from_slice(rest);
    Ok(out)
}

/// Tells the server that request `id` is cancelled, and waits `CANCEL`
/// for its answer: the process is kept if it comes, else ended.
fn cancel(turn: Turn, mut live: Live, id: u64) {
    let never = AtomicBool::new(false);
    let limits = Limits { stop: &never, idle: CANCEL, until: Instant::now() + CANCEL };
    let note = json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": id, "reason": "collab stopped the call"}});
    let answered = live.process.exchange(note.to_string().as_bytes(), &limits).and_then(|_| live.process.answer_to(&json!(id), &limits));
    match answered {
        Ok(_) => keep(&turn.0, live),
        Err(_) => discard(live.process),
    }
}

fn keep(slot: &Slot, live: Live) {
    let mut kept = lock(&slot.live);
    if slot.gone.load(Ordering::SeqCst) {
        drop(kept);
        discard(live.process);
    } else {
        *kept = Some(live);
    }
}

/// Signal and reap the process before joining its pipes.
fn discard(process: Process) {
    process.killer().kill();
    drop(process);
}

impl Pool {
    /// End the selected slots, including those a call waits on.
    fn end_where(&self, close: bool, end: impl Fn(&Key) -> bool) {
        let ended: Vec<Arc<Slot>> = {
            let mut slots = lock(&self.slots);
            slots.closed |= close;
            let (ended, kept) = slots.live.drain(..).partition(|s| {
                let gone = end(&s.key);
                if gone {
                    s.gone.store(true, Ordering::SeqCst);
                }
                gone
            });
            slots.live = kept;
            ended
        };
        for slot in ended {
            let killer = lock(&slot.killer).clone();
            if let Some(killer) = killer {
                killer.kill();
            }
            let live = lock(&slot.live).take();
            drop(live);
        }
    }

    /// Member `member` begins a new conversation, is removed or renamed.
    pub(crate) fn end_member(&self, member: &str) {
        self.end_where(false, |k| k.member == member);
    }

    /// The processes of the servers in `dir` that are not one of
    /// `registrations` now: removed, or added again.
    pub(crate) fn sweep(&self, dir: &Path, registrations: &[&str]) {
        self.end_where(false, |k| k.dir == dir && !registrations.contains(&k.registration.as_str()));
    }

    pub(crate) fn close(&self) {
        self.end_where(true, |_| true);
    }

    /// Call after the owners of active calls have returned. They can still
    /// register a cancellation after `close` sends the stop signal.
    pub(crate) fn join_cancellations(&self) {
        let workers = std::mem::take(&mut *lock(&self.cancelling));
        for worker in workers {
            let _ = worker.join();
        }
    }

    #[cfg(all(test, unix))]
    pub(crate) fn running(&self, member: &str) -> usize {
        lock(&self.slots).live.iter().filter(|s| s.key.member == member && lock(&s.live).is_some()).count()
    }
}
