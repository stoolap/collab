use super::*;
use crate::agents::Status;
use crate::runtime::{forward::Card, member::AgentEvent};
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

/// The card of a message to another project, with the longest text too, the
/// site card it is like, and collab's record of the message.
#[test]
fn outside_message_scenes() {
    const TO: &str = "/projects/green-fern";
    const TEXT: &str = "@moss The export now writes the `total` column last.\n\nPlease check that the importer reads the columns by name.";
    let lines: Vec<String> = (1..).map(|n| format!("{n:03} The export writes one row for each order, with the total last.")).take(240).collect();
    let long = lines.join("\n") + "\nThe last line.";
    assert!((15_000..=16 << 10).contains(&long.len()), "{}", long.len());
    let outside = |text: &str| AgentEvent::OutsideAsk { request_id: "outside:fixture".into(), project: TO.into(), text: text.into(), at: String::new() };
    let site = AgentEvent::BrowserAsk { request_id: "browser:fixture".into(), origin: "https://site.test:443".into() };
    for (name, card) in [("card", Some(outside(TEXT))), ("card-long", Some(outside(&long))), ("card-site", Some(site)), ("sent", None)] {
        let mut app = App::offline(&["kite", "moss"]);
        app.head = "main".into();
        app.hub.set_person("robin");
        app.agents.iter_mut().for_each(|agent| agent.status = Status::Working);
        let (posts, received) = mpsc::channel();
        app.hub.set_listener(posts);
        app.hub.post("robin", "say", "@kite Tell the importer project about the new column order.").unwrap();
        if card.is_none() {
            let note = format!("@kite posted #12 to the group of {TO}:\n\n{TEXT}");
            app.hub.notice_to(crate::store::SENT, &note, None, crate::store::About::of("kite", None, None)).unwrap();
            app.hub.post("kite", "answer", "@robin I sent it. The importer project has it as #12.").unwrap();
        }
        for (post, at) in received.try_iter().zip(["09:05:00", "09:06:00", "09:07:00"]) {
            app.posted(post);
            app.entries.last_mut().unwrap().at = at.into();
        }
        app.agents.iter_mut().for_each(|agent| agent.queue.clear());
        app.agents[1].status = Status::Idle;
        let (answer, _open) = mpsc::channel();
        match card {
            Some(event) => {
                app.handle(Ev::Forwarded("kite".into(), Card::Ask { event: Box::new(event), answer, warning: false, stop: Default::default() }));
                app.entries.last_mut().unwrap().at = "09:06:00".into();
            }
            None => app.agents[0].status = Status::Idle,
        }
        save_paper_kite(&format!("external-{name}"), &record_paper_kite(&mut app, Instant::now(), Path::new("/projects/paper-kite")));
    }
}
