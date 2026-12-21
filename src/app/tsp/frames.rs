//! Which of collab's Tern frames went out and which Tern acked, per
//! surface. The SDK keeps both to itself; `Counted` sees them on the wire.
//! A frame Tern does not ack holds every later frame in the SDK once its
//! credits run out: the screen stops while collab runs on.

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tern_sdk::term::{Terminal, Waker};

/// The head of a frame message: the SDK writes one message per write.
const FRAME: &[u8] = b"\x1b_tsp;f;";
/// The head of an event message, an ack among them.
const EVENT: &[u8] = b"\x1b_tsp;e;";
/// The end of a message.
const END: &[u8] = b"\x1b\\";
/// Frames kept waiting per surface: past this the oldest still dates the
/// wait, and a later one an ack leaves first is dated by an earlier one.
const WAITING_MAX: usize = 64;
/// An event cut by a read longer than this is no ack: not kept.
const ACK_MAX: usize = 256;

/// What went out and came back on one surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::app) struct Seen {
    /// The last frame written, and when.
    pub(in crate::app) written: u64,
    pub(in crate::app) written_at: Instant,
    /// The last frame Tern acked (it covers every frame before it), and
    /// when its ack was read off the input; none before the first.
    pub(in crate::app) acked: u64,
    pub(in crate::app) acked_at: Option<Instant>,
    /// When the oldest frame not acked went out; none when all are.
    waiting_since: Option<Instant>,
}

/// One surface's frames: what the loop reads, and each frame not acked yet
/// with when it went out (as many as the SDK's credits).
struct Surface {
    id: String,
    seen: Seen,
    waiting: VecDeque<(u64, Instant)>,
}

/// The frames of a session, shared by its `Counted` terminal and the loop
/// that reads them. A session without one (inside tmux) has no `Seen`.
#[derive(Clone, Default)]
pub(in crate::app) struct Frames(Arc<Mutex<Counts>>);

#[derive(Default)]
struct Counts {
    all: Vec<Surface>,
    active: bool,
    /// A frame or an ack could not be read: no count is sure any more.
    lost: bool,
}

impl Frames {
    /// The frames of surface `sf`, once one was written; none once a frame
    /// or an ack could not be read.
    pub(in crate::app) fn seen(&self, sf: &str) -> Option<Seen> {
        let counts = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        counts.all.iter().find(|f| f.id == sf && !counts.lost).map(|f| f.seen)
    }

    /// True also before a counted surface writes its first frame.
    pub(in crate::app) fn tracking(&self) -> bool {
        let counts = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        counts.active && !counts.lost
    }

    fn lose(&self) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).lost = true;
    }

    fn wrote(&self, sf: &str, s: u64, at: Instant) {
        let mut counts = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let all = &mut counts.all;
        let i = all.iter().position(|f| f.id == sf).unwrap_or_else(|| {
            let seen = Seen { written: 0, written_at: at, acked: 0, acked_at: None, waiting_since: None };
            all.push(Surface { id: sf.to_owned(), seen, waiting: VecDeque::new() });
            all.len() - 1
        });
        let f = &mut all[i];
        f.seen.written = f.seen.written.max(s);
        f.seen.written_at = at;
        // Tern's credits keep it short; a terminal that never acks
        // (`listen:false`) does not make it grow
        if f.waiting.len() < WAITING_MAX {
            f.waiting.push_back((s, at));
        }
        f.seen.waiting_since = f.waiting.front().map(|w| w.1);
    }

    /// An ack covers every frame up to `s`: the oldest one left waits on.
    fn acked(&self, sf: &str, s: u64, at: Instant) {
        let mut counts = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(f) = counts.all.iter_mut().find(|f| f.id == sf)
            && s > f.seen.acked
        {
            f.seen.acked = s;
            f.seen.acked_at = Some(at);
            while f.waiting.front().is_some_and(|w| w.0 <= s) {
                f.waiting.pop_front();
            }
            f.seen.waiting_since = f.waiting.front().map(|w| w.1);
        }
    }
}

