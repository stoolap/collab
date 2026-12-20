use super::*;
use crate::store::open_questions::QuestionChange;

pub(super) fn change<'a>(person: Option<&'a str>, id: i64, author: &str, kind: &str, body: &'a str) -> Option<QuestionChange<'a>> {
    let person = person?;
    if author == SYSTEM {
        return None;
    }
    let by_user = author == person;
    if by_user || kind == "answer" {
        let question = reply_target(body).filter(|q| *q < id)?;
        return Some(QuestionChange::Reply { question, by_user });
    }
    if kind != "question" {
        return None;
    }
    let (prefix, body) = question_text(body);
    let (mut mentioned, mut to_person) = (false, false);
    for_each_addressed(body, |name| {
        mentioned = true;
        to_person |= name == person;
    });
    if !to_person && (mentioned || prefix != Some(person)) {
        return None;
    }
    let preview = body.lines().find(|line| !line.trim().is_empty()).unwrap_or_default().trim();
    Some(QuestionChange::Ask { person, preview })
}

fn question_text(body: &str) -> (Option<&str>, &str) {
    let body = body.trim_start();
    if reply_target(body).is_none() {
        return (None, body);
    }
    let prefix = body.strip_prefix('@').and_then(|s| s.split_once(char::is_whitespace));
    let bare = prefix.map_or(body, |(_, rest)| rest.trim_start());
    let bare = bare.strip_prefix("re #").or_else(|| bare.strip_prefix("re://")).unwrap_or(bare);
    let words = bare.trim_start_matches(|c: char| c.is_ascii_digit()).trim_start();
    let stripped = if words.starts_with("(\"") { own_words(body) } else { words };
    (prefix.map(|(name, _)| name), stripped)
}

impl Hub {
    pub(crate) fn open_questions_version(&self) -> u64 {
        self.open_questions_version.load(Ordering::Acquire)
    }

    pub(crate) fn member_open_questions(&self, name: &str, out: &mut String) -> stoolap::Result<()> {
        let st = self.lock();
        match st.person.as_deref() {
            Some(person) => st.session.member_open_questions(name, person, out),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::paths::Paths;
    use crate::runtime::server::{Local, start};
    use serde_json::json;

    fn listed(hub: &Hub, name: &str) -> String {
        let mut out = String::new();
        hub.member_open_questions(name, &mut out).unwrap();
        out
    }

    fn call(local: &mut Local, tool: &str, args: serde_json::Value) -> String {
        let raw = serde_json::value::to_raw_value(&args).unwrap();
        let (text, err) = local.call(tool, Some(&raw), "1", &AtomicBool::new(false));
        assert!(!err, "{text}");
        text
    }

    #[test]
    fn open_questions_use_the_body_mentions_before_the_reply_heading() {
        for (body, expected) in [
            ("@robin Can you check?", true),
            ("@robin re #36272 (\"the request…\"): @fable Can you make the new drawing?", false),
            ("@test1 re #34228 (\"fable found the limit…\"): @robin Do you approve the exception?", true),
            ("@robin re #36272 (\"the request to @fable…\"): Can you check?", true),
            ("Mentioned only in `@robin` and \"@robin\".", false),
            ("re://3 @robin Will this work?", true),
        ] {
            assert_eq!(change(Some("robin"), 40000, "ann", "question", body).is_some(), expected, "{body}");
        }
    }

    #[test]
    fn open_questions_read_only_lists_the_askers_first_five_and_survives_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("socket"));
        let (hub, server) = start(&paths).unwrap();
        hub.set_person("robin");
        let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap();
        let mut bob = Local::join(hub.clone(), &paths, "bob").unwrap();
        for i in 1..=6 {
            hub.post("ann", "question", &format!("@robin Question {i}?\nFull detail.")).unwrap();
        }
        hub.post("bob", "question", "@robin Bob's question?").unwrap();
        let block = |text: String| text.split_once("Your open questions:\n").unwrap().1.split_once("\nTasks:\n").unwrap().0.to_owned();
        let a = block(call(&mut ann, "read", json!({})));
        assert!(a.contains("#1 · just now · @robin Question 1?") && a.contains("#5 · just now · @robin Question 5?\n1 more\n"), "{a}");
        assert!(!a.contains("Question 6?") && !a.contains("Full detail") && !a.contains("Bob's question"), "{a}");
        let b = block(call(&mut bob, "read", json!({})));
        assert!(b.contains("Bob's question") && !b.contains("Question 1?"), "{b}");
        assert!(!call(&mut bob, "read", json!({"before": 8})).contains("Your open questions"));
        call(&mut ann, "post", json!({"kind":"answer","reply_to":2,"body":"Question withdrawn."}));
        hub.post("robin", "say", "@ann re://1 I'll look later.").unwrap();
        drop((ann, bob));
        server.close().unwrap();
        drop(hub);
        let (hub, _server) = start(&paths).unwrap();
        hub.set_person("robin");
        let a = listed(&hub, "ann");
        assert!(!a.contains("Question 1?") && !a.contains("Question 2?") && a.contains("Question 6?") && !a.contains("1 more"), "{a}");
        assert!(listed(&hub, "other").is_empty());
    }

    #[test]
    fn open_questions_keep_the_first_linked_close_and_reopen_if_its_only_reply_is_withdrawn() {
        let db = stoolap::Database::open("memory://").unwrap();
        crate::store::init_schema(&db).unwrap();
        let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
        hub.set_person("robin");
        let q = hub.post("ann", "question", "@robin Ready?").unwrap();
        hub.post("bob", "answer", &format!("@ann re://{q} Yes.")).unwrap();
        hub.post("robin", "say", &format!("I saw re://{q} earlier.")).unwrap();
        hub.post("ann", "say", &format!("re://{q} More detail.")).unwrap();
        assert!(listed(&hub, "ann").contains("Ready?"));
        let first = hub.post("robin", "say", &format!("re://{q} Later.")).unwrap();
        let second = hub.post("robin", "say", &format!("re://{q} Still later.")).unwrap();
        hub.unpost(second, "robin").unwrap();
        assert!(listed(&hub, "ann").is_empty());
        hub.unpost(first, "robin").unwrap();
        assert!(listed(&hub, "ann").contains("Ready?"));
        let first = hub.post("ann", "answer", &format!("re://{q} Withdrawn.")).unwrap();
        hub.post("ann", "answer", &format!("re://{q} Thanks.")).unwrap();
        assert!(listed(&hub, "ann").is_empty());
        let closed = db.query("SELECT closed_by FROM open_questions WHERE question = $1", (q,)).unwrap().next().unwrap().unwrap();
        assert_eq!(closed.get::<i64>(0).unwrap(), first);
    }
}
