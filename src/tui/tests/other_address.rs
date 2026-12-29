//! A Claude Code member whose settings give another API address: Claude
//! Code still reports dollars at Claude's prices, and no screen shows them.
//! A fake Claude Code answers; nothing goes to the network.
#![cfg(unix)]

use super::*;
use crate::store::{CLAUDE_OTHER, SYSTEM};

const OTHER: &str = "https://api.site.test";
const OWN: &str = "https://api.anthropic.com";

/// A turn's answer from the fake: its session's dollars, $0.50 more each
/// turn also after a new start, 1,000 input tokens (900 cached) and 40
/// output tokens. A side question costs $0.50. It keeps the address it was
/// given.
const FAKE: &str = r#"#!/bin/sh
if [ "$1" = auth ]; then printf '%s\n' '{"loggedIn":false}'; exit; fi
printf '%s\n' "$ANTHROPIC_BASE_URL" > "$FAKE_SEEN"
case " $* " in *' --max-turns '*)
    printf '{"type":"result","is_error":false,"result":"Yes.","total_cost_usd":0.5,"usage":{"cache_read_input_tokens":9000}}\n'
    exit ;;
esac
while IFS= read -r line; do
    case "$line" in *'"type":"user"'*) ;; *) continue ;; esac
    n=0
    [ -s "$FAKE_SPENT" ] && read -r n < "$FAKE_SPENT"
    n=$((n + 5))
    printf '%s\n' "$n" > "$FAKE_SPENT"
    printf '{"type":"system","subtype":"init","session_id":"s1","apiKeySource":"ANTHROPIC_API_KEY"}\n'
    printf '{"type":"result","session_id":"s1","is_error":false,"total_cost_usd":%s.%s,"usage":{"input_tokens":100,"cache_read_input_tokens":900,"output_tokens":40}}\n' $((n / 10)) $((n % 10))
done
"#;

struct Bed {
    app: App,
    events: mpsc::Receiver<(usize, AgentEvent)>,
}

impl Bed {
    /// kite, the first of `names`, runs the fake at `address`.
    fn new(names: &[&str], address: &str) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let mut app = App::offline(names);
        let executable = app.paths.root.join("fake-claude");
        std::fs::write(&executable, FAKE).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        harness::claude::FAKE_EXECUTABLE.with(|cell| cell.set(executable).unwrap());
        std::fs::create_dir_all(app.paths.root.join("config")).unwrap();
        std::fs::create_dir_all(app.paths.data.join("env")).unwrap();
        let (tx, events) = mpsc::channel();
        app.delivery.agent_tx = tx;
        let bed = Bed { app, events };
        bed.address(address);
        bed
    }

    /// The address in kite's env file from its next start.
    fn address(&self, address: &str) {
        let at = |file: &str| self.app.paths.root.join(file).display().to_string();
        let env = format!("CLAUDE_CONFIG_DIR={}\nFAKE_SEEN={}\nFAKE_SPENT={}\nANTHROPIC_BASE_URL={address}\n", at("config"), at("seen"), at("spent"));
        std::fs::write(self.app.paths.data.join("env/kite"), env).unwrap();
    }

    /// One turn of kite, to its end.
    fn turn(&mut self) {
        self.app.tell(0, 0, "Go on.".into());
        self.until(|event| matches!(event, AgentEvent::TurnEnd { .. }));
    }

    fn until(&mut self, last: impl Fn(&AgentEvent) -> bool) {
        loop {
            let (i, event) = self.events.recv_timeout(Duration::from_secs(10)).unwrap();
            let ended = last(&event);
            self.app.agent_event(i, event);
            if ended {
                return;
            }
        }
    }

    /// What collab says of a side question's cost, asked of kite now.
    fn aside(&mut self) -> String {
        let run = self.app.agents[0].side_question(&self.app.paths, &self.app.opts, "Why?").unwrap().unwrap();
        let go = std::sync::atomic::AtomicBool::new(false);
        self.app.btw_answer("kite", "Why?".into(), Ok(run.run(&go, &go).unwrap()));
        self.app.entries.last().unwrap().text.clone()
    }

    /// collab starts again: kite's process ends and kite is read back.
    fn restart(&mut self) {
        self.app.agents[0].kill();
        self.app.agents[0] = super::super::startup::kept_agent(&self.app.paths, &self.app.hub, &self.app.opts, harness::provider::Route::Plan, "kite").0;
        while self.events.recv_timeout(Duration::from_millis(100)).is_ok() {}
    }

    fn row(&self) -> String {
        let mut out = String::new();
        self.app
            .hub
            .read(|s| s.query("SELECT cost, reported_usd, provider, input, output FROM turns WHERE name = 'kite' ORDER BY id DESC LIMIT 1", 4096, &mut out))
            .unwrap();
        out.lines().nth(1).unwrap().to_owned()
    }

    fn drawn(&self) -> String {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 45)).unwrap();
        term.draw(|f| self.app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    }

    fn spend(&mut self) -> String {
        self.app.panel = None;
        self.app.open_spend();
        self.drawn()
    }
}