/// How long frames wait for an ack before `Watch` writes a line.
const STALL: Duration = if cfg!(test) { Duration::from_millis(300) } else { Duration::from_secs(5) };

/// Writes one line to collab's log when Tern stops acking the frames of a
/// shown surface, and one when it acks again; and one when input comes
/// while Tern says the surface is hidden. The lines carry counts, times and
/// the kind of input, never a key's name or a message's text.
#[derive(Default)]
pub(in crate::app) struct Watch {
    /// The frame count before the last render, and the renders since the
    /// last frame written: the SDK held them, out of credits, or they
    /// changed nothing.
    before: u64,
    held: u64,
    /// The last input's kind and time.
    input: Option<(&'static str, Instant)>,
    /// When the frames of the stall a line named began to wait.
    stalled: Option<Instant>,
    /// A line said input came while hidden: once till shown again.
    hidden_said: bool,
    /// Hidden preview frames do not spend the visible stall budget.
    resumed_at: Option<Instant>,
}

impl Watch {
    pub(in crate::app) fn resumed(&mut self, at: Instant) {
        self.resumed_at = Some(at);
    }

    fn visible_since(&self, since: Instant) -> Instant {
        since.max(self.resumed_at.unwrap_or(since))
    }

    /// Before a render of the surface whose frames are `seen`.
    pub(in crate::app) fn rendering(&mut self, seen: Option<Seen>) {
        self.before = seen.map_or(0, |s| s.written);
    }

    /// After that render.
    pub(in crate::app) fn rendered(&mut self, seen: Option<Seen>) {
        if seen.is_some_and(|s| s.written > self.before) {
            self.held = 0;
        } else {
            self.held += 1;
        }
    }

    /// Input of kind `kind` came at `at`, the surface `visible` or not.
    pub(in crate::app) fn input(&mut self, kind: &'static str, at: Instant, visible: bool) {
        self.input = Some((kind, at));
        if !visible && !self.hidden_said && matches!(kind, "key" | "msg") {
            self.hidden_said = true;
            crate::log!("{} Tern input while hidden: {kind}", clock());
        }
    }

    /// When the loop must wake to see frames `seen` stall, if it does not
    /// wake before: the SDK takes an ack in its wait and wakes nobody.
    pub(in crate::app) fn due(&self, seen: Option<Seen>, visible: bool) -> Option<Instant> {
        let since = seen?.waiting_since.filter(|_| visible && self.stalled.is_none())?;
        Some(self.visible_since(since) + STALL)
    }

