//! `post` with `to`: a member's message to the group of another project on
//! this machine. The person approves each one on a card. Then this group's
//! server sends it over the socket of that group (`foreign` takes it there).
//! No approval is stored, so a restart sends nothing again.

use super::*;
use crate::mcp_tools::Approval;
use crate::runtime::approval_card;
use crate::runtime::member::AgentEvent;
use crate::store::OutsidePost;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

pub(super) const UNSUPPORTED: &str =
    "Collab on Windows cannot send a message to another group. Nothing was sent. Ask the person to give the message to that group.";
pub(super) const NO_REPLY_TO: &str = "Omit reply_to with to: message ids belong to one group. Nothing was sent. Post again without reply_to.";
pub(super) const TOO_LONG: &str = "The message is longer than 16 KiB. The person cannot check it on a card. Nothing was sent. Send a shorter message.";
pub(super) const HIDDEN: &str = "The message has control characters that the approval card cannot show. Nothing was sent. Remove them, then post again.";
pub(super) const SECRET: &str =
    "The message has a secret, such as a token or a key. The approval card does not show secrets. Nothing was sent. Remove it, then post again.";
pub(super) const RELATIVE: &str = "Give to as the absolute path of a folder on this machine. For your own group, omit to. Nothing was sent.";
pub(super) const SAME_GROUP: &str = "That folder belongs to your own group. Nothing was sent. Post again without to.";
pub(super) const STOPPED: &str = "The person stopped the post. Nothing was sent.";
pub(super) const DENIED: &str = "The person denied this message. Nothing was sent. Do not send it again unless the person asks for it.";
pub(super) const PENDING: &str = "The card is waiting. Collab sends the message when the person approves it and tells you the result. Do not post it again.";
pub(super) const NO_SCREEN: &str = "No screen can show the approval card. Nothing was sent. Ask the person to open Collab.";
pub(super) const MOVED: &str = "The folder belongs to another project now than on the card. Nothing was sent. Post again.";
pub(super) const UNCERTAIN: &str = "Collab could not confirm that the message arrived. It can be there. Do not send it again. Tell the person.";

/// The most bytes of text: the person reads all of it on the card.
pub(super) const TEXT_MAX: usize = 16 << 10;
const CARD_TIME: Duration = if cfg!(test) { Duration::from_secs(3) } else { approval_card::WAIT };
/// How long the other group may take to answer the header.
const HEAD_TIME: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 10 });
/// The same for the text: longer than that group waits for it.
const CONFIRM_TIME: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 35 });
/// How often a wait on the socket looks at the stop.
const SLICE: Duration = Duration::from_millis(50);
/// More than any answer of a group.
const ANSWER_MAX: usize = 64 << 10;

/// The member that sends, and its group.
pub(super) struct Sender<'a> {
    pub hub: &'a Arc<Hub>,
    pub root: &'a Path,
    pub data: &'a Path,
    pub name: &'a str,
}

type ResultText = Result<String, String>;

struct Live {
    stopped: AtomicBool,
    reply: Mutex<Option<mpsc::Sender<ResultText>>>,
}

/// The screen holds this until the person answers. No worker waits on it.
pub(crate) struct Answer {
    hub: Arc<Hub>,
    root: PathBuf,
    data: PathBuf,
    post: OutsidePost,
    live: Option<Arc<Live>>,
}

impl Answer {
    pub(crate) fn send(self, approval: Approval) -> io::Result<()> {
        thread::Builder::new().name("outside-post".into()).spawn(crate::platform::log::inherit(move || self.run(approval))).map(drop)
    }

    pub(super) fn run(self, approval: Approval) {
        let id = self.post.id;
        let stopped = || self.hub.is_stopping() || self.live.as_ref().is_some_and(|live| live.stopped.load(Ordering::Acquire));
        let take_reply = || self.live.as_ref().and_then(|live| live.reply.lock().unwrap_or_else(|e| e.into_inner()).take());
        if matches!(approval, Approval::Deny) {
            let reply = take_reply();
            let note = reply.is_none().then(|| format!("Post to {}: {DENIED}", self.post.project));
            let result = self.hub.deny_outside_post(&self.post, note.as_deref(), stopped);
            let why = match &result {
                Ok(true) => DENIED.into(),
                Ok(false) => STOPPED.into(),
                Err(error) => format!("Could not close the pending post: {error}"),
            };
            if let Some(reply) = reply {
                let _ = reply.send(Err(why));
            } else if result.is_err() {
                crate::log!("collab: {why}");
            }
            return;
        }
        let taken = self.hub.write_until(stopped, |s| s.take_outside_post(id));
        let sending = matches!(&taken, Some(Ok(true)));
        let reply = take_reply();
        let mut note = None;
        let result = match taken {
            Some(Ok(true)) => {
                let from = Sender { hub: &self.hub, root: &self.root, data: &self.data, name: &self.post.member };
                deliver(&from, &self.post, &stopped, &mut note)
            }
            None | Some(Ok(false)) => Err(STOPPED.into()),
            Some(Err(error)) => Err(format!("Could not open the pending post: {error}")),
        };
        if sending {
            let late = reply.is_none();
            if note.is_none()
                && let Err(why) = &result
                && (late || why == UNCERTAIN)
            {
                note = Some(format!("Post to {}: {why}", self.post.project));
            }
            if let Err(error) = self.hub.finish_outside_post(id, &self.post.member, note.as_deref(), late) {
                crate::log!("collab: could not finish a post to another project: {error}");
            }
        }
        if let Some(reply) = reply {
            let _ = reply.send(result);
        }
    }
}

