use super::*;
use crate::agents::Status;
use crate::store::FOREIGN;

/// A message from another project beside one of the member with the same name.
#[test]
fn external_message_scenes() {
    let mut app = App::offline(&["moss", "kite"]);
    app.head = "main".into();
    app.hub.set_person("robin");
    app.agents.iter_mut().for_each(|agent| agent.status = Status::Working);
    let (posts, received) = mpsc::channel();
    app.hub.set_listener(posts);
    for (author, kind, body, at) in [
        ("kite", "answer", "@robin The seed list is ready to print.", "09:05:00"),
        ("kite (Paper Kite)", FOREIGN, "@moss The export now writes the `total` column last. See task://12 in our project.", "09:08:00"),
        ("moss", "finding", "Our importer reads the columns by name, so the new order changes nothing here.", "09:10:00"),
        ("kite (Paper Kite)", FOREIGN, "@robin The new export is on our main branch.", "09:14:00"),
    ] {
        app.hub.post(author, kind, body).unwrap();
        app.posted(received.try_recv().unwrap());
        app.entries.last_mut().unwrap().at = at.into();
    }
    for agent in &mut app.agents {
        agent.queue.clear();
        agent.status = Status::Idle;
    }
    let root = Path::new("/projects/green-fern");
    let now = Instant::now();
    let stream = record_paper_kite(&mut app, now, root);
    assert!(String::from_utf8_lossy(&stream).contains("@kite (Paper Kite)"));
    save_paper_kite("external-stream", &stream);
    app.panel = Some((Panel::Inbox, 0));
    save_paper_kite("external-inbox", &record_paper_kite(&mut app, now, root));
}