    /// Checks the frames `seen` at `now`, the surface `visible` or not.
    pub(in crate::app) fn check(&mut self, seen: Option<Seen>, now: Instant, visible: bool) {
        if visible {
            self.hidden_said = false;
        }
        let Some(seen) = seen else { return };
        match (self.stalled, seen.waiting_since) {
            (None, Some(since)) if visible => {
                let age = now.saturating_duration_since(self.visible_since(since));
                if age < STALL {
                    return;
                }
                self.stalled = Some(since);
                let input = self.input.map_or_else(|| "none".to_owned(), |(_, at)| now.duration_since(at).as_millis().to_string());
                crate::log!(
                    "{} Tern frames wait for an ack: for={}ms unacked={} held={} visible={visible} last_input_ms={input}",
                    clock(),
                    age.as_millis(),
                    seen.written - seen.acked,
                    self.held,
                );
            }
            (Some(since), waiting) if waiting != Some(since) => {
                self.stalled = None;
                let at = seen.acked_at.unwrap_or(now);
                // the last input before the ack that ended it
                let kind = self.input.filter(|(_, when)| *when <= at && *when >= since).map_or("none", |(kind, _)| kind);
                crate::log!("{} Tern acked again after {}ms: input before the ack={kind}", clock(), at.saturating_duration_since(since).as_millis());
            }
            _ => {}
        }
    }
}

/// Tern shows the surface or not, said `via` a `visible` or `resize` event
/// or the person's input: a line in collab's log when it changes.
pub(in crate::app) fn show(visible: &mut bool, shown: bool, via: &str) {
    if *visible != shown {
        *visible = shown;
        crate::log!("{} Tern visible={shown} via={via}", clock());
    }
}

/// Only a window that shows the surface takes the person's key, paste or
/// click: Tern's own events (resize, focus, edit, ack) say nothing of it.
pub(in crate::app) fn shown_by<M>(input: &tern_sdk::Input<M>) -> bool {
    use tern_sdk::{Event, Input};
    let pressed = |e: &Event| {
        matches!(e, Event::Action(_) | Event::Activate(_) | Event::Select(_) | Event::Toggle(_) | Event::Change(_) | Event::Send(_) | Event::Undo(_))
    };
    match input {
        Input::Key(_) => true,
        Input::Msg(_, e) | Input::Event(e) => pressed(e),
        Input::Clipboard(_) => false,
    }
}

/// A line in collab's log when the status Tern may notify of turns to
/// an ask, a question or an error: its state, not its message.
pub(in crate::app) fn notice(status: &str) {
    let state = status.strip_prefix("\x1b]7501;state=").and_then(|s| s.split(":app=").next()).unwrap_or("");
    if state.starts_with("blocked") || state == "error" {
        crate::log!("{} Tern notice state={state}", clock());
    }
}

/// Whether `error` says only that the surface or the terminal has gone.
pub(in crate::app) fn is_gone(error: &tern_sdk::Error) -> bool {
    matches!(error, tern_sdk::Error::SurfaceClosed(_) | tern_sdk::Error::InputClosed)
}

/// The result of a draw. The session closes a surface as it reads `gone`,
/// also when an input read with it is still to be handled: a draw between
/// the two is no error, as the session's next inputs end the loop.
pub(in crate::app) fn drawn(result: Result<(), tern_sdk::Error>) -> io::Result<()> {
    match result {
        Err(e) if !is_gone(&e) => Err(io::Error::other(e)),
        _ => Ok(()),
    }
}

/// The wall clock for a log line.
fn clock() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

/// A terminal that counts the frames written through it and the acks read.
pub(in crate::app) struct Counted<T> {
    inner: T,
    frames: Frames,
    /// The start of an event a read cut: the next read ends it.
    carry: Vec<u8>,
}

impl<T: Terminal> Counted<T> {
    pub(in crate::app) fn new(inner: T, frames: Frames) -> Self {
        frames.0.lock().unwrap_or_else(PoisonError::into_inner).active = true;
        Counted { inner, frames, carry: Vec::new() }
    }