impl Drop for Bed {
    fn drop(&mut self) {
        self.app.agents[0].kill();
    }
}

#[test]
fn a_member_on_another_address_has_no_known_price() {
    let mut bed = Bed::new(&["kite"], OTHER);
    bed.turn();
    bed.turn();
    assert_eq!(std::fs::read_to_string(bed.app.paths.root.join("seen")).unwrap(), format!("{OTHER}\n"));
    // its tokens are kept, and of the $1.00 that Claude Code said nothing
    assert_eq!(bed.row(), format!("0 | 0 | {CLAUDE_OTHER} | 1000 | 40"));
    let text = bed.spend();
    assert!(!text.contains('$'), "{text}");
    for words in [
        "leaves out @kite: price not known",
        "Another API address · @kite · price not known",
        "· price not known",
        "2k in (90% cached) · 80 out",
        "Usage · 2k tok",
    ] {
        assert!(text.contains(words), "{words}\n{text}");
    }
    // each turn's receipt, and the close screen
    bed.app.tell(0, 0, "Again.".into());
    bed.until(|event| matches!(event, AgentEvent::Init(_)));
    tool(&mut bed.app, "t1", "ls");
    bed.until(|event| matches!(event, AgentEvent::TurnEnd { .. }));
    let receipt = bed.app.entries.iter().rfind(|e| e.topic == "receipt").unwrap().text.clone();
    assert!(receipt.contains("140 tok · price not known") && !receipt.contains('$'), "{receipt}");
    assert_eq!(bed.app.close_summary().usage, ["Claude: price not known"]);
    // the same before its first turn of a later run
    bed.restart();
    let text = bed.spend();
    assert!(!text.contains('$') && text.contains("3k in (90% cached) · 120 out") && text.contains("leaves out @kite"), "{text}");
}