/// Shows a saved request without delivering its message.
fn show(hub: &Arc<Hub>, root: &Path, data: &Path, post: OutsidePost, live: Option<Arc<Live>>) -> bool {
    use crate::runtime::forward::Card;
    let member = post.member.clone();
    let event =
        AgentEvent::OutsideAsk { request_id: format!("outside:{}", post.id), project: post.project.clone(), text: post.body.clone(), at: post.at.clone() };
    let answer = Answer { hub: hub.clone(), root: root.into(), data: data.into(), post, live };
    hub.forwarded(&member, Card::Outside { event: Box::new(event), answer: Box::new(answer) })
}

pub(crate) fn restore(hub: &Arc<Hub>, paths: &Paths) -> stoolap::Result<()> {
    for post in hub.read(|s| s.outside_posts())? {
        if post.sending {
            let note = format!("Post to {}: {UNCERTAIN}", post.project);
            hub.finish_outside_post(post.id, &post.member, Some(&note), true)?;
        } else {
            show(hub, &paths.root, &paths.data, post, None);
        }
    }
    Ok(())
}

/// Err: why nothing was sent, or that it is not known.
pub(super) fn post(from: &Sender, to: &str, body: &str, stop: &dyn Fn() -> bool) -> Result<String, String> {
    if !crate::platform::proc::RECORDS_SERVERS {
        return Err(UNSUPPORTED.into());
    }
    // what the card shows, what goes, and what the other group keeps
    let text = body.trim();
    if text.len() > TEXT_MAX {
        return Err(TOO_LONG.into());
    }
    // the two joiners are part of words and emoji
    if text.chars().any(|c| crate::text::hidden(c) && !matches!(c, '\n' | '\t' | '\u{200c}' | '\u{200d}')) {
        return Err(HIDDEN.into());
    }
    if crate::text::secrets::mask(text) != text {
        return Err(SECRET.into());
    }
    let target = find(from.data, to)?;
    let key = group_key(&target)?;
    let current = || stop() || from.hub.is_stopping();
    let saved = from.hub.write_until(current, |s| s.keep_outside_post(from.name, to, &shown(&target.root), &key, text));
    let Some(post) = saved.ok_or(STOPPED)?.map_err(|e| e.to_string())? else { return Ok(PENDING.into()) };
    let id = post.id;
    let (reply, rx) = mpsc::channel();
    let live = Arc::new(Live { stopped: AtomicBool::new(false), reply: Mutex::new(Some(reply)) });
    if !show(from.hub, from.root, from.data, post, Some(live.clone())) {
        from.hub.write(|s| s.withdraw_outside_post(id)).map_err(|e| e.to_string())?;
        return Err(NO_SCREEN.into());
    }
    let until = Instant::now() + CARD_TIME;
    loop {
        if from.hub.is_stopping() {
            return Ok(PENDING.into());
        }
        if stop() {
            live.stopped.store(true, Ordering::Release);
            let request_id = format!("outside:{id}");
            if from.hub.write(|s| s.withdraw_outside_post(id)).map_err(|e| e.to_string())? {
                from.hub.forwarded(from.name, crate::runtime::forward::Card::Closed { request_id, expired: false });
                return Err(STOPPED.into());
            }
            live.reply.lock().unwrap_or_else(|e| e.into_inner()).take();
            return rx.try_recv().unwrap_or_else(|_| Err(UNCERTAIN.into()));
        }
        if Instant::now() >= until && live.reply.lock().unwrap_or_else(|e| e.into_inner()).take().is_some() {
            return Ok(PENDING.into());
        }
        match rx.recv_timeout(SLICE) {
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(PENDING.into()),
        }
    }
}

fn deliver(from: &Sender, post: &OutsidePost, stop: &dyn Fn() -> bool, note: &mut Option<String>) -> ResultText {
    if stop() {
        return Err(UNCERTAIN.into());
    }
    let now = find(from.data, &post.target)?;
    if shown(&now.root) != post.project || group_key(&now)? != post.group_key {
        return Err(MOVED.into());
    }
    let sent = send(&now, from, &post.body, stop).map_err(|error| if error == STOPPED { UNCERTAIN.into() } else { error })?;
    let (project, text) = (&post.project, &post.body);
    *note = Some(match sent {
        Some(id) => format!("@{} posted #{id} to the group of {project}:\n\n{text}", from.name),
        None => format!("@{} sent this to the group of {project}, and it did not confirm it:\n\n{text}", from.name),
    });
    let id = sent.ok_or(UNCERTAIN)?;
    Ok(format!("Posted #{id} in the group of {}. The number belongs to that group.", folder(&now.root)))
}