    /// Notes the acks in `bytes`, read at `at`, after what the last read cut.
    fn read_acks(&mut self, bytes: &[u8], at: Instant) {
        let mut joined = std::mem::take(&mut self.carry);
        let data = if joined.is_empty() {
            bytes
        } else {
            joined.extend_from_slice(bytes);
            &joined[..]
        };
        let mut rest = data;
        let cut = loop {
            let Some(start) = find(rest, EVENT) else {
                // a head the read cut
                let tail = rest.len().saturating_sub(EVENT.len() - 1);
                break rest[tail..].iter().position(|&b| b == 0x1b).map(|i| &rest[tail + i..]).filter(|t| EVENT.starts_with(t));
            };
            let body = &rest[start + EVENT.len()..];
            let Some(end) = find(body, END) else {
                break Some(&rest[start..]).filter(|t| t.len() <= ACK_MAX);
            };
            match ack(&body[..end]) {
                Ok(Some((sf, s))) => self.frames.acked(sf, s, at),
                Ok(None) => {}
                Err(()) => self.frames.lose(),
            }
            rest = &body[end + END.len()..];
        };
        let cut = cut.map(<[u8]>::to_vec);
        joined.clear();
        self.carry = joined;
        if let Some(cut) = cut {
            self.carry.extend_from_slice(&cut);
        }
    }
}

impl<T: Terminal> Terminal for Counted<T> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.inner.write(bytes)?;
        if let Some(after) = bytes.strip_prefix(FRAME) {
            match frame(after) {
                Some((sf, s)) => self.frames.wrote(sf, s, Instant::now()),
                None => self.frames.lose(),
            }
        }
        Ok(())
    }

    fn read(&mut self, buf: &mut [u8], timeout: Option<Duration>) -> io::Result<Option<usize>> {
        let read = self.inner.read(buf, timeout)?;
        if let Some(n) = read.filter(|&n| n > 0) {
            self.read_acks(&buf[..n], Instant::now());
        }
        Ok(read)
    }

    fn restore(&mut self) -> io::Result<()> {
        self.inner.restore()
    }

    fn modes(&mut self, paste: bool, kitty: bool) {
        self.inner.modes(paste, kitty);
    }

    fn waker(&self) -> Option<Waker> {
        self.inner.waker()
    }
}

/// The surface and number of a frame message after its head. The SDK
/// writes a message's chunks in one write, the first first; its body, and
/// no later chunk's, starts with them: JSON escapes a quote in a string.
fn frame(after: &[u8]) -> Option<(&str, u64)> {
    let mut body = after;
    // params: `k=v;` each (a chunk's id), before the body
    while body.first().is_some_and(u8::is_ascii_lowercase) && body.get(1) == Some(&b'=') {
        let end = body.iter().position(|&b| b == b';')?;
        body = &body[end + 1..];
    }
    let body = body.strip_prefix(b"{\"sf\":\"")?;
    let quote = body.iter().position(|&b| b == b'"')?;
    let sf = std::str::from_utf8(&body[..quote]).ok()?;
    let digits = body[quote + 1..].strip_prefix(b",\"s\":")?;
    let len = digits.iter().take_while(|b| b.is_ascii_digit()).count();
    let s = std::str::from_utf8(&digits[..len]).ok()?.parse().ok()?;
    Some((sf, s))
}

/// The surface and frame of an ack event's body; none for another event;
/// an error for an ack that cannot be read.
fn ack(body: &[u8]) -> Result<Option<(&str, u64)>, ()> {
    #[derive(serde::Deserialize)]
    struct Ack<'a> {
        ev: &'a str,
        sf: &'a str,
        s: u64,
    }
    // only an ack's body is parsed
    if find(body, b"\"ack\"").is_none() {
        return Ok(None);
    }
    match serde_json::from_slice::<Ack>(body) {
        Ok(ack) => Ok((ack.ev == "ack").then_some((ack.sf, ack.s))),
        Err(_) if find(body, b"\"ev\":\"ack\"").is_some() => Err(()),
        Err(_) => Ok(None),
    }
}

