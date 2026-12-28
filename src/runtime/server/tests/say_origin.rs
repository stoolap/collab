use super::*;
use crate::platform::proc::SayOrigin;

#[test]
fn a_say_from_another_group_is_not_posted_as_the_person() {
    let temp = tempfile::tempdir().unwrap();
    let group = |name: &str, socket: &str| {
        let root = temp.path().join(name);
        std::fs::create_dir(&root).unwrap();
        Paths::new(root, temp.path().join(socket))
    };
    let (kite_paths, moss_paths) = (group("Paper Kite", "a"), group("Green Fern", "b"));
    let (kite, kite_server) = start(&kite_paths).unwrap();
    kite.set_person("kite");
    let external = Arc::new(AtomicBool::new(true));
    let fake = external.clone();
    let mut door = Door::new(&moss_paths, ProjectOwner::acquire(&moss_paths).unwrap()).unwrap();
    door.test_say_origin(move || Some(if fake.load(Ordering::Relaxed) { SayOrigin::OtherGroup } else { SayOrigin::Person }));
    let (moss, moss_server) = start_behind(&moss_paths, door, None).unwrap();
    moss.set_person("moss");

    let ask = |cmd, text| crate::cli::shim::ask(&moss_paths, "moss", cmd, "", text);
    let error = ask("say", "This is a member request.").unwrap_err();
    assert_eq!(error.to_string(), OTHER_GROUP_SAY);
    assert_eq!(ask("read", "").unwrap(), "");
    external.store(false, Ordering::Relaxed);
    assert_eq!(ask("say", "This is the person's request.").unwrap(), "#1");
    assert_eq!(ask("read", "").unwrap(), "#1 moss [say] This is the person's request.\n");
    moss_server.close().unwrap();
    kite_server.close().unwrap();
}

#[test]
fn a_process_of_another_group_gets_no_pairing_code() {
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::new(temp.path().to_owned(), temp.path().join("s"));
    let origin = Arc::new(Mutex::new(Some(SayOrigin::OtherGroup)));
    let fake = origin.clone();
    let mut door = Door::new(&paths, ProjectOwner::acquire(&paths).unwrap()).unwrap();
    door.test_say_origin(move || *fake.lock().unwrap());
    let requests = door.asks().listen();
    let (_hub, server) = start_behind(&paths, door, None).unwrap();

    let refused = pairing_answer(pairing_send(&paths.sock, "pair"));
    assert!(refused.starts_with("error: This request came from a process that another Collab group started"), "{refused}");
    *origin.lock().unwrap() = None;
    let unknown = pairing_answer(pairing_send(&paths.sock, "pair"));
    assert!(unknown.starts_with("error: Collab cannot tell which program asks here"), "{unknown}");
    assert!(requests.try_recv().is_err(), "the screen is not asked");

    *origin.lock().unwrap() = Some(SayOrigin::Person);
    let asked = pairing_send(&paths.sock, "pair");
    requests.recv_timeout(Duration::from_secs(5)).unwrap().answer.send(Ok("a code".into())).unwrap();
    assert_eq!(pairing_answer(asked), "a code");
    server.close().unwrap();
}
