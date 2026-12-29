use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{session_env, sessions};
use crate::platform::paths::{Paths, canonical};
use crate::runtime::member::AgentEvent;

/// The two UUIDs Collab keeps before it starts a new task conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FirstTurn {
    session_id: String,
    message_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FirstDelivery {
    /// No matching row. This does not prove that Claude never got the input.
    Missing,
    Present,
    /// The file cannot establish delivery, for example if a row is cut short.
    Uncertain,
}

impl FirstTurn {
    pub fn generate() -> io::Result<Self> {
        Self::new(crate::platform::uuid()?, crate::platform::uuid()?)
    }

    pub fn new(session_id: String, message_id: String) -> io::Result<Self> {
        if !sessions::is_id(&session_id) || !sessions::is_id(&message_id) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid Claude task conversation UUID"));
        }
        Ok(Self { session_id, message_id })
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn message_id(&self) -> &str {
        &self.message_id
    }

    pub(super) fn folder(paths: &Paths, name: &str, cwd: &Path) -> io::Result<PathBuf> {
        let cwd = canonical(cwd)?;
        let config = session_env::member_config(paths, name, &cwd).ok_or_else(|| io::Error::other("could not locate Claude Code's config directory"))?;
        Ok(sessions::folder(&config, &cwd))
    }

    pub(crate) fn delivery(&self, paths: &Paths, name: &str, cwd: &Path) -> io::Result<FirstDelivery> {
        sessions::first_delivery(&Self::folder(paths, name, cwd)?, self)
    }

    pub(crate) fn transcript(paths: &Paths, name: &str, cwd: &Path, session: &str) -> io::Result<PathBuf> {
        if !sessions::is_id(session) {
            return Err(io::Error::other("invalid Claude Code session UUID"));
        }
        Ok(Self::folder(paths, name, cwd)?.join(format!("{session}.jsonl")))
    }

    pub(crate) fn preserved_messages(path: &Path, session: &str, boundary: &str, anchor: &str) -> io::Result<String> {
        sessions::preserved_messages(path, session, boundary, anchor)
    }

    // Claude Code 2.1.358, with --replay-user-messages. The init also
    // names its input UUIDs but can precede any durable user row.
    fn acknowledges(&self, m: &Value) -> bool {
        m["session_id"] == self.session_id
            && m["parent_tool_use_id"].is_null()
            && match m["type"].as_str() {
                Some("user") => m["isReplay"] == true && m["uuid"] == self.message_id && m["message"]["role"] == "user",
                Some("result") => m["user_message_uuids"].as_array().is_some_and(|ids| ids.iter().any(|id| id == &self.message_id)),
                _ => false,
            }
    }