/// Where `needle` starts in `hay`: compared only where its first byte is.
fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    let first = *needle.first()?;
    let mut from = 0;
    while let Some(i) = hay[from..].iter().position(|&b| b == first) {
        if hay[from + i..].starts_with(needle) {
            return Some(from + i);
        }
        from += i + 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use tern_sdk::{Options, Session, SurfaceOptions, ui, ui::View};

    #[derive(Default)]
    struct Peer {
        input: std::collections::VecDeque<Vec<u8>>,
        writes: Vec<Vec<u8>>,
    }

    struct Fake(Rc<RefCell<Peer>>, Option<Waker>);

    impl Terminal for Fake {
        fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
            self.0.borrow_mut().writes.push(bytes.to_vec());
            Ok(())
        }

        fn read(&mut self, buf: &mut [u8], _: Option<Duration>) -> io::Result<Option<usize>> {
            let Some(next) = self.0.borrow_mut().input.pop_front() else { return Ok(None) };
            buf[..next.len()].copy_from_slice(&next);
            Ok(Some(next.len()))
        }

        fn waker(&self) -> Option<Waker> {
            self.1.clone()
        }
    }

    fn hello(credits: u32) -> Vec<u8> {
        let hello = serde_json::json!({"r":"hello","v":1,"term":"tern","apc":65536,"credits":credits,"cols":100});
        format!("\x1b_tsp;r;{hello}\x1b\\").into_bytes()
    }

    fn ack_of(s: u64) -> Vec<u8> {
        format!("\x1b_tsp;e;{{\"ev\":\"ack\",\"sf\":\"s1\",\"s\":{s}}}\x1b\\").into_bytes()
    }

    fn view(text: &str) -> View<()> {
        View::new().main([tern_sdk::Node::<()>::from(ui::text(text.to_owned()).key("t"))])
    }

    /// A session over a counted fake: its peer, the frames, the session.
    fn counted(credits: u32, waker: Option<Waker>) -> (Rc<RefCell<Peer>>, Frames, Session<()>) {
        let peer = Rc::new(RefCell::new(Peer { input: [hello(credits)].into(), ..Peer::default() }));
        let frames = Frames::default();
        let session =
            Session::with_terminal(Counted::new(Fake(peer.clone(), waker), frames.clone()), Options::new().app("collab").record(None)).unwrap().unwrap();
        (peer, frames, session)
    }

    /// Frames count once each, a chunked one too; a blob, a stylesheet
    /// and a raw write do not count; the counted session writes what an
    /// uncounted one does and keeps its terminal's waker.
    #[test]
    fn a_frame_counts_once_and_nothing_else_counts() {
        let waker = Waker::new().unwrap();
        let (peer, frames, mut s) = counted(1000, Some(waker));
        assert!(s.waker().is_some());
        let sf = s.open(SurfaceOptions::inline()).unwrap();
        s.stylesheet(sf, "collab", Some(".x { color: red }")).unwrap();
        s.blob(vec![1, 2, 3], Some("image/png")).unwrap();
        s.write_raw(b"\x1b]7501;state=idle\x1b\\").unwrap();
        assert_eq!(frames.seen("s1"), None);
        s.render(sf, view("one")).unwrap();
        assert_eq!(frames.seen("s1").map(|f| (f.written, f.acked, f.acked_at)), Some((1, 0, None)));
        // a frame over the apc limit goes in chunks, counted once
        s.render(sf, view(&"x".repeat(200_000))).unwrap();
        let chunks = peer.borrow().writes.last().map(|w| find_all(w, FRAME)).unwrap();
        assert!(chunks > 2, "{chunks}");
        assert_eq!(frames.seen("s1").map(|f| f.written), Some(2));
        s.render(sf, view("three")).unwrap();
        assert_eq!(frames.seen("s1").map(|f| f.written), Some(3));
        // the same writes as a session without the count
        let plain = Rc::new(RefCell::new(Peer { input: [hello(1000)].into(), ..Peer::default() }));
        let mut u: Session<()> = Session::with_terminal(Fake(plain.clone(), None), Options::new().app("collab").record(None)).unwrap().unwrap();
        let sf = u.open(SurfaceOptions::inline()).unwrap();
        u.stylesheet(sf, "collab", Some(".x { color: red }")).unwrap();
        u.blob(vec![1, 2, 3], Some("image/png")).unwrap();
        u.write_raw(b"\x1b]7501;state=idle\x1b\\").unwrap();
        for text in ["one", &"x".repeat(200_000), "three"] {
            u.render(sf, view(text)).unwrap();
        }
        assert!(peer.borrow().writes == plain.borrow().writes);
    }

    fn find_all(hay: &[u8], needle: &[u8]) -> usize {
        hay.windows(needle.len()).filter(|w| *w == needle).count()
    }

    /// An ack read whole, and one a read cut in two: each counts with the
    /// time of the read that ended it; another event is no ack.
    #[test]
    fn an_ack_cut_between_two_reads_counts_once_whole() {
        let (peer, frames, mut s) = counted(1, None);
        let sf = s.open(SurfaceOptions::inline()).unwrap();
        s.render(sf, view("one")).unwrap();
        s.render(sf, view("two")).unwrap();
        // out of credits: the second waits
        assert_eq!(frames.seen("s1").map(|f| f.written), Some(1));
        peer.borrow_mut().input.push_back(ack_of(1));
        let before = Instant::now();
        s.pump(Duration::ZERO).unwrap();
        let seen = frames.seen("s1").unwrap();
        assert_eq!((seen.written, seen.acked), (2, 1));
        assert!(seen.acked_at.is_some_and(|at| at >= before));
        let ack = ack_of(2);
        for cut in [3, EVENT.len() + 5, ack.len() - 1] {
            let mut c = Counted::new(Fake(Rc::default(), None), frames.clone());
            c.read_acks(&ack[..cut], Instant::now());
            assert_eq!(frames.seen("s1").map(|f| f.acked), Some(1), "{cut}");
            let at = Instant::now();
            c.read_acks(&ack[cut..], at);
            assert_eq!(frames.seen("s1").map(|f| (f.acked, f.acked_at)), Some((2, Some(at))), "{cut}");
            frames.0.lock().unwrap().all[0].seen.acked = 1;
        }
        let mut c = Counted::new(Fake(Rc::default(), None), frames.clone());
        c.read_acks(b"keys\x1b_tsp;e;{\"ev\":\"visible\",\"sf\":\"s1\",\"visible\":true,\"s\":9}\x1b\\", Instant::now());
        c.read_acks(b"\x1b_tsp;e;{\"ev\":\"visible\",\"sf\":\"s1\",\"s\":9,\"x\":\"ack\"}\x1b\\", Instant::now());
        assert_eq!(frames.seen("s1").map(|f| f.acked), Some(1));
    }

    /// Frames of a shown surface not acked for 5 s: one line with the
    /// counts, none again while it lasts, one when an ack ends it naming
    /// the input before the ack; a hidden surface's stall writes nothing,
    /// but input while hidden writes one line till it shows again.
    #[test]
    fn a_stall_writes_a_line_when_it_starts_and_one_when_it_ends() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("collab.log");
        let target = crate::platform::log::Target::open(&log).unwrap();
        let _scope = target.enter();
        let lines = || std::fs::read_to_string(&log).unwrap_or_default().lines().map(str::to_owned).collect::<Vec<_>>();
        let (peer, frames, mut s) = counted(1, None);
        let sf = s.open(SurfaceOptions::inline()).unwrap();
        let mut watch = Watch::default();
        for text in ["one", "two", "three"] {
            watch.rendering(frames.seen("s1"));
            s.render(sf, view(text)).unwrap();
            watch.rendered(frames.seen("s1"));
        }
        let start = Instant::now();
        watch.check(frames.seen("s1"), start + STALL / 2, true);
        // hidden: no line however long
        watch.check(frames.seen("s1"), start + Duration::from_secs(60), false);
        assert!(lines().is_empty(), "{:?}", lines());
        watch.check(frames.seen("s1"), start + STALL * 2, true);
        watch.check(frames.seen("s1"), start + STALL * 3, true);
        let said = lines();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("Tern frames wait for an ack: for=") && said[0].contains("unacked=1 held=2 visible=true last_input_ms=none"), "{said:?}");
        watch.input("key", Instant::now(), true);
        peer.borrow_mut().input.push_back(ack_of(1));
        s.pump(Duration::ZERO).unwrap();
        watch.check(frames.seen("s1"), Instant::now(), true);
        let said = lines();
        assert_eq!(said.len(), 2, "{said:?}");
        assert!(said[1].contains("Tern acked again after") && said[1].ends_with("input before the ack=key"), "{said:?}");
        // the frame the ack let out waits, not stalled yet
        watch.check(frames.seen("s1"), Instant::now(), true);
        assert_eq!(lines().len(), 2);
        watch.input("key", Instant::now(), false);
        watch.input("msg", Instant::now(), false);
        watch.check(frames.seen("s1"), Instant::now(), true);
        watch.input("key", Instant::now(), false);
        let said = lines();
        assert_eq!(said.iter().filter(|l| l.contains("Tern input while hidden: ")).count(), 2, "{said:?}");
        assert!(said[2].ends_with("Tern input while hidden: key"), "{said:?}");
    }

    #[test]
    fn a_hidden_preview_does_not_spend_the_stall_budget() {
        let (frames, mut watch) = (Frames::default(), Watch::default());
        let hidden = Instant::now();
        frames.wrote("s1", 1, hidden);
        let visible = hidden + STALL * 5;
        assert_eq!(watch.due(frames.seen("s1"), false), None);
        watch.resumed(visible);
        assert_eq!(watch.due(frames.seen("s1"), true), Some(visible + STALL));
        watch.check(frames.seen("s1"), visible, true);
        assert!(watch.stalled.is_none());
        frames.acked("s1", 1, visible + STALL / 2);
        assert_eq!(watch.due(frames.seen("s1"), true), None);
    }

    /// A frame head or an ack that cannot be read: no count is given from
    /// then on, so no caller takes an old count for a new frame.
    #[test]
    fn a_frame_or_ack_not_read_gives_no_count_after() {
        let frames = Frames::default();
        assert!(!frames.tracking());
        let mut c = Counted::new(Fake(Rc::default(), None), frames.clone());
        assert!(frames.tracking());
        assert_eq!(frames.seen("s1"), None);
        c.write(b"\x1b_tsp;f;{\"sf\":\"s1\",\"s\":1,\"ops\":[]}\x1b\\").unwrap();
        assert_eq!(frames.seen("s1").map(|f| f.written), Some(1));
        c.write(b"\x1b_tsp;f;{\"s\":2,\"sf\":\"s1\",\"ops\":[]}\x1b\\").unwrap();
        assert_eq!(frames.seen("s1"), None);
        assert!(!frames.tracking());
        c.write(b"\x1b_tsp;f;{\"sf\":\"s1\",\"s\":3,\"ops\":[]}\x1b\\").unwrap();
        assert_eq!(frames.seen("s1"), None);
        let frames = Frames::default();
        let mut c = Counted::new(Fake(Rc::default(), None), frames.clone());
        c.write(b"\x1b_tsp;f;{\"sf\":\"s1\",\"s\":1,\"ops\":[]}\x1b\\").unwrap();
        c.read_acks(b"\x1b_tsp;e;{\"ev\":\"ack\",\"sf\":\"s1\",\"s\":\"one\"}\x1b\\", Instant::now());
        assert_eq!(frames.seen("s1"), None);
        assert!(!frames.tracking());
    }

    /// Frames that go out faster than STALL, each acked a frame behind:
    /// the oldest waits less than STALL, so nothing stalls.
    #[test]
    fn acks_a_frame_behind_are_no_stall() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("collab.log");
        let target = crate::platform::log::Target::open(&log).unwrap();
        let _scope = target.enter();
        let (frames, mut watch, start) = (Frames::default(), Watch::default(), Instant::now());
        for s in 1..20u32 {
            let at = start + STALL / 2 * s;
            frames.wrote("s1", u64::from(s), at);
            if s > 1 {
                frames.acked("s1", u64::from(s) - 1, at);
            }
            watch.check(frames.seen("s1"), at + STALL / 3, true);
        }
        assert_eq!(frames.seen("s1").map(|f| f.written - f.acked), Some(1));
        assert_eq!(std::fs::read_to_string(&log).unwrap_or_default(), "");
    }
}