/// Claude Code's own settings file gives the address: from the next start
/// of the process, a side question or collab, and no longer than that.
#[test]
fn an_address_in_claude_codes_settings_has_no_known_price() {
    let mut bed = Bed::new(&["kite"], OWN);
    let file = bed.app.paths.root.join("config/settings.json");
    bed.turn();
    assert!(!bed.app.agents[0].price_unknown());
    std::fs::write(&file, format!(r#"{{"env":{{"ANTHROPIC_BASE_URL":"{OTHER}"}}}}"#)).unwrap();
    assert!(bed.aside().contains("side answer: price not known, 9k tokens"));
    bed.restart();
    assert!(bed.app.agents[0].price_unknown());
    bed.turn();
    assert!(bed.app.agents[0].price_unknown());
    assert_eq!(bed.row(), format!("0.5 | 0.5 | {CLAUDE_OTHER} | 1000 | 40"));
    let text = bed.spend();
    assert!(text.contains("leaves out @kite: price not known") && !text.contains("site.test"), "{text}");
    // a broken file is no address, and nothing is said of it
    let said = bed.app.entries.len();
    std::fs::write(&file, "{").unwrap();
    bed.restart();
    assert!(!bed.app.agents[0].price_unknown());
    assert_eq!(bed.app.entries.len(), said);
}

/// Settings of a project that is not approved do not reach the process.
#[test]
fn a_projects_address_counts_once_the_project_is_approved() {
    let mut bed = Bed::new(&["kite"], OWN);
    let root = bed.app.paths.root.clone();
    // approvals are not kept in the project
    let data = tempfile::tempdir().unwrap();
    bed.app.paths.data = data.path().to_owned();
    std::fs::create_dir(data.path().join("env")).unwrap();
    bed.address(OWN);
    std::fs::create_dir_all(root.join(".claude")).unwrap();
    std::fs::write(root.join(".claude/settings.json"), format!(r#"{{"env":{{"ANTHROPIC_BASE_URL":"{OTHER}"}}}}"#)).unwrap();
    bed.restart();
    assert!(!bed.app.agents[0].price_unknown());
    bed.turn();
    assert!(!bed.app.agents[0].price_unknown());
    let sources = harness::claude::trust_sources(&root, &root, None).unwrap();
    crate::trust::Records::approve(&bed.app.paths, sources.iter().map(|source| source.key)).unwrap();
    bed.restart();
    assert!(bed.app.agents[0].price_unknown());
    bed.turn();
    assert!(bed.app.agents[0].price_unknown());
}

/// A side question's process reads the address as it starts: its price is
/// that address's, not that of the member's process, which runs on.
#[test]
fn a_side_answers_price_is_that_of_its_own_address() {
    let mut bed = Bed::new(&["kite"], OWN);
    bed.turn();
    assert!(bed.aside().contains("side answer: $0.50, 9k tokens"));
    bed.address(OTHER);
    let said = bed.aside();
    assert_eq!(std::fs::read_to_string(bed.app.paths.root.join("seen")).unwrap(), format!("{OTHER}\n"));
    assert!(!bed.app.agents[0].price_unknown());
    assert!(said.contains("side answer: price not known, 9k tokens") && !said.contains('$'), "{said}");
    // the other way: the member's process is at the other address
    bed.app.agents[0].kill();
    bed.until(|event| matches!(event, AgentEvent::Exited));
    bed.turn();
    assert!(bed.app.agents[0].price_unknown());
    bed.address(OWN);
    assert!(bed.aside().contains("side answer: $0.50, 9k tokens"));
}

#[test]
fn only_the_turns_at_anthropics_address_count() {
    there_and_back(false);
}

#[test]
fn only_the_turns_at_anthropics_address_count_over_restarts() {
    there_and_back(true);
}

/// One conversation goes from Anthropic's address to another and back: only
/// what it spent at Anthropic's counts.
fn there_and_back(restarts: bool) {
    let mut bed = Bed::new(&["kite"], OWN);
    let moves = |bed: &mut Bed, address: &str| {
        bed.address(address);
        if restarts {
            bed.restart();
        } else {
            bed.app.agents[0].kill();
            bed.until(|event| matches!(event, AgentEvent::Exited));
        }
    };
    bed.turn();
    bed.turn();
    assert_eq!(bed.row(), "1 | 1 | claude | 1000 | 40");
    moves(&mut bed, OTHER);
    bed.turn();
    bed.turn();
    bed.turn();
    // the totals known before stay in the row
    assert_eq!(bed.row(), format!("1 | 1 | {CLAUDE_OTHER} | 1000 | 40"));
    assert_eq!(bed.app.agents[0].known_usd(), None);
    assert_eq!(bed.app.agents[0].tokens, [0, 3_000, 2_700, 120]);
    moves(&mut bed, OWN);
    // the dollars known come back with the address, once it starts
    bed.turn();
    assert_eq!(bed.row(), "1.5 | 1.5 | claude | 1000 | 40", "restarts: {restarts}");
    assert_eq!(bed.app.agents[0].known_usd(), Some(1.5));
    assert!(!bed.spend().contains("price not known"));
    // the first turn of a name counts none
    assert_eq!(bed.app.hub.write(|s| s.days(1)).unwrap(), [1.0]);
    let since = chrono::Utc::now() - chrono::TimeDelta::hours(1);
    let db = bed.app.hub.read(|s| stoolap::Result::Ok(s.database())).unwrap();
    let usage = crate::store::performance::usage(&db, since, chrono::Utc::now(), || false).unwrap();
    let kite = &usage["kite"];
    assert_eq!((kite.reported_usd, kite.price_unknown, kite.turns, kite.input, kite.output), (Some(1.5), true, Some(6), Some(6_000), Some(240)));
}

#[test]
fn a_task_worked_on_at_another_address_has_no_cost() {
    task_there(false);
}

#[test]
fn a_task_worked_on_at_another_address_has_no_cost_after_a_restart() {
    task_there(true);
}

/// A task with a turn at another address keeps its tokens and no cost.
fn task_there(restart: bool) {
    let mut bed = Bed::new(&["kite"], OTHER);
    bed.app.hub.add_task("Read the header", "carol", None, &[], i64::MAX, &mut String::new()).unwrap();
    let notice = |bed: &mut Bed, kind: &str, body: &str| {
        let about = About::of("kite", Some(1), None);
        let id = bed.app.hub.notice_to(kind, body, None, about.clone()).unwrap();
        bed.app.posted(Posted { id, author: SYSTEM.into(), kind: kind.into(), body: body.into(), mentions: Vec::new(), about });
    };
    notice(&mut bed, "claim", "@kite claimed task 1: Read the header");
    thread::sleep(Duration::from_millis(5));
    bed.turn();
    // the rest of it is at Anthropic's address, with a known price
    bed.address(OWN);
    bed.restart();
    if restart {
        bed.app.delivery.claims.clear();
        bed.app.delivery.ended.clear();
        bed.app.reclaim();
    }
    bed.turn();
    thread::sleep(Duration::from_millis(5));
    notice(&mut bed, "done", "@kite finished task 1 (Read it)");
    let kept = bed.app.hub.measured(<[_]>::to_vec).unwrap();
    let of = |name: &str| kept.iter().find(|m| m.task == 1 && m.name == name).map(|m| m.last);
    assert_eq!((of("cost"), of("tokens_input"), of("tokens_output")), (None, Some(2_000.0), Some(80.0)), "restart: {restart}");
    let card = bed.app.entries.iter().find(|e| e.text.contains("finished task 1")).unwrap().text.clone();
    assert!(card.ends_with(" · price not known") && !card.contains('$'), "{card}");
    assert!(card.lines().last().is_some_and(crate::app::spend::receipt_line), "{card}");
}

/// The others' dollars stay, the totals name each member left out, and a
/// member with no such setting shows what it showed.
#[test]
fn a_group_total_names_the_members_it_leaves_out() {
    let mut bed = Bed::new(&["kite", "moss", "fern"], OTHER);
    for a in &mut bed.app.agents {
        a.reported_usd = Some(4.0);
        a.api_spent = 4.0;
        a.init = Some(member_types::Init { key_source: "ANTHROPIC_API_KEY".into(), ..Default::default() });
    }
    bed.app.close_screen.claude_api = 0.25;
    let plain = bed.spend();
    assert!(plain.contains("Usage · $12.00") && plain.contains("Claude API · $12.00") && !plain.contains("not known"), "{plain}");
    let fern = |text: &str| text.lines().find(|l| l.contains("@fern ·")).unwrap().to_owned();
    let before = fern(&plain);
    for i in [0, 1] {
        bed.app.agents[i].other_address = true;
    }
    let text = bed.spend();
    for words in ["leaves out @kite, @moss: price not known", "Usage · $4.00 · 2 unmeasured", "Claude API · $4.00"] {
        assert!(text.contains(words), "{words}\n{text}");
    }
    assert_eq!(fern(&text), before);
    assert_eq!(bed.app.close_summary().usage.join(" "), "Claude: API · $0.25 this run Claude: leaves out @kite, @moss: price not known");
    // another program's member is not one of them
    bed.app.agents[0].harness = harness::Kind::OpenAi;
    assert!(!bed.app.agents[0].price_unknown());
}