    /// Only a trial process observes this protocol. Leave its ordinary parser alone.
    pub(super) fn observe(
        self,
        mut parse: impl FnMut(Value) -> Vec<AgentEvent>,
        mut saved: impl FnMut(&FirstTurn) -> bool,
    ) -> impl FnMut(Value) -> Vec<AgentEvent> {
        let mut waiting = Some(self);
        move |m| {
            // Replay can arrive before Claude appends the user row. A
            // result lets us check again; restart checks the file itself.
            let ack = waiting.as_ref().is_some_and(|first| first.acknowledges(&m) && saved(first));
            let mut out = parse(m);
            if ack && let Some(FirstTurn { session_id, message_id }) = waiting.take() {
                // Offer delivery before a result can end the first turn.
                out.insert(0, AgentEvent::TaskFirstMessage { session_id, message_id });
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::Launch;
    use crate::harness::claude::launch::{member, member_with_first};
    use serde_json::json;

    fn first() -> FirstTurn {
        FirstTurn::new("aaaaaaaa-aaaa-4aaa-aaaa-aaaaaaaaaaaa".into(), "bbbbbbbb-bbbb-4bbb-bbbb-bbbbbbbbbbbb".into()).unwrap()
    }

    #[test]
    fn a_task_start_adds_only_the_session_uuid_to_ordinary_launch() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
        let l = Launch {
            name: "ann",
            dir: dir.path(),
            paths: &paths,
            model: Some("sonnet"),
            effort: None,
            speed: None,
            session: None,
            origin: None,
            rewind_at: None,
            place: "here",
            mode: "default",
            edits: false,
            group: Some("fake group"),
            hub: None,
        };
        let first = first();
        let (ordinary, brief, blocked, note) = member(&l).unwrap();
        let (task, task_brief, task_blocked, task_note) = member_with_first(&l, Some(&first)).unwrap();
        assert_eq!((task_brief, task_blocked, task_note), (brief, blocked, note));
        assert_eq!(task.get_envs().collect::<Vec<_>>(), ordinary.get_envs().collect::<Vec<_>>());
        assert_eq!(task.get_program(), ordinary.get_program());
        assert_eq!(task.get_current_dir(), ordinary.get_current_dir());
        let mut args: Vec<_> = task.get_args().collect();
        let at = args.iter().position(|arg| *arg == "--session-id").unwrap();
        assert_eq!(args.remove(at + 1), first.session_id());
        args.remove(at);
        assert_eq!(args, ordinary.get_args().collect::<Vec<_>>());
    }

    #[test]
    fn recovery_needs_an_exact_saved_user_row() {
        let dir = tempfile::tempdir().unwrap();
        let first = first();
        let delivery = || sessions::first_delivery(dir.path(), &first).unwrap();
        let path = dir.path().join(format!("{}.jsonl", first.session_id()));
        assert_eq!(delivery(), FirstDelivery::Missing);
        let mut row = json!({"type":"user","message":{"role":"user","content":"offline task"},"sessionId":first.session_id(),"uuid":first.message_id()});
        std::fs::write(&path, row.to_string()).unwrap();
        assert_eq!(delivery(), FirstDelivery::Uncertain);
        std::fs::write(&path, format!("{row}\n")).unwrap();
        assert_eq!(delivery(), FirstDelivery::Present);
        row["uuid"] = json!(first.session_id());
        std::fs::write(&path, format!("{row}\n")).unwrap();
        assert_eq!(delivery(), FirstDelivery::Missing);
        row["uuid"] = json!(first.message_id());
        row["sessionId"] = json!(first.message_id());
        std::fs::write(&path, format!("{row}\n")).unwrap();
        assert_eq!(delivery(), FirstDelivery::Missing);
        assert!(FirstTurn::new("../worktrees/ann".into(), first.message_id).is_err());
    }

    #[test]
    fn a_saved_first_message_blocks_the_agents_new_launch() {
        use crate::agents::{Agent, Options};

        let dir = tempfile::tempdir().unwrap();
        let cwd = canonical(dir.path()).unwrap();
        let mut paths = Paths::new(cwd.clone(), dir.path().join("sock"));
        paths.data = cwd.join("data");
        std::fs::create_dir_all(paths.data.join("env")).unwrap();
        let config = cwd.join("config");
        std::fs::write(paths.data.join("env/ann"), format!("CLAUDE_CONFIG_DIR={}\n", config.display())).unwrap();
        let folder = sessions::folder(&config, &cwd);
        std::fs::create_dir_all(&folder).unwrap();
        let first = first();
        let row = json!({"type":"user","message":{"role":"user","content":"offline task"},"sessionId":first.session_id(),"uuid":first.message_id()});
        std::fs::write(folder.join(format!("{}.jsonl", first.session_id())), format!("{row}\n")).unwrap();
        let mut agent = Agent::new("ann", cwd, None, None);
        let opts = Options { model: Some("sonnet".into()), human: "user".into(), permission_mode: None, name: None, resume: Vec::new(), hub: None };
        let (tx, _) = std::sync::mpsc::channel();
        assert_eq!(agent.task_conversation_delivery(&paths, &first).unwrap(), FirstDelivery::Present);
        let err = agent.start_task_conversation(&paths, &opts, 0, &tx, &first, Box::new(|_| panic!("duplicate send"))).unwrap_err();
        assert!(err.to_string().contains("already received"), "{err}");
    }

    #[test]
    fn only_the_main_sessions_exact_replay_or_result_acknowledges_once() {
        let first = first();
        let replay = json!({"type":"user","session_id":first.session_id(),"uuid":first.message_id(),"isReplay":true,"message":{"role":"user"}});
        let result = json!({"type":"result","session_id":first.session_id(),"user_message_uuids":[first.message_id()]});
        let ack = |events: Vec<AgentEvent>| matches!(events.first(), Some(AgentEvent::TaskFirstMessage { session_id, message_id }) if session_id == first.session_id() && message_id == first.message_id());
        let mut parse = first.clone().observe(|_| Vec::new(), |_| true);
        let mut nested = replay.clone();
        nested["parent_tool_use_id"] = json!("other-call");
        assert!(parse(nested).is_empty());
        let mut elsewhere = replay.clone();
        elsewhere["session_id"] = json!(first.message_id());
        assert!(parse(elsewhere).is_empty());
        assert!(ack(parse(replay.clone())));
        assert!(parse(result.clone()).is_empty());
        let mut present = false;
        let mut parse = first.clone().observe(|_| vec![AgentEvent::Exited], |_| std::mem::replace(&mut present, true));
        assert!(!ack(parse(replay.clone())), "replay without the saved user row");
        assert!(ack(parse(result)));
        assert!(!ack(parse(replay)));
    }

    #[cfg(unix)]
    #[test]
    fn stopping_before_the_first_wake_never_records_or_sends_it() {
        use crate::agents::{Agent, Status};
        use crate::harness::claude::Claude;
        use std::{
            process::{Command, Stdio},
            sync::mpsc,
            time::{Duration, Instant},
        };

        let mut cmd = Command::new("sh");
        cmd.args(["-c", "IFS= read -r message; test -z \"$message\""]).stdin(Stdio::piped()).stdout(Stdio::piped());
        crate::platform::proc::own_session(&mut cmd);
        let mut child = cmd.spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        let mut proc = Claude::new(child, stdin, "task-before-send").unwrap();
        proc.first = Some((first().message_id, Box::new(|_| panic!("write gate ran after stop"))));
        proc.listen(stdout, 0, tx, super::super::events).unwrap();
        let mut agent = Agent::new("ann", PathBuf::new(), None, None);
        agent.run_on(Box::new(proc));
        agent.status = Status::Idle;
        agent.joining = Some(Instant::now());
        agent.queue.push((0, "ordinary wake".into()));
        agent.interrupt().unwrap();
        assert!(agent.stopped && agent.joining.is_some());
        assert!(matches!(rx.recv_timeout(Duration::from_secs(2)).unwrap().1, AgentEvent::Exited));
        agent.joining = None;
        assert!(agent.flush(0, || None).is_err(), "a late join cannot send to the stopped process");
    }

    #[cfg(unix)]
    #[test]
    fn a_stop_during_the_first_run_follows_one_saved_uuid() {
        use crate::harness::{Harness, claude::Claude};
        use std::{
            process::{Command, Stdio},
            sync::mpsc,
            time::Duration,
        };

        let first = first();
        let script = r#"
            IFS= read -r first
            case "$first" in *'"uuid":"'"$1"'"'*) ;; *) exit 2;; esac
            case "$first" in *'"content":"offline task with a record"'*) ;; *) exit 3;; esac
            printf '{"type":"user","isReplay":true,"uuid":"%s","session_id":"%s","message":{"role":"user","content":"offline task"}}\n' "$1" "$2"
            IFS= read -r stop
            case "$stop" in *'"subtype":"interrupt"'*) ;; *) exit 4;; esac
            printf '{"type":"result","session_id":"%s","user_message_uuids":["%s"]}\n' "$2" "$1"
            IFS= read -r next
            case "$next" in *'"uuid"'*) exit 5;; *'"content":"ordinary wake"'*) ;; *) exit 6;; esac
            printf '%s\n' '{"type":"result"}'
        "#;
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script, "fixture", first.message_id(), first.session_id()]).stdin(Stdio::piped()).stdout(Stdio::piped());
        crate::platform::proc::own_session(&mut cmd);
        let mut child = cmd.spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let mut proc = Claude::new(child, stdin, "task-first-send").unwrap();
        let (tx, rx) = mpsc::channel();
        let (saved, record) = mpsc::channel();
        proc.first = Some((
            first.message_id().to_owned(),
            Box::new(move |text| {
                saved.send(text.to_owned()).unwrap();
                Ok(format!("{text} with a record"))
            }),
        ));
        proc.listen(stdout, 0, tx, first.clone().observe(super::super::events, |_| true)).unwrap();
        assert!(proc.compact().is_err());
        assert!(proc.ask_context().is_err());
        proc.send_user("offline task", None).unwrap();
        let next = || rx.recv_timeout(Duration::from_secs(2)).unwrap().1;
        assert!(
            matches!(next(), AgentEvent::TaskFirstMessage { session_id, message_id } if session_id == first.session_id() && message_id == first.message_id())
        );
        assert_eq!(record.try_recv().unwrap(), "offline task");
        proc.interrupt().unwrap();
        assert!(matches!(next(), AgentEvent::TurnEnd { .. }));
        proc.send_user("ordinary wake", None).unwrap();
        assert!(matches!(next(), AgentEvent::TurnEnd { .. }));
        assert!(matches!(next(), AgentEvent::Exited));
    }
}