fn group_key(paths: &Paths) -> Result<String, String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let db = std::fs::metadata(paths.data.join("db")).map_err(|_| MOVED)?;
        Ok(format!("{}:{}", db.dev(), db.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = paths;
        Err(UNSUPPORTED.into())
    }
}

/// The running group that has the folder `to`, if it is not that of `own`.
fn find(own: &Path, to: &str) -> Result<Paths, String> {
    use crate::platform::paths::canonical;
    let dir = Path::new(to);
    if !dir.is_absolute() {
        return Err(RELATIVE.into());
    }
    let group = Paths::near(dir).map_err(|e| format!("Collab cannot open the folder {to}: {e}. Nothing was sent. Correct the path."))?;
    if canonical(&group.data).is_ok_and(|data| canonical(own).is_ok_and(|own| own == data)) {
        return Err(SAME_GROUP.into());
    }
    let root = shown(&group.root);
    if !group.data.join("db").exists() {
        return Err(format!("No Collab group has the folder {root}. Nothing was sent. Ask the person for the project's folder."));
    }
    group.running().ok_or_else(|| format!("The group of {root} does not run. Nothing was sent. Ask the person to start it."))
}

/// A project's folder as one line that hides nothing.
fn shown(root: &Path) -> String {
    let mut line = String::new();
    for c in root.to_string_lossy().chars() {
        if crate::text::hidden(c) {
            line.extend(c.escape_default());
        } else {
            line.push(c);
        }
    }
    line
}

/// The folder's name: all that the other group gets of this project.
fn folder(root: &Path) -> String {
    root.file_name().map_or("project".into(), |name| shown(Path::new(name)))
}

/// The message's id there. None: the text went and no answer came. Err: why
/// nothing was written there.
fn send(target: &Paths, from: &Sender, text: &str, stop: &dyn Fn() -> bool) -> Result<Option<i64>, String> {
    let root = shown(&target.root);
    let lost = || format!("The group of {root} did not answer. Nothing was sent. Post again later.");
    let stream = ipc::connect_now(&target.sock).map_err(|_| lost())?;
    ipc::read_timeout(&stream, Some(SLICE)).and_then(|()| ipc::write_timeout(&stream, Some(SLICE))).map_err(|_| lost())?;
    let mut line = Line { stream, answer: Vec::new(), stop };
    let head = [CLI, format!("{} post {} {}\n", from.name, text.len(), folder(from.root)).as_bytes()].concat();
    if line.write(&head, HEAD_TIME) {
        line.read(HEAD_TIME, |answer| answer.starts_with(b"ok\n"));
    }
    if stop() {
        return Err(STOPPED.into());
    }
    if !line.answer.starts_with(b"ok\n") {
        return Err(match line.refusal() {
            // the answer of a version without the command
            Some(r#"no command "post""#) => {
                format!("The group of {root} runs an older Collab that takes no message from another group. Nothing was sent. Ask the person to update it.")
            }
            Some(why) => format!("The other group refused the message: {why}"),
            None => lost(),
        });
    }
    // From here only the answer says what happened. A group that refuses the
    // text part way answers too, so read after a write that failed.
    line.answer.clear();
    line.write(text.as_bytes(), CONFIRM_TIME);
    if !line.read(CONFIRM_TIME, |_| false) {
        return Ok(None);
    }
    match line.refusal() {
        Some(why) => Err(format!("The other group refused the message: {why}")),
        None => Ok(std::str::from_utf8(&line.answer).ok().and_then(|answer| answer.strip_prefix('#')?.parse().ok())),
    }
}

/// The connection to the other group. Each wait ends with `stop`.
struct Line<'a> {
    stream: Stream,
    answer: Vec<u8>,
    stop: &'a dyn Fn() -> bool,
}

impl Line<'_> {
    fn refusal(&self) -> Option<&str> {
        std::str::from_utf8(&self.answer).ok()?.strip_prefix("error: ")
    }

    /// Whether all of `bytes` went.
    fn write(&mut self, mut bytes: &[u8], time: Duration) -> bool {
        let end = Instant::now() + time;
        while !bytes.is_empty() && !(self.stop)() && Instant::now() < end {
            match self.stream.write(bytes) {
                Ok(0) => return false,
                Ok(n) => bytes = &bytes[n..],
                Err(e) if again(&e) => {}
                Err(_) => return false,
            }
        }
        bytes.is_empty()
    }

    /// Adds to `answer` until it is `enough`. Whether the other end closed
    /// first: then `answer` is whole.
    fn read(&mut self, time: Duration, enough: impl Fn(&[u8]) -> bool) -> bool {
        let end = Instant::now() + time;
        let mut part = [0; 1024];
        while !enough(&self.answer) && !(self.stop)() && Instant::now() < end && self.answer.len() < ANSWER_MAX {
            match self.stream.read(&mut part) {
                Ok(0) => return true,
                Ok(n) => self.answer.extend_from_slice(&part[..n]),
                Err(e) if again(&e) => {}
                Err(_) => return false,
            }
        }
        false
    }
}

fn again(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted)
}
