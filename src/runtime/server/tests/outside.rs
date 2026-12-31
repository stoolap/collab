use super::super::outside::*;
use super::*;
use serde_json::{Value, json};

fn call(member: &mut Local, args: Value, stop: &AtomicBool) -> (String, bool) {
    member.call("post", Some(&serde_json::value::to_raw_value(&args).unwrap()), "1", stop)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
#[test]
fn a_post_to_another_project_is_refused_where_no_group_can_check_the_sender() {
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::new(temp.path().to_owned(), temp.path().join("s"));
    let (hub, server) = start(&paths).unwrap();
    let mut kite = Local::join(hub.clone(), &paths, "kite").unwrap();
    let to = temp.path().display().to_string();
    assert_eq!(call(&mut kite, json!({"kind":"finding","body":"Hi.","to":to}), &AtomicBool::new(false)), (UNSUPPORTED.into(), true));
    assert!(!mcp::Query::newest().posts_outside() && MEMBER_SAY.contains("cannot write to another group"));
    drop(kite);
    server.close().unwrap();
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod sent {
    use super::*;
    use crate::mcp_tools::Approval;
    use crate::platform::proc::PeerServer;
    use crate::runtime::forward::Card;
    use crate::runtime::member::AgentEvent;
    use crate::store::{FOREIGN, SENT};
    use std::sync::mpsc::Receiver;

    /// The project Paper Kite, whose member kite sends, and Green Fern.
    struct Trial {
        kite: Option<Local>,
        paths: Paths,
        hub: Arc<Hub>,
        servers: Vec<Server>,
        there: Paths,
        fern: Arc<Hub>,
        peer: Arc<Mutex<PeerServer>>,
        cards: Receiver<(String, Card)>,
        temp: tempfile::TempDir,
    }

    impl Trial {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            // SAFETY: nextest gives each test a process, and no thread runs yet.
            unsafe { std::env::set_var("COLLAB_HOME", temp.path().join("h")) };
            let peer = Arc::new(Mutex::new(PeerServer::Group));
            let group = |name: &str| {
                let root = temp.path().join(name);
                std::fs::create_dir(&root).unwrap();
                let paths = Paths::for_dir(&root).unwrap();
                let mut door = Door::new(&paths, ProjectOwner::acquire(&paths).unwrap()).unwrap();
                let fake = peer.clone();
                door.test_peer_server(move || *fake.lock().unwrap());
                let (hub, server) = start_behind(&paths, door, None).unwrap();
                hub.set_person("robin");
                (paths, hub, server)
            };
            let (paths, hub, server) = group("Paper Kite");
            let (there, fern, receiver) = group("Green Fern");
            fern.set_roster(vec!["moss".into(), "kite".into()]);
            let (tx, cards) = mpsc::channel();
            hub.set_forwarded(tx, false);
            let kite = Some(Local::join(hub.clone(), &paths, "kite").unwrap());
            Self { kite, paths, hub, servers: vec![server, receiver], there, fern, peer, cards, temp }
        }

        fn to(&self) -> String {
            self.there.root.display().to_string()
        }

        /// What the post gives, with the person's `answer` to its card.
        fn post(&mut self, body: &str, answer: impl FnOnce(&str, &str, Answer) + Send) -> (String, bool) {
            let to = self.to();
            let (kite, cards) = (self.kite.as_mut().unwrap(), &mut self.cards);
            std::thread::scope(|scope| {
                let call = scope.spawn(move || call(kite, json!({"kind":"finding","body":body,"to":to}), &AtomicBool::new(false)));
                let (member, card) = cards.recv_timeout(Duration::from_secs(5)).unwrap();
                let Card::Outside { event, answer: tx } = card else { panic!("no card") };
                let AgentEvent::OutsideAsk { project, text, .. } = *event else { panic!("another card") };
                assert_eq!(member, "kite");
                answer(&project, &text, *tx);
                call.join().unwrap()
            })
        }

        /// A post that gets no card.
        fn refused(&mut self, args: Value) -> String {
            let (text, error) = call(self.kite.as_mut().unwrap(), args, &AtomicBool::new(false));
            assert!(error && self.cards.try_recv().is_err(), "{text}");
            text
        }

        fn posts(hub: &Hub, kind: &str) -> Vec<Msg> {
            let mut all = Vec::new();
            hub.read(|s| s.messages_before(i64::MAX, 50, &mut all)).unwrap();
            all.retain(|m| m.kind == kind);
            all
        }

        fn nothing_sent(&self) {
            assert!(Self::posts(&self.fern, FOREIGN).is_empty());
            assert!(Self::posts(&self.hub, SENT).is_empty());
        }

        fn restart_sender(&mut self) {
            drop(self.kite.take());
            self.servers.remove(0).close().unwrap();
            let (hub, server) = start(&self.paths).unwrap();
            let (tx, cards) = mpsc::channel();
            hub.set_forwarded(tx, false);
            self.kite = Some(Local::join(hub.clone(), &self.paths, "kite").unwrap());
            self.hub = hub;
            self.cards = cards;
            self.servers.insert(0, server);
            restore(&self.hub, &self.paths).unwrap();
        }

        fn late_result(&self) -> String {
            let until = Instant::now() + Duration::from_secs(5);
            loop {
                let here = Self::posts(&self.hub, SENT);
                if let Some(post) = here.first() {
                    assert_eq!(here.len(), 1);
                    assert!(self.hub.read(|s| s.outside_posts()).unwrap().is_empty());
                    return post.body.clone();
                }
                assert!(Instant::now() < until, "the post got no result");
                thread::sleep(Duration::from_millis(20));
            }
        }

        /// Ends Green Fern's server; `serve` then answers on its socket, once.
        fn replace(&mut self, serve: impl FnOnce(BufReader<Stream>, Stream) + Send + 'static) -> thread::JoinHandle<Listener> {
            self.servers.pop().unwrap().close().unwrap();
            let listener = ipc::bind(&self.there.sock).unwrap();
            thread::spawn(move || {
                loop {
                    let stream = ipc::next(&listener).unwrap();
                    // a look whether the group runs closes at once and says
                    // nothing: macOS then takes no timeout
                    if ipc::read_timeout(&stream, Some(Duration::from_secs(10))).is_err() {
                        continue;
                    }
                    let mut reader = BufReader::new(ipc::clone(&stream).unwrap());
                    let mut head = String::new();
                    if reader.read_line(&mut head).is_ok_and(|n| n > 0) {
                        assert!(head.starts_with("collab-cli kite post "), "{head}");
                        serve(reader, stream);
                        return listener;
                    }
                }
            })
        }
    }

    impl Drop for Trial {
        fn drop(&mut self) {
            drop(self.kite.take());
            for server in self.servers.drain(..) {
                server.close().unwrap();
            }
        }
    }

    #[test]
    fn an_allowed_message_reaches_the_other_group_as_the_card_showed_it() {
        let mut trial = Trial::new();
        let (root, mut moss) = (trial.to(), Local::join(trial.fern.clone(), &trial.there, "moss").unwrap());
        let text = "@moss The export is ready.\n\n<!-- as it is --> See #12, task 3 and\t`total` 👩‍🔬.";
        let body = format!("\n {text} \n");
        let (answer, error) = trial.post(&body, |project, shown, tx| {
            assert_eq!((project, shown), (&*root, text));
            tx.send(Approval::Once).unwrap();
        });
        let there = Trial::posts(&trial.fern, FOREIGN);
        assert_eq!((there.len(), there[0].author.as_str(), there[0].body.as_str()), (1, "kite (Paper Kite)", text));
        assert_eq!((answer, error), (format!("Posted #{} in the group of Green Fern. The number belongs to that group.", there[0].id), false));
        let none = AtomicBool::new(false);
        assert!(moss.call("read", None, "1", &none).0.contains("another project"));
        // This group keeps who sent what to whom, and it wakes no one.
        let here = Trial::posts(&trial.hub, SENT);
        assert_eq!((here.len(), here[0].author.as_str()), (1, SYSTEM));
        assert_eq!(here[0].body, format!("@kite posted #{} to the group of {root}:\n\n{text}", there[0].id));
        drop(moss);
    }

    #[test]
    fn without_an_answer_that_allows_it_nothing_is_sent() {
        let mut trial = Trial::new();
        assert_eq!(trial.post("Hi.", |_, _, tx| tx.send(Approval::Deny).unwrap()), (DENIED.into(), true));
        assert_eq!(trial.post("Hi.", |_, _, tx| drop(tx)), (PENDING.into(), false));
        assert!(trial.cards.try_recv().is_err());
        trial.nothing_sent();
    }

    #[test]
    fn a_late_answer_sends_once_even_if_two_cards_are_answered() {
        let mut trial = Trial::new();
        let mut late = None;
        assert_eq!(trial.post("Hi.", |_, _, tx| late = Some(tx)), (PENDING.into(), false));
        let args = json!({"kind":"finding","body":"Hi.","to":trial.to()});
        assert_eq!(call(trial.kite.as_mut().unwrap(), args, &AtomicBool::new(false)), (PENDING.into(), false));
        assert!(trial.cards.try_recv().is_err());
        trial.nothing_sent();
        let asks = |trial: &Trial| {
            let mut out = String::new();
            trial.hub.read(|s| s.query("SELECT COALESCE(outcome, 'still pending') FROM asks WHERE source = 'post'", 1000, &mut out)).unwrap();
            out
        };
        assert!(asks(&trial).lines().skip(1).any(|line| line.contains("still pending")));
        restore(&trial.hub, &trial.paths).unwrap();
        let (_, Card::Outside { answer, .. }) = trial.cards.try_recv().unwrap() else { panic!("no restored card") };
        late.unwrap().send(Approval::Once).unwrap();
        answer.send(Approval::Once).unwrap();
        assert!(trial.late_result().contains("posted #"));
        let asks = asks(&trial);
        assert!(asks.contains("allowed") && !asks.lines().skip(1).any(|line| line.contains("still pending")));
        assert_eq!(Trial::posts(&trial.fern, FOREIGN).len(), 1);
    }

    #[test]
    fn a_late_denial_notifies_the_sender_once_even_if_two_cards_are_answered() {
        let mut trial = Trial::new();
        let mut late = None;
        assert_eq!(trial.post("Hi.", |_, _, tx| late = Some(tx)), (PENDING.into(), false));
        restore(&trial.hub, &trial.paths).unwrap();
        let (_, Card::Outside { answer, .. }) = trial.cards.try_recv().unwrap() else { panic!("no restored card") };
        late.unwrap().run(Approval::Deny);
        answer.run(Approval::Deny);
        assert!(trial.late_result().contains(DENIED));
        assert!(Trial::posts(&trial.fern, FOREIGN).is_empty());
        let mut out = String::new();
        trial.hub.read(|s| s.query("SELECT outcome FROM asks WHERE source = 'post'", 1000, &mut out)).unwrap();
        assert!(out.contains("denied"), "{out}");
    }

    #[test]
    fn a_restart_keeps_the_card_and_only_the_later_approval_sends() {
        let mut trial = Trial::new();
        assert_eq!(trial.post("Hi.", |_, _, _| {}), (PENDING.into(), false));
        trial.restart_sender();
        trial.nothing_sent();
        let (_, Card::Outside { event, answer }) = trial.cards.try_recv().unwrap() else { panic!("no restored card") };
        assert!(matches!(*event, AgentEvent::OutsideAsk { text, at, .. } if text == "Hi." && !at.is_empty()));
        answer.send(Approval::Once).unwrap();
        assert!(trial.late_result().contains("posted #"));
        assert_eq!(Trial::posts(&trial.fern, FOREIGN).len(), 1);
    }

    #[test]
    fn a_restart_after_an_approval_does_not_repeat_the_send() {
        let mut trial = Trial::new();
        assert_eq!(trial.post("Hi.", |_, _, _| {}), (PENDING.into(), false));
        let posts = trial.hub.read(|s| s.outside_posts()).unwrap();
        assert!(trial.hub.write(|s| s.take_outside_post(posts[0].id)).unwrap());
        trial.restart_sender();
        assert!(trial.cards.try_recv().is_err());
        assert!(trial.late_result().contains(UNCERTAIN));
        assert!(Trial::posts(&trial.fern, FOREIGN).is_empty());
    }

    #[test]
    fn a_late_approval_does_not_send_to_a_group_that_stopped() {
        let mut trial = Trial::new();
        let mut late = None;
        assert_eq!(trial.post("Hi.", |_, _, tx| late = Some(tx)), (PENDING.into(), false));
        trial.servers.pop().unwrap().close().unwrap();
        late.unwrap().send(Approval::Once).unwrap();
        assert!(trial.late_result().contains("does not run"));
    }

    #[test]
    fn a_stop_after_approval_keeps_an_uncertain_result_and_sends_no_body() {
        let mut trial = Trial::new();
        let (header, seen) = mpsc::channel();
        let cut = trial.replace(move |mut reader, _| {
            header.send(()).unwrap();
            let mut body = Vec::new();
            reader.read_to_end(&mut body).unwrap();
            assert!(body.is_empty());
        });
        let args = json!({"kind":"finding","body":"Hi.","to":trial.to()});
        let stop = AtomicBool::new(false);
        let (kite, cards) = (trial.kite.as_mut().unwrap(), &mut trial.cards);
        std::thread::scope(|scope| {
            let call = scope.spawn(|| call(kite, args, &stop));
            let (_, Card::Outside { answer, .. }) = cards.recv_timeout(Duration::from_secs(5)).unwrap() else { panic!("no card") };
            answer.send(Approval::Once).unwrap();
            seen.recv_timeout(Duration::from_secs(5)).unwrap();
            stop.store(true, Ordering::Release);
            assert_eq!(call.join().unwrap(), (UNCERTAIN.into(), true));
        });
        let listener = cut.join().unwrap();
        listener.set_nonblocking(true).unwrap();
        assert!(listener.accept().is_err());
        assert!(trial.late_result().contains(UNCERTAIN));
    }

    #[test]
    fn a_stop_ends_the_wait_and_sends_nothing() {
        let mut trial = Trial::new();
        let args = json!({"kind":"finding","body":"Hi.","to":trial.to()});
        let stop = AtomicBool::new(true);
        assert_eq!(call(trial.kite.as_mut().unwrap(), args.clone(), &stop), (STOPPED.into(), true));
        assert!(trial.cards.try_recv().is_err());
        stop.store(false, Ordering::SeqCst);
        let (kite, cards) = (trial.kite.as_mut().unwrap(), &mut trial.cards);
        std::thread::scope(|scope| {
            let call = scope.spawn(|| call(kite, args, &stop));
            let (_, Card::Outside { answer, .. }) = cards.recv_timeout(Duration::from_secs(5)).unwrap() else { panic!("no card") };
            stop.store(true, Ordering::SeqCst);
            assert_eq!(call.join().unwrap(), (STOPPED.into(), true));
            assert!(matches!(cards.try_recv(), Ok((_, Card::Closed { .. }))));
            answer.send(Approval::Once).unwrap();
        });
        trial.nothing_sent();
    }

    #[test]
    fn a_post_that_cannot_go_is_refused_before_the_card() {
        let mut trial = Trial::new();
        let (to, own) = (trial.to(), trial.paths.root.display().to_string());
        let post = |to: &str, body: &str| json!({"kind":"finding","body":body,"to":to});
        assert_eq!(trial.refused(json!({"kind":"finding","body":"Hi.","to":to,"reply_to":1})), NO_REPLY_TO);
        assert_eq!(trial.refused(json!({"kind":"finding","body":"Hi.","to":"","reply_to":1})), NO_REPLY_TO);
        for path in ["", " ", "../Green Fern"] {
            assert_eq!(trial.refused(post(path, "Hi.")), RELATIVE);
        }
        assert!(Trial::posts(&trial.hub, "finding").is_empty());
        assert_eq!(trial.refused(post(&own, "Hi.")), SAME_GROUP);
        assert_eq!(trial.refused(post(&to, &"x".repeat(TEXT_MAX + 1))), TOO_LONG);
        for hidden in ["a\u{1b}[8mb", "a\u{202e}b", "a\rb", "a\u{200b}b"] {
            assert_eq!(trial.refused(post(&to, hidden)), HIDDEN);
        }
        // the card would show it masked, so not as it goes
        assert_eq!(trial.refused(post(&to, "token ghp_0123456789abcdefABCDEF0123456789abcd")), SECRET);
        assert!(trial.refused(post(&format!("{to}/none"), "Hi.")).contains("Nothing was sent. Correct the path."));
        let bare = trial.temp.path().join("bare");
        std::fs::create_dir(&bare).unwrap();
        let refused = trial.refused(post(&bare.display().to_string(), "Hi."));
        assert!(refused.starts_with("No Collab group has the folder ") && refused.contains("Nothing was sent."), "{refused}");
        trial.nothing_sent();
        trial.servers.pop().unwrap().close().unwrap();
        assert_eq!(trial.refused(post(&to, "Hi.")), format!("The group of {to} does not run. Nothing was sent. Ask the person to start it."));
    }

    #[test]
    fn the_other_group_can_refuse_an_allowed_message() {
        let mut trial = Trial::new();
        *trial.peer.lock().unwrap() = PeerServer::NotServer;
        let (why, error) = trial.post("Hi.", |_, _, tx| tx.send(Approval::Once).unwrap());
        assert!(error && why.starts_with("The other group refused the message: Collab cannot confirm"), "{why}");
        trial.nothing_sent();
    }

    /// The folder on the card must be the one that gets the message.
    #[test]
    fn a_folder_that_moved_to_another_group_after_the_card_gets_nothing() {
        let mut trial = Trial::new();
        let sub = trial.there.root.join("sub");
        std::fs::create_dir(&sub).unwrap();
        let args = json!({"kind":"finding","body":"Hi.","to":sub.display().to_string()});
        let (kite, cards) = (trial.kite.as_mut().unwrap(), &mut trial.cards);
        let _listener = std::thread::scope(|scope| {
            let call = scope.spawn(|| call(kite, args, &AtomicBool::new(false)));
            let (_, Card::Outside { event, answer }) = cards.recv_timeout(Duration::from_secs(5)).unwrap() else { panic!("no card") };
            assert!(matches!(*event, AgentEvent::OutsideAsk { project, .. } if project.ends_with("Green Fern")));
            let new = Paths::for_dir(&sub).unwrap();
            std::fs::create_dir_all(new.data.join("db")).unwrap();
            let listener = ipc::bind(&new.sock).unwrap();
            answer.send(Approval::Once).unwrap();
            assert_eq!(call.join().unwrap(), (MOVED.into(), true));
            listener
        });
        trial.nothing_sent();
    }

    #[test]
    fn an_older_version_is_named_for_a_short_and_a_long_message() {
        for body in ["Hi.".to_owned(), "x".repeat(TEXT_MAX)] {
            let mut trial = Trial::new();
            // it reads the header alone, answers and closes
            let old = trial.replace(|_, mut stream| write!(stream, "error: no command \"post\"").unwrap());
            let (why, error) = trial.post(&body, |_, _, tx| tx.send(Approval::Once).unwrap());
            assert!(error && why.contains(" runs an older Collab ") && why.contains("Nothing was sent."), "{why}");
            assert!(Trial::posts(&trial.hub, SENT).is_empty());
            drop(old.join().unwrap());
        }
    }

    #[test]
    fn a_lost_answer_is_uncertain_and_nothing_is_sent_again() {
        for whole in [true, false] {
            let mut trial = Trial::new();
            let cut = trial.replace(move |mut reader, mut stream| {
                stream.write_all(b"ok\n").unwrap();
                let mut body = vec![0; if whole { TEXT_MAX } else { 5 }];
                reader.read_exact(&mut body).unwrap();
            });
            let text = "x".repeat(TEXT_MAX);
            assert_eq!(trial.post(&text, |_, _, tx| tx.send(Approval::Once).unwrap()), (UNCERTAIN.into(), true));
            let listener = cut.join().unwrap();
            listener.set_nonblocking(true).unwrap();
            assert!(listener.accept().is_err(), "sent again");
            let here = Trial::posts(&trial.hub, SENT);
            assert_eq!(here.len(), 1);
            assert!(here[0].body.contains(", and it did not confirm it:\n\nxxx"));
        }
    }

    /// A member of another program: its connection reads on while the card
    /// waits, and its list has `to` only in a set that offers it.
    #[test]
    fn a_connection_reads_on_while_the_card_waits() {
        let mut trial = Trial::new();
        drop(trial.kite.take());
        let socket = ipc::connect(&trial.paths.sock).unwrap();
        ipc::read_timeout(&socket, Some(Duration::from_secs(10))).unwrap();
        let mut tx = ipc::clone(&socket).unwrap();
        writeln!(tx, "collab-hello kite managed quick-outside").unwrap();
        let mut reader = BufReader::new(socket);
        let mut send = |id, method: &str, params| writeln!(tx, "{}", json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})).unwrap();
        let mut reply = || {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            serde_json::from_str::<Value>(&line).unwrap()
        };
        send(1, "tools/list", json!({}));
        let list = reply();
        let post = list["result"]["tools"].as_array().unwrap().iter().find(|tool| tool["name"] == "post").unwrap().clone();
        assert_eq!(post["inputSchema"]["properties"]["to"]["type"], "string");
        send(2, "tools/call", json!({"name":"post","arguments":{"kind":"finding","body":"Hi.","to":trial.to()}}));
        let (_, Card::Outside { answer, .. }) = trial.cards.recv_timeout(Duration::from_secs(5)).unwrap() else { panic!("no card") };
        send(3, "ping", json!({}));
        assert_eq!(reply()["id"], 3);
        answer.send(Approval::Once).unwrap();
        let sent = reply();
        assert_eq!((sent["id"].as_i64(), sent["result"]["isError"] == true), (Some(2), false), "{sent}");
        assert_eq!(Trial::posts(&trial.fern, FOREIGN).len(), 1);
        // A cancelled call closes its card and gets no answer.
        send(4, "tools/call", json!({"name":"post","arguments":{"kind":"finding","body":"Again.","to":trial.to()}}));
        let (_, Card::Outside { answer, .. }) = trial.cards.recv_timeout(Duration::from_secs(5)).unwrap() else { panic!("no card") };
        send(5, "notifications/cancelled", json!({"requestId":4}));
        assert!(matches!(trial.cards.recv_timeout(Duration::from_secs(5)), Ok((_, Card::Closed { .. }))));
        answer.send(Approval::Once).unwrap();
        send(6, "ping", json!({}));
        assert_eq!(reply()["id"], 6);
        assert_eq!(Trial::posts(&trial.fern, FOREIGN).len(), 1);
    }
}
